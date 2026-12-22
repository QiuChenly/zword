//! Filesystem rendering for the Qt metadata reader.
use super::{MetaObject, Method, recover};
use crate::classes::demangle::{Work, itanium_symbol_within};
use crate::function_index::{FunctionIndex, NameKind};
use crate::onecall::{DecompileOptions, Session, Subject, decompile};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

struct Project<'a> {
    output: &'a Path,
    remaining: usize,
    links: String,
    symbols: BTreeMap<String, Option<u64>>,
    bodies: BTreeMap<(u64, u64), Value>,
    selection: Option<&'a str>,
    limit: usize,
}

fn wanted(method: &Method, selection: Option<&str>) -> bool {
    selection.is_none_or(|s| s == method.name || s == method.signature())
}

// Only accept unique, exact C++ demangled signatures from the function
// index. In particular a bare name cannot disambiguate overloads.
fn match_symbols(index: &FunctionIndex, symbols: &mut BTreeMap<String, Option<u64>>) {
    // Index details omit the argument list. Re-demangle only selected
    // owners and method names, using a single bounded work allowance.
    let wanted: BTreeSet<_> = symbols
        .keys()
        .filter_map(|s| s.split_once('(').map(|(base, _)| base.to_owned()))
        .collect();
    let mut work = Work::new(8_000_000);
    for i in 0..index.name_count() {
        let name = index.name(i);
        if name.kind != NameKind::Function
            || name.inferred_from.is_some()
            || !name.detail.is_some_and(|s| wanted.contains(s))
        {
            continue;
        }
        let raw = if name.name.starts_with("__Z") {
            &name.name[1..]
        } else {
            name.name
        };
        if let Ok(decoded) = itanium_symbol_within(raw, &mut work)
            && decoded.clones.is_empty()
            && decoded.special.is_none()
            && let Some(slot) = symbols.get_mut(&decoded.text)
        {
            *slot = Some(match *slot {
                None => name.address,
                Some(pc) if pc == name.address => pc,
                _ => 0,
            });
        }
    }
}

fn body_note(
    class: &MetaObject,
    method: &Method,
    direct: bool,
    pc: u64,
    state: &str,
) -> Result<String> {
    let mut text = format!("// Inferred pseudocode ({state}) at {pc:#x}\n");
    if direct {
        writeln!(
            text,
            "// Symbol match for {} {}",
            method.result,
            method.cpp_name(&class.name)
        )?;
    } else {
        writeln!(
            text,
            "// Shared {}::qt_static_metacall (QMetaObject {:#x})",
            class.name, class.address
        )?;
        writeln!(
            text,
            "// InvokeMetaMethod local IDs [0, {}). Individual machine-code ranges are unverified.",
            class.methods.len()
        )?;
        for m in &class.methods {
            writeln!(
                text,
                "// [{}] {} {} {}{}",
                m.local_index,
                m.kind,
                m.result,
                m.signature(),
                m.qualifier()
            )?;
        }
    }
    Ok(text)
}

impl Project<'_> {
    fn write(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() <= self.remaining,
            "Qt project size limit exceeded"
        );
        self.remaining -= bytes.len();
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.output.join(path))?
            .write_all(bytes)?;
        Ok(())
    }

    fn implementation(
        &mut self,
        session: &Session<'_>,
        class: &MetaObject,
        m: &Method,
        entry: &mut Value,
        header: &mut String,
    ) -> Result<()> {
        if self.limit == 0 || !wanted(m, self.selection) {
            return Ok(());
        }
        let direct = self
            .symbols
            .get(&m.cpp_name(&class.name))
            .copied()
            .flatten()
            .filter(|pc| *pc != 0 && class.dispatcher != Some(*pc));
        let Some(pc) = direct.or(class.dispatcher) else {
            return Ok(());
        };
        let kind = if direct.is_some() {
            "method"
        } else {
            "dispatcher"
        };
        entry["code_kind"] = json!(kind);
        entry["target"] = json!(format!("{pc:#x}"));
        // Coalesced dispatchers may have the same PC in different classes.
        let key = (class.address, pc);
        if self.bodies.len() < self.limit && !self.bodies.contains_key(&key) {
            let mut body = json!({"body_status":"unavailable"});
            let opts = DecompileOptions {
                assume_entry: true,
                max_bytes: 65536,
                ..Default::default()
            };
            if let Ok(answer) = decompile(session, &Subject::Address(pc), opts)
                && let Some(text) = answer["pseudocode"].as_str()
            {
                let state =
                    if answer["analysis_status"] == "complete" && answer["complete_text"] == true {
                        "complete"
                    } else {
                        "partial"
                    };
                let path = format!("Implementations/{:x}_{pc:x}.cpp", class.address);
                let mut annotated = body_note(class, m, direct.is_some(), pc, state)?;
                annotated.push_str(text);
                self.write(&path, annotated.as_bytes())?;
                body = json!({"body_status":state,"body_path":path,"complete_text":answer["complete_text"]});
            }
            self.bodies.insert(key, body);
        }
        if let Some(body) = self.bodies.get(&key) {
            entry["body_status"] = body["body_status"].clone();
            if let Some(path) = body["body_path"].as_str() {
                entry["body_path"] = json!(path);
                entry["complete_text"] = body["complete_text"].clone();
                write!(header, " · {kind} {path}")?;
                writeln!(
                    self.links,
                    "- [{} · {} · {kind}]({path})",
                    m.name, m.local_index
                )?;
            }
        }
        Ok(())
    }

    fn declaration(&mut self, session: &Session<'_>, class: &MetaObject) -> Result<Value> {
        let file: String = class
            .name
            .chars()
            .take(80)
            .map(|ch| if ch == ':' { '_' } else { ch })
            .collect();
        let path = format!("Headers/{file}_{:x}.hpp", class.address);
        let mut row = serde_json::to_value(class)?;
        row["path"] = json!(path);
        let mut header = format!(
            "// QMetaObject {:#x}, moc revision {}\nclass {}",
            class.address, class.revision, class.name
        );
        if let Some(parent) = &class.superclass {
            write!(header, " : public {parent}")?;
        }
        header.push_str(" {\n");
        for (key, value) in &class.class_info {
            writeln!(header, "    Q_CLASSINFO({key:?}, {value:?})")?;
        }
        for p in &class.properties {
            write!(header, "    Q_PROPERTY({} {}", p.ty, p.name)?;
            if let Some(id) = p.notify_index {
                write!(header, " NOTIFY {}", class.methods[id as usize].name)?;
            }
            writeln!(header, ") // flags {:#x}", p.flags)?;
        }
        for e in &class.enums {
            let scoped = if e.flags & 2 != 0 { "class " } else { "" };
            let keys: Vec<_> = e
                .keys
                .iter()
                .map(|(key, value)| format!("{key} = {value:#x}"))
                .collect();
            writeln!(
                header,
                "    enum {scoped}{} {{ {} }};",
                e.name,
                keys.join(", ")
            )?;
        }
        writeln!(self.links, "## [{}]({path})\n", class.name)?;
        for (i, m) in class.methods.iter().enumerate() {
            let args: Vec<_> = m
                .arguments
                .iter()
                .map(|a| format!("{} {}", a.ty, a.name).trim_end().to_owned())
                .collect();
            write!(
                header,
                "    {}: {} {}({}){}; // {} [{}]",
                m.access,
                m.result,
                m.name,
                args.join(", "),
                m.qualifier(),
                m.kind,
                i
            )?;
            self.implementation(session, class, m, &mut row["methods"][i], &mut header)?;
            header.push('\n');
        }
        self.links.push('\n');
        header.push_str("};\n");
        self.write(&path, header.as_bytes())?;
        Ok(row)
    }
}

/// Emit declarations with local moc IDs, and native pseudocode at verified
/// entries. Shared `qt_static_metacall` bodies are marked as dispatchers.
pub fn export(
    session: &Session<'_>,
    output: &Path,
    filter: Option<&str>,
    method: Option<&str>,
    method_limit: usize,
) -> Result<Value> {
    ensure!(method_limit <= 4096, "method limit exceeds 4096");
    ensure!(!output.exists(), "Qt project output already exists");
    let (_, image) = session
        .image()?
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let meta = crate::macho_meta_query::qt_sections(image).map_err(anyhow::Error::msg)?;
    let mut report = recover(&meta, image.macho_fixups().as_deref());
    let filter = filter.map(str::to_ascii_lowercase);
    report.classes.retain(|c| {
        filter
            .as_ref()
            .is_none_or(|s| c.name.to_ascii_lowercase().contains(s))
    });
    let mut symbols = BTreeMap::new();
    let mut name_bytes = 0;
    if method_limit > 0 {
        for class in &report.classes {
            for m in class.methods.iter().filter(|m| wanted(m, method)) {
                let name = m.cpp_name(&class.name);
                name_bytes += name.len();
                ensure!(
                    name_bytes <= 16 * 1024 * 1024,
                    "Qt signature budget exhausted"
                );
                symbols.insert(name, None);
            }
        }
        if !symbols.is_empty() {
            match session.function_index()? {
                Ok(index) => match_symbols(&index, &mut symbols),
                Err(reply) => return Ok(reply),
            }
            symbols.retain(|_, pc| {
                pc.is_some_and(|addr| addr != 0 && image.is_executable_address(addr))
            });
        }
    }
    fs::create_dir(output)?;
    fs::create_dir(output.join("Headers"))?;
    fs::create_dir(output.join("Implementations"))?;
    let mut project = Project {
        output,
        remaining: 256 * 1024 * 1024,
        limit: method_limit,
        selection: method,
        symbols,
        bodies: BTreeMap::new(),
        links: String::from(
            "# Qt meta-objects\n\nMethod numbers are local to each class. Dispatcher links refer to shared moc code.\n\n",
        ),
    };
    let mut classes = Vec::new();
    for class in &report.classes {
        classes.push(project.declaration(session, class)?);
    }
    let summary = json!({
        "binary_id":session.binary_id, "architecture":meta.architecture(), "classes":classes.len(),
        "bodies":project.bodies.values().filter(|v|v["body_path"].is_string()).count(), "warnings":report.warnings,
    });
    let mut index = summary.clone();
    index["declarations"] = Value::Array(classes);
    let links = std::mem::take(&mut project.links);
    project.write("README.md", links.as_bytes())?;
    project.write("index.json", &serde_json::to_vec_pretty(&index)?)?;
    Ok(summary)
}
