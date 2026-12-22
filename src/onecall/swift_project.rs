//! Group Mach-O reflection records by Swift context. Nothing in the input
//! supplies a source path. The output is a reading aid, never a build target.
use super::{DecompileOptions, Session, Subject, decompile};
use crate::macho_meta::MachoMeta;
use crate::swift::{SwiftType, TypeName};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

#[path = "swift_layout.rs"]
mod layout;

pub(super) fn short_class(name: &str) -> Option<&str> {
    layout::runtime_class(name)
}
#[path = "swift_view.rs"]
mod view;

const MAX_TOTAL: usize = 256 * 1024 * 1024;
const MAX_FRAGMENT: usize = 1024 * 1024;

// Never interpret metadata strings as filenames, including '..', drive
// prefixes and hidden files. Preserve the full name separately in the index.
fn component(name: &str) -> String {
    let mut s: String = name
        .chars()
        .take(72)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let upper = s.to_ascii_uppercase();
    if s.is_empty()
        || matches!(upper.as_str(), "CON" | "AUX" | "NUL" | "PRN")
        || matches!(
            upper.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
    {
        s.insert(0, '_');
    }
    s
}

fn line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { c }).collect()
}

fn type_text(t: &TypeName) -> String {
    match t.demangled.as_deref() {
        Some(name) if t.state == "swift" => line(name),
        _ => "_".to_owned(),
    }
}

fn generic_parameters(ty: &SwiftType, meta: &MachoMeta) -> String {
    if !ty.generic {
        return String::new();
    }
    let header = if ty.kind == "class" { 44 } else { 28 };
    let count = ty
        .address
        .checked_add(header + 8)
        .and_then(|at| meta.u16(at));
    match count {
        Some(n @ 1..=26) => format!(
            "<{}>",
            (0..n)
                .map(|i| char::from(b'A' + i as u8).to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => "<_>".to_owned(),
    }
}

fn render(
    ty: &SwiftType,
    meta: &MachoMeta,
    protocols: &[&str],
    storage: Option<&layout::Storage>,
    class: Option<&crate::objc::ObjcClass>,
    accessors: &BTreeMap<String, Vec<String>>,
) -> Result<String> {
    let mut s = format!(
        "// Swift pseudocode for {}\n// Descriptor {:#x} · {:?}\n",
        line(ty.qualified_name.as_deref().unwrap_or("?")),
        ty.address,
        ty.status
    );
    if let Some(layout) = storage {
        writeln!(
            s,
            "// Value size {} bytes, stride {}, alignment {} (Swift value witness table)",
            layout.size, layout.stride, layout.alignment
        )?;
    }
    if let Some(class) = class {
        writeln!(
            s,
            "// Instance size {} bytes (class_ro_t), runtime name {}",
            class.instance_size,
            line(class.name.as_deref().unwrap_or("?"))
        )?;
    }
    if ty.generic {
        s.push_str("// Generic names are placeholders. Constraints may be missing.\n");
    }
    let mut bases = Vec::new();
    if let Some(parent) = &ty.superclass {
        bases.push(type_text(parent));
    }
    for &proto in protocols {
        bases.push(line(proto));
    }
    let suffix = if bases.is_empty() {
        String::new()
    } else {
        format!(": {}", bases.join(", "))
    };
    writeln!(
        s,
        "{} {}{}{} {{",
        ty.kind,
        line(ty.name.as_deref().unwrap_or("_")),
        generic_parameters(ty, meta),
        suffix
    )?;
    for (i, f) in ty.fields.iter().enumerate() {
        if let Some(offset) = storage.and_then(|s| s.offsets.get(i)) {
            writeln!(s, "    // Offset {offset} bytes")?;
        }
        let name = line(&f.name);
        if ty.kind == "enum" {
            let indirect = if f.indirect_case { "indirect " } else { "" };
            write!(s, "    {indirect}case {name}")?;
            if let Some(t) = &f.type_name {
                let text = type_text(t);
                if text.starts_with('(') && text.ends_with(')') && !text.contains(" -> ") {
                    s.push_str(&text);
                } else {
                    write!(s, "({text})")?;
                }
            } else if !ty.problems.is_empty() {
                s.push_str(" // payload unverified");
            }
            s.push('\n');
        } else {
            let keyword = if f.is_var { "var" } else { "let" };
            if let Some(accessor) = f.type_name.as_ref().and_then(|t| t.accessor.as_ref()) {
                writeln!(
                    s,
                    "    // Noncopyable runtime path: accessor {:#x}, type record {:#x}",
                    accessor.function, accessor.type_ref
                )?;
            }
            let field_type = f
                .type_name
                .as_ref()
                .map(type_text)
                .unwrap_or_else(|| "_".into());
            let ownership = ["weak ", "unowned ", "unowned(unsafe) "]
                .into_iter()
                .find(|prefix| field_type.starts_with(prefix))
                .unwrap_or("");
            write!(
                s,
                "    {ownership}{keyword} {name}: {}",
                &field_type[ownership.len()..]
            )?;
            if let Some(slots) = accessors.get(&f.name) {
                write!(s, "  // {}", slots.join(" · "))?;
            }
            s.push('\n');
        }
        ensure!(
            s.len() <= MAX_FRAGMENT,
            "Swift declaration exceeds the per-type output limit"
        );
    }
    for problem in &ty.problems {
        writeln!(s, "    // {}", line(problem))?;
    }
    Ok(s)
}

fn write_partial_storage(
    text: &mut String,
    ivar: &crate::objc::ObjcIvar,
    storage: &crate::objc::ivar_layout::Storage,
) -> Result<()> {
    use crate::objc::ivar_layout::Storage;
    let name = line(&ivar.name);
    let at = ivar.offset.map_or_else(String::new, |v| format!("+{v}, "));
    match storage {
        Storage::OpaquePointer => writeln!(
            text,
            "    opaque_pointer {name}; // {at}8 bytes, ^? (pointee and signature unavailable)"
        )?,
        Storage::VectorRegister { getter, register } => writeln!(
            text,
            "    vector_bits<128> {name}; // {at}16 bytes, getter {getter:#x} returns {register}, lane type unverified"
        )?,
        Storage::AnonymousRecord { members } => {
            writeln!(
                text,
                "    struct {{ // anonymous, offsets relative to {name}"
            )?;
            for m in members {
                writeln!(
                    text,
                    "        {} {}; // +{}, {} bytes",
                    m.spelling,
                    line(&m.name),
                    m.offset,
                    m.size
                )?;
            }
            writeln!(
                text,
                "    }} {name}; // {at}{} bytes, opaque pointers have no prototype",
                ivar.size
            )?;
        }
    }
    Ok(())
}

fn header_members(
    text: &mut String,
    properties: &[crate::objc::ObjcProperty],
    group: &crate::objc::MethodGroup,
    implementations: &Value,
) -> Result<()> {
    for property in properties {
        writeln!(
            text,
            "// @property {}  {}",
            line(&property.name),
            line(&property.attributes)
        )?;
    }
    for (sign, key, methods) in [
        ("-", "instance", &group.instance),
        ("+", "class", &group.class),
    ] {
        for (i, m) in methods.iter().enumerate() {
            if let Some(signature) = &m.signature {
                write!(text, "{};", line(signature))?;
            } else {
                write!(
                    text,
                    "// {sign} {} (signature unavailable)",
                    line(&m.selector)
                )?;
            }
            if let Some(pc) = m.imp {
                write!(text, "  // IMP {pc:#x}")?;
                let entry = &implementations[key][i];
                if let Some(prop) = m.property.as_deref() {
                    write!(text, " · property {}", line(prop))?;
                    if let Some(field) = m.backing_ivar.as_deref() {
                        write!(text, " · declared storage {}", line(field))?;
                    }
                }
                let accesses = entry["field_accesses"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(&entry["field_access"]));
                for access in accesses {
                    if let (Some(op), Some(field), Some(site)) = (
                        access["operation"].as_str(),
                        access["field"].as_str(),
                        access["instruction"].as_str(),
                    ) {
                        write!(text, " · {op} {} @ {site}", line(field))?;
                    }
                }
                if let Some(path) = entry["body_path"].as_str() {
                    let status = entry["body_status"].as_str().unwrap_or("unverified");
                    write!(text, " · {path} ({status})")?;
                    if let Some(source) = entry["source_path"].as_str() {
                        let lang = if source.ends_with(".m") {
                            "Objective-C"
                        } else {
                            "Swift"
                        };
                        write!(text, " · {lang}: {source}")?;
                    }
                }
            }
            text.push('\n');
            ensure!(
                text.len() <= MAX_FRAGMENT,
                "Objective-C header size limit exceeded"
            );
        }
    }
    Ok(())
}

struct Project<'a> {
    root: &'a Path,
    bytes: usize,
    index_bytes: usize,
    files: Vec<Value>,
    paths: BTreeSet<String>,
    links: String,
}

impl Project<'_> {
    fn write(&mut self, path: &str, content: &[u8]) -> Result<()> {
        ensure!(
            content.len() <= MAX_TOTAL - self.bytes,
            "Swift project size limit exceeded"
        );
        let path = self.root.join(path);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("creating {}", path.display()))?;
        file.write_all(content)?;
        self.bytes += content.len();
        Ok(())
    }
    fn add(
        &mut self,
        name: &str,
        address: u64,
        kind: &str,
        source: &str,
        mut row: Value,
    ) -> Result<()> {
        ensure!(
            source.len() <= MAX_FRAGMENT,
            "Swift fragment size limit exceeded"
        );
        let mut names: Vec<_> = name.split('.').map(component).collect();
        let leaf = names.pop().unwrap_or_default();
        if names.is_empty() {
            names.push("Unqualified".into());
        }
        if names.len() > 12 {
            names.truncate(12);
            names.push(format!("Context_{address:x}"));
        }
        let (dir, ext) = if kind.starts_with("objc_") {
            (format!("Headers/{kind}"), "h")
        } else {
            (format!("Sources/{}", names.join("/")), "swift")
        };
        let mut path = format!("{dir}/{leaf}.{ext}");
        if !self.paths.insert(path.to_ascii_lowercase()) {
            path = format!("{dir}/{leaf}_{address:x}_{}.{ext}", self.files.len());
            ensure!(
                self.paths.insert(path.to_ascii_lowercase()),
                "duplicate Swift output path"
            );
        }
        fs::create_dir_all(self.root.join(&dir))?;
        self.write(&path, source.as_bytes())?;
        writeln!(
            self.links,
            "- `{kind}` [{}]({path})",
            line(name).replace(['[', ']', '<', '>', '`', '\\'], "_")
        )?;
        row["path"] = json!(path);
        row["name"] = json!(name);
        row["descriptor"] = json!(format!("{address:#x}"));
        row["kind"] = json!(kind);
        let size = serde_json::to_vec(&row)?.len();
        // Bound the in-memory index separately from the output byte budget.
        self.index_bytes += size;
        ensure!(
            size <= MAX_FRAGMENT
                && self.index_bytes <= MAX_TOTAL / 4
                && self.links.len() <= MAX_TOTAL / 4,
            "Swift index size limit exceeded"
        );
        self.files.push(row);
        Ok(())
    }
}

struct Methods<'a> {
    metadata: &'a crate::macho_meta_query::ImageMetadata,
    wanted: Option<&'a str>,
    limit: usize,
    attempted: usize,
    bodies: Vec<Value>,
    links: String,
}

impl Methods<'_> {
    fn recover(
        &mut self,
        project: &mut Project<'_>,
        session: &Session<'_>,
        objc: bool,
        owner: &str,
        name: &str,
        pc: Option<u64>,
        context: Option<view::Context<'_>>,
    ) -> Result<Value> {
        let meta = &self.metadata.meta;
        let Some(pc) = pc.filter(|pc| {
            meta.sections
                .iter()
                .any(|s| s.flags & 0x8000_0400 != 0 && *pc >= s.address && *pc - s.address < s.size)
        }) else {
            return Ok(json!({"body_status":"unverified"}));
        };
        let mut entry = json!({"body_status":"not_requested", "target":format!("{pc:#x}")});
        if self.wanted.is_some_and(|n| n != name)
            || self.attempted >= self.limit
            || session.out_of_budget()
        {
            return Ok(entry);
        }
        self.attempted += 1;
        let options = DecompileOptions {
            assume_entry: true,
            max_bytes: 65536,
            ..Default::default()
        };
        let result = decompile(session, &Subject::Address(pc), options);
        entry["body_status"] = json!("unavailable");
        let Ok(d) = result else { return Ok(entry) };
        let Some(body) = d["pseudocode"].as_str() else {
            return Ok(entry);
        };
        let state = if d["complete_text"] == true && d["analysis_status"] == "complete" {
            "complete"
        } else {
            "partial"
        };
        let dir = format!("Implementations/{}", component(owner));
        let mut path = format!("{dir}/{}_{pc:x}.c", component(name));
        if !project.paths.insert(path.to_ascii_lowercase()) {
            path = format!("{dir}/{}_{pc:x}_{}.c", component(name), self.attempted);
            ensure!(
                project.paths.insert(path.to_ascii_lowercase()),
                "method path collision"
            );
        }
        fs::create_dir_all(project.root.join(&dir))?;
        let label = format!("{} · {}", line(owner), line(name));
        let content =
            format!("// {label} @ {pc:#x}\n// Inferred native pseudocode ({state})\n{body}");
        project.write(&path, content.as_bytes())?;
        entry["body_status"] = json!(state);
        entry["body_path"] = json!(path);
        entry["complete_text"] = d["complete_text"].clone();
        entry["owner"] = json!(owner);
        entry["method"] = json!(name);
        write!(
            self.links,
            "- [{}]({path}) · `{pc:#x}` · {state}",
            label.replace(['[', ']', '<', '>', '`', '\\'], "_")
        )?;
        if objc
            && d["complete_text"] == true
            && let Some(method) =
                super::semantic::for_project(session, self.metadata, pc, options.max_bytes)
            && method["selector"] == name
        {
            if method["kind"] != "objc_method"
                && let Some(source) = method["text"].as_str()
            {
                let source_path = format!("{}.m", path.trim_end_matches(".c"));
                project.write(
                    &source_path,
                    format!("// Native listing: {path}\n{source}").as_bytes(),
                )?;
                write!(self.links, " · [Objective-C interpretation]({source_path})")?;
                entry["source_path"] = json!(source_path);
            }
            entry["method_view"] = method;
        }
        if !objc
            && d["complete_text"] == true
            && context.is_some()
            && (name.starts_with("getter_") || name.starts_with("setter_"))
            && let Some(swift) =
                super::semantic::swift_accessor(session, self.metadata, pc, None, options.max_bytes)
            && let Some(text) = swift["text"].as_str()
        {
            let source_path = format!("{}.swift", path.trim_end_matches(".c"));
            project.write(
                &source_path,
                format!("// Native listing: {path}\n{text}").as_bytes(),
            )?;
            write!(self.links, " · [Swift accessor]({source_path})")?;
            entry["source_path"] = json!(source_path);
            entry["source_view"] = swift;
        }
        if d["complete_text"] == true
            && entry.get("source_path").is_none()
            && let Some(ctx) = context
            && let Some(view) = view::infer(ctx, meta.is_x86_64(), name, body)
        {
            let source_path = format!("{}.swift", path.trim_end_matches(".c"));
            let text = format!(
                "// Inferred expression for {label}, native analysis {state}\n// self.{}: {} at +{}, {} bytes\n// Native listing: {path}\n{}\n",
                view.field, view.field_type, view.offset, view.size, view.expression
            );
            project.write(&source_path, text.as_bytes())?;
            write!(self.links, " · [Swift expression]({source_path})")?;
            entry["source_view"] = json!(view);
            entry["source_path"] = json!(source_path);
        }
        self.links.push('\n');
        self.bodies.push(entry.clone());
        Ok(entry)
    }

    fn objc(
        &mut self,
        project: &mut Project<'_>,
        session: &Session<'_>,
        owner: &str,
        group: &crate::objc::MethodGroup,
        row: &mut Value,
        context: Option<view::Context<'_>>,
    ) -> Result<()> {
        for (key, items) in [("instance", &group.instance), ("class", &group.class)] {
            for (i, m) in items.iter().enumerate() {
                let evidence = self.recover(
                    project,
                    session,
                    true,
                    owner,
                    &m.selector,
                    m.imp,
                    context.filter(|_| key == "instance"),
                )?;
                for field in ["field_access", "field_accesses"] {
                    if let Some(access) = evidence["method_view"].get(field) {
                        row["methods"][key][i][field] = access.clone();
                    }
                }
                for k in ["body_status", "body_path", "complete_text", "source_path"] {
                    if let Some(v) = evidence.get(k) {
                        row["methods"][key][i][k] = v.clone();
                    }
                }
            }
        }
        Ok(())
    }
}

fn display_class(
    target: &crate::objc::ClassTarget,
    names: &BTreeMap<u64, String>,
) -> Option<String> {
    if let crate::objc::ClassTarget::Local { address, .. } = target
        && let Some(name) = names.get(address)
    {
        return Some(name.clone());
    }
    let name = target.name()?;
    Some(layout::runtime_class(name).unwrap_or(name).to_owned())
}

// Only rewrite a complete class pointer from an ObjC encoding. Keep the
// encoding and its original decoded_type in the index for disambiguation.
fn runtime_pointer(ty: &str) -> Option<(&str, String)> {
    let raw = ty.strip_suffix(" *")?;
    let class = layout::runtime_class(raw)?;
    Some((raw, format!("{class} *")))
}

#[test]
fn simple_runtime_pointer_preserves_original_class() {
    let raw = "_TtC9TrailBook8Timeline";
    assert_eq!(
        runtime_pointer(&format!("{raw} *")),
        Some((raw, "Timeline *".into()))
    );
    for ty in [
        "NSString *",
        "_TtC9TrailBook8Timeline **",
        "_TtC9TrailBook8TimelineX *",
    ] {
        assert_eq!(runtime_pointer(ty), None);
    }
}

/// Build a new project from a selected image. File creation is exclusive.
pub fn export(
    session: &Session<'_>,
    output: &Path,
    filter: Option<&str>,
    method: Option<&str>,
    method_limit: usize,
) -> Result<Value> {
    ensure!(method_limit <= 4096, "method limit exceeds 4096");
    let (_, image) = session
        .image()?
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let parsed = crate::macho_meta_query::for_binary(session.binary_id, image);
    let md = parsed
        .as_ref()
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .as_ref()
        .context("expected a Mach-O image")?;
    let swift = &md.swift;
    let filter = filter.map(str::to_lowercase);
    let selected = |name: &str| {
        filter
            .as_ref()
            .is_none_or(|f| name.to_lowercase().contains(f))
    };
    let name_of = |t: &SwiftType| {
        t.qualified_name
            .clone()
            .or_else(|| t.name.clone())
            .unwrap_or_else(|| format!("Unknown.Type_{:x}", t.address))
    };
    let mut types: Vec<_> = swift
        .types
        .iter()
        .map(|ty| (name_of(ty), ty))
        .filter(|(n, _)| selected(n))
        .collect();
    types.sort_by_key(|(n, t)| (n.clone(), t.address));
    let mut protocols: Vec<_> = swift
        .protocols
        .iter()
        .filter_map(|p| {
            p.qualified_name
                .as_ref()
                .or(p.name.as_ref())
                .map(|n| (n, p))
        })
        .filter(|(n, _)| selected(n))
        .collect();
    protocols.sort_by_key(|(n, p)| (*n, p.address));
    let fixups = image.macho_fixups();
    let pointers = crate::macho_meta::pointer_source(&md.meta, fixups.as_deref());
    let storage = layout::values(&md.meta, pointers.as_ref(), &types);
    let swift_classes: BTreeMap<_, _> = swift
        .types
        .iter()
        .filter(|ty| ty.kind == "class")
        .map(|ty| (ty.address, ty))
        .collect();
    let mut linked_classes = BTreeMap::new();
    let mut runtime_names = BTreeMap::new();
    let mut classes = Vec::new();
    for class in &md.objc.classes {
        let Some(name) = class.name.as_deref() else {
            continue;
        };
        // On 64-bit Apple targets the Swift class descriptor pointer
        // follows the ObjC header and the fixed Swift class size fields.
        // Never associate records by spelling alone (including @objc aliases).
        let swift_link = class
            .swift
            .then_some(class.address)
            .and_then(|a| a.checked_add(64))
            .and_then(|slot| pointers.read_ptr(slot).target())
            .and_then(|addr| swift_classes.get(&addr).copied());
        if let Some(ty) = swift_link {
            linked_classes
                .entry(ty.address)
                .and_modify(|c| *c = None)
                .or_insert(Some(class));
        }
        let display = if name.starts_with("_Tt") {
            swift_link
                .and_then(|ty| ty.name.clone())
                .or_else(|| layout::runtime_class(name).map(str::to_owned))
                .unwrap_or_else(|| name.to_owned())
        } else {
            name.to_owned()
        };
        runtime_names.insert(class.address, display.clone());
        if selected(name)
            || selected(&display)
            || swift_link.is_some_and(|ty| selected(&name_of(ty)))
        {
            classes.push((name, display, class, swift_link));
        }
    }
    let categories: Vec<_> = md
        .objc
        .categories
        .iter()
        .filter(|c| {
            selected(c.class.name().unwrap_or("")) || selected(c.name.as_deref().unwrap_or(""))
        })
        .collect();
    let objc_protocols: Vec<_> = md
        .objc
        .protocols
        .iter()
        .filter(|p| p.name.as_deref().is_some_and(&selected))
        .collect();
    let headers = classes.len() + categories.len() + objc_protocols.len();
    ensure!(
        types.len() + protocols.len() + headers > 0,
        "no matching Swift or Objective-C descriptors in the selected image"
    );
    ensure!(
        types.len() + protocols.len() + headers <= 32768,
        "select fewer types with --filter"
    );
    let mut conforms: BTreeMap<u64, Vec<&str>> = BTreeMap::new();
    for c in &swift.conformances {
        if let (Some(addr), Some(proto)) = (c.type_descriptor, c.protocol.as_deref()) {
            conforms.entry(addr).or_default().push(proto);
        }
    }
    fs::create_dir(output)
        .with_context(|| format!("creating new project directory {}", output.display()))?;
    let mut project = Project {
        root: output,
        bytes: 0,
        index_bytes: 0,
        files: vec![],
        paths: BTreeSet::new(),
        links: format!(
            "# Swift and Objective-C pseudocode\n\n{} · {} Swift types · {} protocols · {headers} headers\n\nPaths follow metadata contexts. Generic names are placeholders. Method fragments are inferred native pseudocode. A missing body does not imply an empty implementation. See `index.json` for evidence and partial results.\n\n",
            md.meta.architecture(),
            types.len(),
            protocols.len()
        ),
    };
    let mut code = Methods {
        metadata: md,
        wanted: method,
        limit: method_limit,
        attempted: 0,
        bodies: Vec::new(),
        links: String::new(),
    };
    let mut incomplete = 0;
    for (name, ty) in &types {
        let protocols = conforms.get(&ty.address).map_or(&[][..], Vec::as_slice);
        let value_layout = storage.get(&ty.address);
        let objc_class = linked_classes.get(&ty.address).copied().flatten();
        let mut listing = String::new();
        let mut accessors = BTreeMap::<String, Vec<String>>::new();
        let mut methods = vec![];
        for (slot, m) in ty.vtable.iter().enumerate() {
            let label = format!("{}_{}", m.kind, slot);
            let scope = if m.instance { "" } else { "static " };
            let asynchronous = if m.is_async { " async" } else { "" };
            let mut item = code.recover(
                &mut project,
                session,
                false,
                name,
                &label,
                m.implementation.filter(|_| !m.is_async),
                objc_class
                    .filter(|_| m.instance)
                    .map(|class| view::Context {
                        class,
                        ty,
                        bridged: false,
                    }),
            )?;
            let location = item["body_path"]
                .as_str()
                .or_else(|| item["body_status"].as_str())
                .unwrap_or("unverified");
            if matches!(m.kind, "getter" | "setter")
                && let (Some(field), Some(target)) = (
                    item["source_view"]["field"].as_str(),
                    item["target"].as_str(),
                )
            {
                // A stored property's accessors belong with the declaration.
                // Emitting a getter that reads itself suggests recursion.
                let operation = if m.kind == "getter" { "get" } else { "set" };
                accessors
                    .entry(field.to_owned())
                    .or_default()
                    .push(format!("{operation} {target}"));
            } else if let Some(expr) = item["source_view"]["expression"].as_str() {
                writeln!(listing, "    // Inferred from {location}")?;
                for row in expr.lines() {
                    writeln!(listing, "    {row}")?;
                }
            } else {
                writeln!(
                    listing,
                    "    {scope}func {label}(...){asynchronous} {{ /* {location} */ }}"
                )?;
            }
            ensure!(
                listing.len() <= MAX_FRAGMENT,
                "Swift method listing size limit exceeded"
            );
            item["slot"] = json!(slot);
            item["kind"] = json!(m.kind);
            item["instance"] = json!(m.instance);
            item["async"] = json!(m.is_async);
            item["synthetic_name"] = json!(label);
            methods.push(item);
        }
        let mut source = render(
            ty,
            &md.meta,
            protocols,
            value_layout,
            objc_class,
            &accessors,
        )?;
        if !listing.is_empty() {
            source.push_str("\n    // Synthetic slot names. Unresolved signatures use (...).\n");
            source.push_str(&listing);
        }
        for (n, over) in ty.overrides.iter().enumerate() {
            let owner = over
                .class
                .as_deref()
                .map(line)
                .unwrap_or_else(|| "unknown".into());
            let target = over
                .implementation
                .map_or_else(|| "unknown".into(), |a| format!("{a:#x}"));
            writeln!(source, "    // Override {n} of {owner} @ {target}")?;
        }
        source.push_str("}\n");
        let unresolved = ty
            .fields
            .iter()
            .filter(|f| f.type_name.as_ref().is_some_and(|t| t.state != "swift"))
            .count();
        incomplete +=
            usize::from(unresolved != 0 || ty.status != crate::macho_meta::MetaStatus::Complete);
        let declaration = json!({
            "status": ty.status, "layout": ty.layout(&md.meta), "fields": ty.fields,
            "value_layout": value_layout, "instance_size": objc_class.map(|class|class.instance_size),
            "runtime_name": objc_class.and_then(|class|class.name.as_ref()),
            "unresolved_types": unresolved, "conformances": protocols,
            "superclass": ty.superclass, "methods": methods, "problems": ty.problems,
            "overrides": ty.overrides, "generic": ty.generic,
            "access_function": ty.access_function.map(|pc|format!("{pc:#x}")),
        });
        project.add(name, ty.address, ty.kind, &source, declaration)?;
    }
    for (name, p) in &protocols {
        let mut source = format!(
            "// {}\nprotocol {} {{\n",
            line(name),
            line(p.name.as_deref().unwrap_or("_"))
        );
        for assoc in &p.associated_types {
            writeln!(source, "    associatedtype {}", line(assoc))?;
        }
        writeln!(
            source,
            "    // {} requirements in the descriptor\n}}",
            p.requirements
        )?;
        project.add(name,p.address,"protocol",&source,json!({"status":p.status,"associated_types":p.associated_types,"requirements":p.requirements,"problems":p.problems}))?;
    }
    let mut linked = 0;
    for (raw, display, class, link) in classes {
        let mut row = serde_json::to_value(class)?;
        row["runtime_name"] = json!(raw);
        let mut text = format!(
            "// Runtime name: {}\n// Instance size: {} bytes (class_ro_t), own ivars start at {}\n",
            line(raw),
            class.instance_size,
            class.instance_start
        );
        let mut fields = BTreeMap::new();
        if let Some(ty) = link {
            linked += 1;
            let qualified = name_of(ty);
            writeln!(text, "// Swift {} @ {:#x}", line(&qualified), ty.address)?;
            row["swift_descriptor"] = json!(format!("{:#x}", ty.address));
            row["swift_type"] = json!(qualified);
            for f in &ty.fields {
                fields
                    .entry(f.name.as_str())
                    .and_modify(|v| *v = None)
                    .or_insert(f.type_name.as_ref().and_then(|t| t.demangled.as_deref()));
            }
        }
        let superclass = display_class(&class.superclass, &runtime_names);
        if let Some(raw_base) = class.superclass.name()
            && superclass.as_deref().is_some_and(|base| base != raw_base)
        {
            writeln!(text, "// Superclass runtime name: {}", line(raw_base))?;
        }
        write!(text, "@interface {}", line(&display))?;
        if let Some(base) = superclass {
            write!(text, " : {}", line(&base))?;
            row["display_superclass"] = json!(base);
        }
        if !class.protocols.is_empty() {
            write!(text, " <{}>", line(&class.protocols.join(", ")))?;
        }
        text.push('\n');
        if !class.ivars.is_empty() {
            text.push_str("{\n");
            for (i, ivar) in class.ivars.iter().enumerate() {
                let swift = fields.get(ivar.name.as_str()).copied().flatten();
                if let Some(ty) = swift {
                    row["ivars"][i]["swift_type"] = json!(ty);
                }
                if swift.is_none()
                    && let Some(storage) = &ivar.storage
                {
                    write_partial_storage(&mut text, ivar, storage)?;
                    ensure!(
                        text.len() <= MAX_FRAGMENT,
                        "ivar listing size limit exceeded"
                    );
                    continue;
                }
                let (ty, basis) = match (swift, ivar.decoded_type.as_deref()) {
                    (Some(t), _) => (t, "Swift reflection"),
                    (_, Some(t)) if !t.is_empty() && t != "?" => (t, "ObjC encoding"),
                    _ => ("/* unresolved */", "no type evidence"),
                };
                let pointer = if swift.is_none() {
                    runtime_pointer(ty)
                } else {
                    None
                };
                let offset = ivar.offset.map(|n| format!("+{n}, ")).unwrap_or_default();
                let display_type = pointer.as_ref().map_or(ty, |(_, name)| name.as_str());
                write!(
                    text,
                    "    {} {}; // {offset}{} bytes, {basis}",
                    line(display_type),
                    line(&ivar.name),
                    ivar.size
                )?;
                if let Some((raw_type, name)) = pointer {
                    write!(text, ", runtime name: {}", line(raw_type))?;
                    row["ivars"][i]["display_type"] = json!(name);
                }
                text.push('\n');
                ensure!(
                    text.len() <= MAX_FRAGMENT,
                    "ivar listing size limit exceeded"
                );
            }
            text.push_str("}\n");
        }
        code.objc(
            &mut project,
            session,
            &display,
            &class.methods,
            &mut row,
            link.map(|ty| view::Context {
                class,
                ty,
                bridged: true,
            }),
        )?;
        header_members(
            &mut text,
            &class.properties,
            &class.methods,
            &row["methods"],
        )?;
        text.push_str("@end\n");
        project.add(&display, class.address, "objc_class", &text, row)?;
    }
    for category in categories {
        let owner =
            display_class(&category.class, &runtime_names).unwrap_or_else(|| "Unknown".into());
        let label = category.name.as_deref().unwrap_or("");
        let mut text = format!(
            "// Runtime name: {}\n@interface {} ({})\n",
            line(category.class.name().unwrap_or("?")),
            line(&owner),
            line(label)
        );
        let name = format!("{owner}+{label}");
        let mut row = serde_json::to_value(category)?;
        code.objc(
            &mut project,
            session,
            &name,
            &category.methods,
            &mut row,
            None,
        )?;
        header_members(
            &mut text,
            &category.properties,
            &category.methods,
            &row["methods"],
        )?;
        text.push_str("@end\n");
        project.add(&name, category.address, "objc_category", &text, row)?;
    }
    for proto in objc_protocols {
        let name = proto.name.as_deref().unwrap_or("Unknown");
        let mut text = format!("@protocol {}\n@required\n", line(name));
        header_members(&mut text, &proto.properties, &proto.required, &Value::Null)?;
        text.push_str("@optional\n");
        header_members(&mut text, &[], &proto.optional, &Value::Null)?;
        text.push_str("@end\n");
        project.add(
            name,
            proto.address,
            "objc_protocol",
            &text,
            serde_json::to_value(proto)?,
        )?;
    }
    let summary = json!({"binary_id":session.binary_id,"architecture":md.meta.architecture(),"swift_status":swift.status,"objc_status":md.objc.status,"objc_headers":headers,"linked_swift_classes":linked,"types":types.len(),"protocols":protocols.len(),"incomplete_types":incomplete,"methods_attempted":code.attempted,"method_bodies":code.bodies.len(),"layouts":storage.len(),"warnings":swift.warnings,"objc_warnings":md.objc.warnings});
    if !code.links.is_empty() {
        project.links.push_str("\n## Implementations\n\n");
        project.links.push_str(&code.links);
    }
    let mut index = summary.clone();
    index["implementations"] = Value::Array(code.bodies);
    index["declarations"] = Value::Array(std::mem::take(&mut project.files));
    let links = std::mem::take(&mut project.links);
    project.write("README.md", links.as_bytes())?;
    project.write("index.json", &serde_json::to_vec_pretty(&index)?)?;
    let mut result = summary;
    result["output"] = json!(output);
    result["status"] = json!("written");
    Ok(result)
}
