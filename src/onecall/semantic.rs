//! Cross-function, display-only facts from lifted operations. This stage
//! never parses the C printer's output or changes a stored artifact.
mod access;
mod flow;
mod scalar;
mod swift_access;
mod swift_fields;
#[cfg(test)]
mod test_support;
use super::{RefKind, Session, hex};
use crate::{
    analysis::{Limits, analyze_function},
    dyld_code::{StubKind, decode_stub},
    function_index::FunctionIndex,
    image::Image,
    ir,
    macho_meta_query::{self, ImageMetadata},
    objc::{ObjcClass, ObjcMethod},
};
use serde_json::{Value, json};
pub(super) use swift_access::Index as SwiftIndex;
pub(super) use swift_access::render as swift_accessor;

/// Compact per-image IMP index. Class and method counts are bounded by the
/// metadata parser. Categories participate in ambiguity checks even though
/// their receiver layout cannot yet be established here.
pub(super) struct MethodIndex(Vec<(u64, u32, u32)>);
impl MethodIndex {
    const CLASS: u32 = 1 << 31;
    fn new(md: &ImageMetadata) -> Self {
        let mut entries = Vec::new();
        for (i, class) in md.objc.classes.iter().enumerate() {
            for (bit, group) in [
                (0, &class.methods.instance),
                (Self::CLASS, &class.methods.class),
            ] {
                entries.extend(
                    group
                        .iter()
                        .enumerate()
                        .filter_map(|(j, m)| Some((m.imp?, i as u32, j as u32 | bit))),
                );
            }
        }
        for c in &md.objc.categories {
            entries.extend(
                c.methods
                    .instance
                    .iter()
                    .chain(&c.methods.class)
                    .filter_map(|m| Some((m.imp?, u32::MAX, 0))),
            );
        }
        entries.sort_unstable();
        Self(entries)
    }
    fn unique(&self, pc: u64) -> Option<(u32, u32)> {
        let i = self.0.partition_point(|row| row.0 < pc);
        let &(addr, class, method) = self.0.get(i)?;
        (addr == pc && class != u32::MAX && !self.0.get(i + 1).is_some_and(|row| row.0 == pc))
            .then_some((class, method))
    }
    fn method<'a>(
        &self,
        md: &'a ImageMetadata,
        pc: u64,
    ) -> Option<(&'a ObjcClass, &'a ObjcMethod, bool)> {
        let (i, j) = self.unique(pc)?;
        let class = md.objc.classes.get(i as usize)?;
        let is_class = j & Self::CLASS != 0;
        let methods = if is_class {
            &class.methods.class
        } else {
            &class.methods.instance
        };
        let m = methods.get((j & !Self::CLASS) as usize)?;
        (m.imp == Some(pc)).then_some((class, m, is_class))
    }
}

fn runtime_import<'a>(name: &'a str, provider: &str) -> Option<&'a str> {
    match (name, provider) {
        (
            "_swift_getObjectType",
            "/usr/lib/swift/libswiftCore.dylib" | "@rpath/libswiftCore.dylib",
        )
        | ("_objc_msgSendSuper2", "/usr/lib/libobjc.A.dylib") => Some(name),
        _ => None,
    }
}

// Use loader data on both project and direct paths. A fresh project export
// does not require a whole-image function or reference sweep to find a stub.
fn resolve<'a>(image: &'a Image, md: &ImageMetadata, pc: u64) -> Option<&'a str> {
    if !md.meta.in_section(pc, "__stubs") && !md.meta.in_section(pc, "__auth_stubs") {
        return None;
    }
    let bytes = image
        .read_mapped_bytes(pc, if md.meta.is_arm64() { 12 } else { 6 })
        .ok()?;
    let (StubKind::GotLoad { slot } | StubKind::AuthGotLoad { slot }) =
        decode_stub(md.meta.is_arm64(), pc, &bytes.bytes)?
    else {
        return None;
    };
    let import = image.import_slots().get(&slot)?;
    let raw = import.name.as_ref()?.0.as_str();
    let provider = import.library.as_ref()?.0.as_ref();
    if let Some(table) = image.macho_fixups()
        && let Some(binding) = table.at(slot)
    {
        let crate::macho_fixups::FixupTarget::Bind { import, addend: 0 } = &binding.target else {
            return None;
        };
        let row = table.import(*import)?;
        if row.name.as_deref() != Some(raw)
            || row.library.as_deref() != Some(provider)
            || row.addend != 0
        {
            return None;
        }
    }
    runtime_import(raw, provider)
}

fn lift(image: &Image, pc: u64) -> Option<ir::FunctionIr> {
    Some(ir::lift_function(&method_graph(image, pc)?))
}

fn method_graph(image: &Image, pc: u64) -> Option<crate::analysis::FunctionGraph> {
    let graph = analyze_function(
        image,
        pc,
        Limits {
            max_instructions: 64,
            max_blocks: 4,
        },
    )
    .ok()?;
    // Prefix accesses can precede branches or ARC tail calls. Each complete
    // expression additionally checks all paths, including the return effects.
    if graph.exception_cleanup.is_some() {
        return None;
    }
    Some(graph)
}

fn enclosing(session: &Session<'_>, index: &FunctionIndex, pc: u64) -> Option<u64> {
    // Only inspect an existing index. A shared callee does not inherit a
    // particular caller's self type. An edge alone cannot prove a bridge.
    let refs = session.stored_references(index).ok()??;
    let range = refs.range(pc, pc.checked_add(1)?);
    if range.len() > 64 {
        return None;
    }
    let mut candidates = range.map(|i| refs.row(i)).filter(|r| r.kind.is_transfer());
    let row = candidates.next()?;
    if candidates.next().is_some() || row.kind != RefKind::Call {
        return None;
    }
    let i = row.function? as usize;
    if i >= index.len() {
        return None;
    }
    let caller = index.function(i);
    if caller.address > row.source
        || caller.end <= row.source
        || !caller.has_evidence(crate::function_index::evidence::OBJC_METADATA)
    {
        return None;
    }
    Some(caller.address)
}

/// Decode only a complete Swift-encoded Objective-C method owner. Raw names
/// remain the identity used for exact lookups and symbol copying.
pub fn display_name(raw: &str) -> Option<String> {
    let (owner, selector) = raw.strip_suffix(']')?.split_once(' ')?;
    let sign = owner.get(..2)?;
    if !matches!(sign, "-[" | "+[") {
        return None;
    }
    let display = super::swift_project::short_class(owner.get(2..)?)?;
    Some(format!("{sign}{display} {selector}]"))
}

pub(super) fn infer(
    session: &Session<'_>,
    pc: u64,
    row: &Value,
    declared_macho: bool,
    limit: usize,
) -> Option<Value> {
    if session.out_of_budget() || row["import_thunk"] == true {
        return None;
    }
    let named = row["named_by"]
        .as_array()
        .is_some_and(|s| s.iter().any(|v| v == "objc_metadata"))
        || row["name"]
            .as_str()
            .is_some_and(|n| crate::macho_meta_query::parse_method_name(n).is_some());
    let helper = row["name"]
        .as_str()
        .is_none_or(|s| s.starts_with("_$s") && s.ends_with("cfc"));
    let small = helper && matches!(row["size"].as_u64(), Some(16..=128));
    let accessor = row["name"].as_str().is_none_or(|n| n.starts_with("_$s"))
        && matches!(row["size"].as_u64(), Some(8..=256));
    let unindexed = declared_macho && row.is_null();
    if !named && !small && !accessor && !unindexed {
        return None;
    }
    let (_, image) = session.image().ok()?.as_ref().ok()?;
    if image.info.format != "macho" || image.is_dyld_cache_image() {
        return None;
    }
    let meta = macho_meta_query::for_binary(session.binary_id, image);
    let md = meta.as_ref().as_ref().ok()?.as_ref()?;
    if unindexed {
        // No name or size hints in the fast path. Only exact runtime IMP or
        // vtable membership may identify a method. Never start a sweep here.
        return render(session, image, md, pc, pc, limit)
            .or_else(|| swift_accessor(session, md, pc, None, limit));
    }
    if named {
        return render(session, image, md, pc, pc, limit);
    }
    if accessor && let Some(view) = swift_accessor(session, md, pc, row["name"].as_str(), limit) {
        return Some(view);
    }
    if !small {
        return None;
    }
    // Reject unrelated anonymous helpers before opening the reverse index.
    if !md.objc.classes.iter().any(|c| c.swift) || session.out_of_budget() {
        return None;
    }
    let ir = lift(image, pc)?;
    let evidence = flow::super_message(
        &ir,
        md.meta.is_x86_64(),
        |addr| resolve(image, md, addr),
        &md.objc.selrefs,
    )?;
    if evidence.selector != "init" {
        return None;
    }
    let index = session.stored_functions().ok()??;
    let entry = enclosing(session, &index, pc)?;
    render(session, image, md, entry, pc, limit)
}

pub(super) fn for_project(
    session: &Session<'_>,
    md: &ImageMetadata,
    pc: u64,
    limit: usize,
) -> Option<Value> {
    let (_, image) = session.image().ok()?.as_ref().ok()?;
    render(session, image, md, pc, pc, limit)
}

fn render(
    session: &Session<'_>,
    image: &Image,
    md: &ImageMetadata,
    entry: u64,
    pc: u64,
    limit: usize,
) -> Option<Value> {
    if session.out_of_budget()
        || image.is_dyld_cache_image()
        || !(md.meta.is_x86_64() || md.meta.is_arm64())
    {
        return None;
    }
    let named = pc == entry;
    let (class, m, is_class) = session
        .methods
        .get_or_init(|| MethodIndex::new(md))
        .method(md, entry)?;
    let owner = class.name.as_deref()?;
    let raw = crate::objc::method_name(owner, None, is_class, &m.selector);
    let name = display_name(&raw).unwrap_or_else(|| raw.clone());
    let signature = m.signature.as_deref()?;
    if [&raw, signature]
        .iter()
        .any(|s| s.len() > 2048 || s.chars().any(char::is_control))
    {
        return None;
    }
    let mut view = json!({
        "kind":"objc_method", "language":"objective-c", "name":name, "raw_name":raw,
        "signature":signature, "entry":hex(entry), "owner":owner, "owner_address":hex(class.address),
        "display_owner":super::swift_project::short_class(owner).unwrap_or(owner), "swift_class":class.swift,
        "selector":m.selector, "encoding":m.types, "property":m.property, "backing_ivar":m.backing_ivar,
    });
    let mut text = format!("// {name}\n// Original symbol: {raw}\n");
    if let Some(ty) = &m.types {
        text.push_str(&format!(
            "// Objective-C encoding: {}\n",
            super::import_view::line(ty)?
        ));
    }
    if let Some(prop) = m.property.as_deref() {
        text.push_str(&format!("// Property: {}", super::import_view::line(prop)?));
        if let Some(field) = m.backing_ivar.as_deref() {
            text.push_str(&format!(
                " · declared storage: {}",
                super::import_view::line(field)?
            ));
        }
        text.push('\n');
    }
    if class.swift
        && !is_class
        && m.selector == "init"
        && m.property.is_none()
        && m.types
            .as_deref()
            .and_then(crate::objc_types::method_types)
            .is_some_and(|types| types == ["id", "id", "SEL"])
        && !session.out_of_budget()
        && let Some(first) = lift(image, entry)
        && let Some((callee, site)) = flow::forwarded(&first, md.meta.is_x86_64())
        && (named || pc == callee)
        && callee != entry
        && image.is_executable_address(callee)
        && let Some(second) = lift(image, callee)
        && let Some(evidence) = flow::super_message(
            &second,
            md.meta.is_x86_64(),
            |addr| resolve(image, md, addr),
            &md.objc.selrefs,
        )
        && evidence.selector == m.selector
    {
        let parent = super::import_view::line(class.superclass.name()?)?;
        let parent = super::swift_project::short_class(parent).unwrap_or(parent);
        text.push_str(&format!("// Bridge: {entry:#x} → {callee:#x} · superclass {parent}\n{signature} {{\n    return [super {}];\n}}\n",m.selector));
        view["kind"] = json!("objc_super_send");
        view["implementation"] = json!(hex(callee));
        view["superclass"] = json!(parent);
        view["call_site"] = json!(hex(site));
        view["evidence"] = json!(evidence);
    } else if !named {
        return None;
    } else if !is_class
        && !class.ivars.is_empty()
        && !session.out_of_budget()
        && let Some(graph) = method_graph(image, entry)
    {
        let intel = md.meta.is_x86_64();
        let ir = ir::lift_function(&graph);
        // A verified import stub can end in an indirect jump. Outside that
        // case require full traversal, even when ABI calls lift as partial.
        if (graph.status == crate::analysis::AnalysisStatus::Complete || ir.blocks.len() == 2)
            && let Some(bridge) = swift_fields::string_bridge(image, md, &ir, class, m)
        {
            text.push_str(&format!(
                "// Inferred Swift bridge · {}.{} · Swift.String · +{} · {} bytes\n",
                bridge["swift_owner"].as_str()?,
                bridge["field"].as_str()?,
                bridge["offset"].as_u64()?,
                bridge["size"].as_u64()?
            ));
            text.push_str(bridge["expression"].as_str()?);
            text.push('\n');
            if text.len() > limit {
                return None;
            }
            view.as_object_mut()?.extend(bridge.as_object()?.clone());
            view["text"] = json!(text);
            return Some(view);
        }
        let expr = if let Some(expr) = scalar::infer(&ir, intel, class, m) {
            // Keep the first access for clients predating multi-field expressions.
            view["field_access"] = expr.reads.first()?.clone();
            view["field_accesses"] = Value::Array(expr.reads);
            if let Some(branch) = expr.branch {
                view["basis"] = json!("integer_cfg");
                view["branch"] = branch;
            } else {
                view["basis"] = json!("integer_ir");
            }
            Some(expr.statement)
        } else if let Some(access) = access::infer(&ir, intel, class, m) {
            text.push_str(&format!(
                "// {} {} at +{} ({} bytes), instruction {}\n",
                access.operation,
                super::import_view::line(access.field)?,
                access.offset,
                access.size,
                access.instruction
            ));
            view["field_access"] = json!(access);
            access.expression
        } else {
            None
        };
        if let Some(expr) = expr {
            view["kind"] = json!("objc_field_access");
            view["expression"] = json!(expr);
            text.push_str(&format!("{signature} {{\n    {expr}\n}}\n"));
        } else {
            text.push_str(&format!("{signature};\n"));
        }
    } else {
        text.push_str(&format!("{signature};\n"));
    }
    if text.len() > limit {
        return None;
    }
    view["text"] = json!(text);
    Some(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_imp_excludes_categories_and_shared_implementations() {
        let index = MethodIndex(vec![
            (10, 1, 0),
            (20, 0, 1),
            (20, 1, 2),
            (30, u32::MAX, 0),
            (40, 2, 3),
            (40, u32::MAX, 0),
        ]);
        assert_eq!(index.unique(10), Some((1, 0)));
        for pc in [0, 11, 20, 30, 40, 41] {
            assert_eq!(index.unique(pc), None);
        }
    }

    #[test]
    fn a_runtime_name_from_an_unrelated_provider_is_not_a_call_summary() {
        for (symbol, provider) in [
            ("_objc_msgSendSuper2", "/usr/lib/libobjc.A.dylib"),
            ("_swift_getObjectType", "/usr/lib/swift/libswiftCore.dylib"),
        ] {
            assert_eq!(runtime_import(symbol, provider), Some(symbol));
            assert_eq!(runtime_import(symbol, "/tmp/other.dylib"), None);
            assert_eq!(runtime_import("_other", provider), None);
        }
    }
}
