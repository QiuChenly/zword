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

fn render(ty: &SwiftType, meta: &MachoMeta, protocols: &[&str]) -> Result<String> {
    let mut s = format!(
        "// Swift pseudocode for {}\n// Descriptor {:#x} · {:?}\n",
        line(ty.qualified_name.as_deref().unwrap_or("?")),
        ty.address,
        ty.status
    );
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
    for f in &ty.fields {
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
            let field_type = f
                .type_name
                .as_ref()
                .map(type_text)
                .unwrap_or_else(|| "_".into());
            let ownership = ["weak ", "unowned ", "unowned(unsafe) "]
                .into_iter()
                .find(|prefix| field_type.starts_with(prefix))
                .unwrap_or("");
            writeln!(
                s,
                "    {ownership}{keyword} {name}: {}",
                &field_type[ownership.len()..]
            )?;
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

fn header_members(
    text: &mut String,
    properties: &[crate::objc::ObjcProperty],
    group: &crate::objc::MethodGroup,
) -> Result<()> {
    for property in properties {
        writeln!(
            text,
            "// @property {}  {}",
            line(&property.name),
            line(&property.attributes)
        )?;
    }
    for (sign, methods) in [("-", &group.instance), ("+", &group.class)] {
        for m in methods {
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

/// Build a new project from a selected image. File creation is exclusive.
pub fn export(
    session: &Session<'_>,
    output: &Path,
    filter: Option<&str>,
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
    let swift_classes: BTreeMap<_, _> = types
        .iter()
        .filter(|(_, ty)| ty.kind == "class")
        .map(|(n, t)| (t.address, n.as_str()))
        .collect();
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
            .and_then(|addr| swift_classes.get(&addr).map(|n| (addr, *n)));
        if selected(name) || swift_link.is_some() {
            classes.push((name, class, swift_link));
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
    let mut attempted = 0;
    let mut bodies = 0;
    let mut incomplete = 0;
    for (name, ty) in &types {
        let protocols = conforms.get(&ty.address).map_or(&[][..], Vec::as_slice);
        let mut source = render(ty, &md.meta, protocols)?;
        let mut methods = vec![];
        if !ty.vtable.is_empty() {
            source.push_str(
                "\n    // Synthetic slot names. Parameter and return types are unknown.\n",
            );
        }
        for (slot, m) in ty.vtable.iter().enumerate() {
            let label = format!("{}_{}", m.kind, slot);
            let scope = if m.instance { "" } else { "static " };
            let asynchronous = if m.is_async { " async" } else { "" };
            writeln!(source, "    {scope}func {label}(...) {asynchronous} {{")?;
            let mut item = json!({"slot":slot,"kind":m.kind,"instance":m.instance,"async":m.is_async,"target":m.implementation.map(|v|format!("{v:#x}"))});
            let mut status = "unverified";
            if !m.is_async
                && let Some(pc) = m.implementation
                && md.meta.sections.iter().any(|s| {
                    s.flags & 0x8000_0400 != 0 && pc >= s.address && pc - s.address < s.size
                })
            {
                status = "not_requested";
                if attempted < method_limit
                    && !session.out_of_budget()
                    && source.len() < MAX_FRAGMENT / 2
                {
                    attempted += 1;
                    let options = DecompileOptions {
                        assume_entry: true,
                        max_bytes: 16384,
                        ..Default::default()
                    };
                    let result = decompile(session, &Subject::Address(pc), options);
                    status = "unavailable";
                    if let Ok(d) = result
                        && let Some(body) = d["pseudocode"].as_str()
                    {
                        bodies += 1;
                        status = if d["complete_text"] == true && d["analysis_status"] == "complete"
                        {
                            "complete"
                        } else {
                            "partial"
                        };
                        writeln!(
                            source,
                            "        // {pc:#x} ({status}, inferred native pseudocode)"
                        )?;
                        for row in body.lines() {
                            writeln!(source, "        // {}", line(row))?;
                        }
                    }
                }
            }
            if !matches!(status, "complete" | "partial") {
                writeln!(source, "        // {status}")?;
            }
            source.push_str("    }\n");
            ensure!(
                source.len() <= MAX_FRAGMENT,
                "Swift method listing size limit exceeded"
            );
            item["body_status"] = json!(status);
            item["synthetic_name"] = json!(label);
            methods.push(item);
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
    for (name, class, link) in classes {
        let mut text = format!("@interface {}", line(name));
        if let Some(base) = class.superclass.name() {
            write!(text, " : {}", line(base))?;
        }
        if !class.protocols.is_empty() {
            write!(text, " <{}>", line(&class.protocols.join(", ")))?;
        }
        text.push('\n');
        if let Some((addr, qualified)) = link {
            linked += 1;
            writeln!(text, "// Swift {} @ {addr:#x}", line(qualified))?;
        }
        if !class.ivars.is_empty() {
            text.push_str("{\n");
            for ivar in &class.ivars {
                writeln!(
                    text,
                    "    {} {};",
                    line(ivar.decoded_type.as_deref().unwrap_or("/* unknown */")),
                    line(&ivar.name)
                )?;
            }
            text.push_str("}\n");
        }
        header_members(&mut text, &class.properties, &class.methods)?;
        text.push_str("@end\n");
        let mut row = serde_json::to_value(class)?;
        if let Some((addr, qualified)) = link {
            row["swift_descriptor"] = json!(format!("{addr:#x}"));
            row["swift_type"] = json!(qualified);
        }
        project.add(name, class.address, "objc_class", &text, row)?;
    }
    for category in categories {
        let owner = category.class.name().unwrap_or("Unknown");
        let label = category.name.as_deref().unwrap_or("");
        let mut text = format!("@interface {} ({})\n", line(owner), line(label));
        header_members(&mut text, &category.properties, &category.methods)?;
        text.push_str("@end\n");
        project.add(
            &format!("{owner}+{label}"),
            category.address,
            "objc_category",
            &text,
            serde_json::to_value(category)?,
        )?;
    }
    for proto in objc_protocols {
        let name = proto.name.as_deref().unwrap_or("Unknown");
        let mut text = format!("@protocol {}\n@required\n", line(name));
        header_members(&mut text, &proto.properties, &proto.required)?;
        text.push_str("@optional\n");
        header_members(&mut text, &[], &proto.optional)?;
        text.push_str("@end\n");
        project.add(
            name,
            proto.address,
            "objc_protocol",
            &text,
            serde_json::to_value(proto)?,
        )?;
    }
    let summary = json!({"binary_id":session.binary_id,"architecture":md.meta.architecture(),"swift_status":swift.status,"objc_status":md.objc.status,"objc_headers":headers,"linked_swift_classes":linked,"types":types.len(),"protocols":protocols.len(),"incomplete_types":incomplete,"methods_attempted":attempted,"method_bodies":bodies,"warnings":swift.warnings,"objc_warnings":md.objc.warnings});
    let mut index = summary.clone();
    index["declarations"] = Value::Array(std::mem::take(&mut project.files));
    let links = std::mem::take(&mut project.links);
    project.write("README.md", links.as_bytes())?;
    project.write("index.json", &serde_json::to_vec_pretty(&index)?)?;
    let mut result = summary;
    result["output"] = json!(output);
    result["status"] = json!("written");
    Ok(result)
}
