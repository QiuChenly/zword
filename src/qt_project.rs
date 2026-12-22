//! Filesystem rendering for the Qt metadata reader.
use super::{InvokeEvidence, MetaObject, Method, recover};
use crate::classes::demangle::{Work, itanium_symbol_within};
use crate::function_index::{Function, FunctionIndex, NameKind};
use crate::onecall::{DecompileOptions, Session, Subject, decompile};
use anyhow::{Result, ensure};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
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

fn hex(address: u64) -> String {
    format!("{address:#x}")
}

fn indexed_target(index: &FunctionIndex, dispatcher: u64, target: u64) -> bool {
    target != dispatcher && index.at_entry(target).is_some()
}

fn invoke_evidence(
    case_pc: u64,
    call_pc: Option<u64>,
    call_target: Option<u64>,
    relation: &'static str,
    mut evidence: Vec<&'static str>,
) -> InvokeEvidence {
    evidence.sort_unstable();
    evidence.dedup();
    InvokeEvidence {
        case_pc: hex(case_pc),
        call_pc: call_pc.map(hex),
        call_target: call_target.map(hex),
        relation,
        evidence,
    }
}

fn immediate(ins: &Instruction) -> Option<u64> {
    match ins.op1_kind() {
        OpKind::Immediate8
        | OpKind::Immediate16
        | OpKind::Immediate32
        | OpKind::Immediate64
        | OpKind::Immediate8to16
        | OpKind::Immediate8to32
        | OpKind::Immediate8to64
        | OpKind::Immediate32to64 => Some(ins.immediate(1)),
        _ => None,
    }
}

fn x86_instructions(
    image: &crate::image::Image,
    function: Function,
) -> Option<Vec<(u64, Instruction)>> {
    let length = usize::try_from(function.end.checked_sub(function.address)?).ok()?;
    if length == 0 || length > 65_536 {
        return None;
    }
    let bytes = image.read_code(function.address, length).ok()?;
    let mut decoder = Decoder::with_ip(64, &bytes, function.address, DecoderOptions::NONE);
    let mut rows = Vec::new();
    while decoder.can_decode() {
        let instruction = decoder.decode();
        if instruction.is_invalid() || instruction.len() == 0 {
            return None;
        }
        rows.push((instruction.ip(), instruction));
    }
    Some(rows)
}

fn x86_direct_edge(
    rows: &[(u64, Instruction)],
    case_pc: u64,
    index: &FunctionIndex,
    dispatcher: u64,
) -> (Option<u64>, Option<u64>, &'static str) {
    for &(_, instruction) in rows.iter().filter(|(pc, _)| *pc >= case_pc) {
        let flow = instruction.flow_control();
        let direct = matches!(flow, FlowControl::Call | FlowControl::UnconditionalBranch);
        if direct && indexed_target(index, dispatcher, instruction.near_branch_target()) {
            let relation = if flow == FlowControl::Call {
                "direct_call"
            } else {
                "tail_jump"
            };
            return (
                Some(instruction.ip()),
                Some(instruction.near_branch_target()),
                relation,
            );
        }
        if matches!(flow, FlowControl::Return | FlowControl::IndirectBranch)
            || flow == FlowControl::UnconditionalBranch
        {
            break;
        }
    }
    (None, None, "branch_only")
}

fn x86_invocations(
    image: &crate::image::Image,
    index: &FunctionIndex,
    class: &MetaObject,
    dispatcher: u64,
) -> Option<Vec<Option<InvokeEvidence>>> {
    let function = index.at_entry(dispatcher)?;
    let rows = x86_instructions(image, function)?;
    let methods = class.methods.len();
    if methods == 0 {
        return Some(Vec::new());
    }
    let mut table = None;
    for i in 0..rows.len().saturating_sub(3) {
        let (_, cmp) = rows[i];
        if cmp.mnemonic() != Mnemonic::Cmp
            || cmp.op0_register() != Register::EDX
            || immediate(&cmp).and_then(|n| usize::try_from(n).ok()) != Some(methods - 1)
        {
            continue;
        }
        for j in i + 2..(i + 5).min(rows.len()) {
            let (_, lea) = rows[j];
            if lea.mnemonic() != Mnemonic::Lea
                || lea.memory_base() != Register::RIP
                || lea.op0_kind() != OpKind::Register
            {
                continue;
            }
            let base = lea.op0_register();
            let table_address = lea.ip_rel_memory_address();
            if rows[j + 1..].iter().take(3).any(|(_, ins)| {
                ins.mnemonic() == Mnemonic::Movsxd
                    && ins.memory_base() == base
                    && ins.memory_index() != Register::None
                    && ins.memory_index_scale() == 4
            }) {
                table = Some(table_address);
                break;
            }
        }
        if table.is_some() {
            break;
        }
    }
    let table = table?;
    let table_bytes = image.read_code(table, methods.checked_mul(4)?).ok()?;
    let mut cases = vec![None; methods];
    for (local, slot) in cases.iter_mut().enumerate() {
        let raw = u32::from_le_bytes(table_bytes[local * 4..local * 4 + 4].try_into().ok()?);
        let offset = i64::from(raw as i32);
        let case_pc = if offset >= 0 {
            table.checked_add(offset as u64)?
        } else {
            table.checked_sub(offset.unsigned_abs())?
        };
        if case_pc >= function.address && case_pc < function.end {
            *slot = Some(case_pc);
        }
    }
    if cases.iter().any(Option::is_none) {
        return None;
    }
    Some(
        cases
            .into_iter()
            .map(|case_pc| {
                let case_pc = case_pc?;
                let (call_pc, call_target, relation) =
                    x86_direct_edge(&rows, case_pc, index, dispatcher);
                let mut evidence = vec!["invoke_meta_method", "case_branch", "function_starts"];
                if call_target.is_some() {
                    evidence.push("direct_call_target");
                }
                Some(invoke_evidence(
                    case_pc,
                    call_pc,
                    call_target,
                    relation,
                    evidence,
                ))
            })
            .collect(),
    )
}

fn signed_branch_offset(word: u32, bits: u32) -> i64 {
    let value = i64::from(word) & ((1_i64 << bits) - 1);
    let sign = 1_i64 << (bits - 1);
    (value ^ sign) - sign
}

fn arm_branch(word: u32, pc: u64) -> Option<(u64, bool)> {
    let opcode = word & 0xfc00_0000;
    if opcode == 0x1400_0000 || opcode == 0x9400_0000 {
        let offset = signed_branch_offset(word, 26).checked_mul(4)?;
        let target = if offset >= 0 {
            pc.checked_add(offset as u64)?
        } else {
            pc.checked_sub(offset.unsigned_abs())?
        };
        return Some((target, opcode == 0x9400_0000));
    }
    None
}

fn arm_cbz(word: u32, pc: u64) -> Option<(u8, bool, u64)> {
    if word & 0x7e00_0000 != 0x3400_0000 {
        return None;
    }
    let register = (word & 31) as u8;
    let nonzero = word & 0x0100_0000 != 0;
    let offset = signed_branch_offset(word >> 5, 19).checked_mul(4)?;
    let target = if offset >= 0 {
        pc.checked_add(offset as u64)?
    } else {
        pc.checked_sub(offset.unsigned_abs())?
    };
    Some((register, nonzero, target))
}

fn arm_cmp(word: u32) -> Option<(u8, u32)> {
    if word & 0x7f00_0000 != 0x7100_0000 || word & 0x0040_0000 != 0 {
        return None;
    }
    Some((((word >> 5) & 31) as u8, (word >> 10) & 0xfff))
}

fn arm_cond(word: u32, pc: u64) -> Option<(u8, u64)> {
    if word & 0xff00_0010 != 0x5400_0000 {
        return None;
    }
    let offset = signed_branch_offset(word >> 5, 19).checked_mul(4)?;
    let target = if offset >= 0 {
        pc.checked_add(offset as u64)?
    } else {
        pc.checked_sub(offset.unsigned_abs())?
    };
    Some(((word & 15) as u8, target))
}

fn arm_condition(condition: u8, lhs: u32, rhs: u32) -> bool {
    match condition {
        0 => lhs == rhs,
        1 => lhs != rhs,
        2 => lhs >= rhs,
        3 => lhs < rhs,
        8 => lhs > rhs,
        9 => lhs <= rhs,
        10 => (lhs as i32) >= (rhs as i32),
        11 => (lhs as i32) < (rhs as i32),
        12 => (lhs as i32) > (rhs as i32),
        13 => (lhs as i32) <= (rhs as i32),
        _ => false,
    }
}

fn arm_instructions(image: &crate::image::Image, function: Function) -> Option<BTreeMap<u64, u32>> {
    let length = usize::try_from(function.end.checked_sub(function.address)?).ok()?;
    if length == 0 || length > 65_536 || length % 4 != 0 {
        return None;
    }
    let bytes = image.read_code(function.address, length).ok()?;
    let mut words = BTreeMap::new();
    for (i, chunk) in bytes.chunks_exact(4).enumerate() {
        words.insert(
            function.address + (i * 4) as u64,
            u32::from_le_bytes(chunk.try_into().ok()?),
        );
    }
    Some(words)
}

fn arm_invocations(
    image: &crate::image::Image,
    index: &FunctionIndex,
    class: &MetaObject,
    dispatcher: u64,
) -> Option<Vec<Option<InvokeEvidence>>> {
    let function = index.at_entry(dispatcher)?;
    let words = arm_instructions(image, function)?;
    let methods = class.methods.len();
    if methods == 0 || methods > 4096 {
        return Some(Vec::new());
    }
    let mut paths = Vec::with_capacity(methods);
    let mut edges = Vec::with_capacity(methods);
    for local in 0..methods as u32 {
        let mut pc = dispatcher;
        let mut previous_cmp = None;
        let mut visited = Vec::new();
        let mut edge = None;
        let mut seen = BTreeSet::new();
        for _ in 0..512 {
            if !seen.insert(pc) {
                break;
            }
            let Some(&word) = words.get(&pc) else { break };
            visited.push(pc);
            if let Some((register, value)) = arm_cmp(word) {
                previous_cmp = Some((register, value));
                pc += 4;
                continue;
            }
            if let Some((register, nonzero, target)) = arm_cbz(word, pc) {
                let value = match register {
                    1 => Some(0),
                    2 => Some(local),
                    _ => None,
                };
                let Some(value) = value else { break };
                let take = (value != 0) == nonzero;
                if register == 2 {
                    let next = if take { target } else { pc + 4 };
                    if !visited.iter().any(|&address| address == next) {
                        // The first block unique to this local ID is chosen
                        // after all paths are compared below.
                    }
                }
                pc = if take { target } else { pc + 4 };
                previous_cmp = None;
                continue;
            }
            if let Some((condition, target)) = arm_cond(word, pc) {
                let Some((register, rhs)) = previous_cmp else {
                    break;
                };
                let lhs = match register {
                    1 => 0,
                    2 => local,
                    _ => break,
                };
                let take = arm_condition(condition, lhs, rhs);
                pc = if take { target } else { pc + 4 };
                if register == 2 {
                    // See the path comparison below for the stable local
                    // block. The branch itself is still retained in `visited`.
                }
                previous_cmp = None;
                continue;
            }
            if let Some((target, is_call)) = arm_branch(word, pc) {
                if indexed_target(index, dispatcher, target) {
                    edge = Some((
                        pc,
                        target,
                        if is_call { "direct_call" } else { "tail_jump" },
                    ));
                    if !is_call {
                        break;
                    }
                }
                if is_call {
                    pc += 4;
                } else {
                    pc = target;
                }
                continue;
            }
            if word == 0xd65f_03c0 {
                break;
            }
            pc += 4;
        }
        paths.push(visited);
        edges.push(edge);
    }
    let common = paths.iter().skip(1).fold(
        paths
            .first()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        |set, path| {
            set.intersection(&path.iter().copied().collect())
                .copied()
                .collect()
        },
    );
    Some(
        paths
            .into_iter()
            .zip(edges)
            .map(|(path, edge)| {
                let case_pc = path.into_iter().find(|pc| !common.contains(pc))?;
                let (call_pc, call_target, relation) = match edge {
                    Some((pc, target, relation)) => (Some(pc), Some(target), relation),
                    None => (None, None, "branch_only"),
                };
                let mut evidence = vec!["invoke_meta_method", "case_branch", "function_starts"];
                if call_target.is_some() {
                    evidence.push("direct_call_target");
                }
                Some(invoke_evidence(
                    case_pc,
                    call_pc,
                    call_target,
                    relation,
                    evidence,
                ))
            })
            .collect(),
    )
}

fn recover_invocations(
    image: &crate::image::Image,
    index: &FunctionIndex,
    class: &MetaObject,
) -> Option<Vec<Option<InvokeEvidence>>> {
    let dispatcher = class.dispatcher?;
    match image.info.architecture.as_str() {
        "x86_64" => x86_invocations(image, index, class, dispatcher),
        "aarch64" => arm_invocations(image, index, class, dispatcher),
        _ => None,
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
            "// InvokeMetaMethod local IDs [0, {}). Per-method branch evidence is recorded in index.json when verified.",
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
            if let Some(invoke) = &m.invoke {
                write!(
                    header,
                    " // invoke {} at {}",
                    invoke.relation, invoke.case_pc
                )?;
            }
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
    if method_limit > 0 && !report.classes.is_empty() {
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
        let index = match session.function_index()? {
            Ok(index) => index,
            Err(reply) => return Ok(reply),
        };
        match_symbols(&index, &mut symbols);
        symbols
            .retain(|_, pc| pc.is_some_and(|addr| addr != 0 && image.is_executable_address(addr)));
        for class in &mut report.classes {
            if let Some(invoke) = recover_invocations(image, &index, class) {
                for (method, evidence) in class.methods.iter_mut().zip(invoke) {
                    method.invoke = evidence;
                }
            }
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
