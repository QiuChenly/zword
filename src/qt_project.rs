//! Filesystem rendering for the Qt metadata reader.
use super::{InvokeEvidence, MetaObject, Method, recover};
use crate::classes::demangle::{Work, itanium_symbol_within};
use crate::function_index::{Function, FunctionIndex, NameKind};
use crate::onecall::{DecompileOptions, Session, Subject, decompile};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

#[path = "qt_project/forward.rs"]
mod forward;
#[path = "qt_project/x86.rs"]
mod x86;

struct Dispatch {
    invoke: InvokeEvidence,
    target: Option<u64>,
    forwarding: Option<forward::Proof>,
}

struct Project<'a> {
    output: &'a Path,
    remaining: usize,
    links: String,
    symbols: BTreeMap<String, Option<u64>>,
    forwarded: forward::Methods,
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

fn stack_failure_stub(image: &crate::image::Image, target: u64) -> bool {
    let Some(slot) = crate::analysis::import_stub_slot(image, target) else {
        return false;
    };
    system_binding(image, slot, "___stack_chk_fail")
}

fn system_binding(image: &crate::image::Image, slot: u64, symbol: &str) -> bool {
    let Some(table) = image.macho_fixups() else {
        return false;
    };
    let Some(fixup) = table.at(slot) else {
        return false;
    };
    let crate::macho_fixups::FixupTarget::Bind { import, addend: 0 } = fixup.target else {
        return false;
    };
    // A nearby non-returning function alone cannot identify a guard exit.
    table.is_exhaustive()
        && fixup.width == 8
        && table.import(import).is_some_and(|binding| {
            !binding.weak
                && binding.addend == 0
                && table.is_regular_library_load(binding.library_ordinal)
                && binding.name.as_deref() == Some(symbol)
                && binding.library.as_deref() == Some("/usr/lib/libSystem.B.dylib")
        })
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

fn arm_cond_target(word: u32, pc: u64) -> Option<u64> {
    pc.checked_add_signed(signed_branch_offset(word >> 5, 19) * 4)
}

// Restrict the prefix to selector-preserving frame and stack-guard setup.
fn arm_prologue(word: u32) -> bool {
    let preserves_args = !matches!(word & 31, 0..=3);
    match word & 0xffc0_0000 {
        0xa900_0000 | 0xf900_0000 => true,     // STP / STR, no writeback
        0xa980_0000 => (word >> 5) & 31 == 31, // STP [sp, ...]!
        0x9100_0000 | 0xd100_0000 | 0xf940_0000 => preserves_args, // ADD / SUB / LDR
        _ => word & 0x9f00_0000 == 0x9000_0000 && preserves_args, // ADRP
    }
}

// A range comparison may select a subtree. Only equality on the actual
// 32-bit selector proves an individual Call arm or local method entry.
fn arm_select(
    words: &BTreeMap<u64, u32>,
    mut pc: u64,
    register: u32,
    value: u32,
    boundaries: &mut BTreeSet<u64>,
    equality_exits: &mut BTreeSet<u64>,
) -> Option<u64> {
    let entry = pc;
    for _ in 0..64 {
        let word = *words.get(&pc)?;
        let (rhs, cond, branch) = if word & 0xfe00_001f == 0x3400_0000 | register {
            (0, (word >> 24) & 1, word) // CBZ / CBNZ Wn
        } else if word & 0xffc0_03ff == 0x7100_001f | (register << 5) {
            // CMP Wn, #imm (SUBS WZR), immediately followed by B.cond.
            pc = pc.checked_add(4)?;
            let branch = *words.get(&pc)?;
            if branch & 0xff00_0010 != 0x5400_0000 {
                return None;
            }
            ((word >> 10) & 0xfff, branch & 15, branch)
        } else {
            return None;
        };
        // Both operands here are nonnegative and fit in a signed word.
        let take = match cond {
            0 => value == rhs,
            1 => value != rhs,
            2 | 10 => value >= rhs,
            3 | 11 => value < rhs,
            8 | 12 => value > rhs,
            9 | 13 => value <= rhs,
            _ => return None,
        };
        let target = arm_cond_target(branch, pc)?;
        let fallthrough = pc.checked_add(4)?;
        // Separate subtrees may share an earlier default block. Allow only
        // an untaken inequality edge to a known exit. The selected path
        // must still advance, even for the last ID in a split switch.
        let shared_default =
            cond == 1 && !take && target > entry && target < pc && equality_exits.contains(&target);
        if (target <= fallthrough && !shared_default)
            || !words.contains_key(&target)
            || !words.contains_key(&fallthrough)
        {
            return None;
        }
        let (next, other) = if take {
            (target, fallthrough)
        } else {
            (fallthrough, target)
        };
        // For local tests the equality arm of a different ID is checked
        // separately. Keep the other exits distinct from all ID leaves.
        if register == 1 || cond > 1 || value == rhs {
            boundaries.insert(other);
        }
        if cond <= 1 && value == rhs {
            equality_exits.insert(other);
            return Some(next);
        }
        pc = next;
    }
    None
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

fn arm_cases(
    words: &BTreeMap<u64, u32>,
    dispatcher: u64,
    methods: usize,
) -> Option<(Vec<u64>, BTreeSet<u64>)> {
    if !(1..=4096).contains(&methods) {
        return None;
    }
    let mut pc = dispatcher;
    while arm_prologue(*words.get(&pc)?) {
        pc = pc.checked_add(4)?;
    }
    let mut boundaries = BTreeSet::new();
    let invoke = arm_select(words, pc, 1, 0, &mut boundaries, &mut BTreeSet::new())?;
    if boundaries.contains(&invoke) {
        return None;
    }
    let mut local_arms = BTreeSet::new();
    let mut exits = BTreeSet::new();
    let mut starts = Vec::with_capacity(methods);
    for local in 0..methods as u32 {
        let start = arm_select(words, invoke, 2, local, &mut local_arms, &mut exits)?;
        if !boundaries.insert(start) {
            return None;
        }
        starts.push(start);
    }
    if starts.iter().any(|start| local_arms.contains(start)) {
        return None;
    }
    boundaries.extend(local_arms);
    Some((starts, boundaries))
}

fn arm_direct_edge(
    words: &BTreeMap<u64, u32>,
    start: u64,
    boundaries: &BTreeSet<u64>,
    indexed: impl Fn(u64) -> bool,
    stack_failure: impl Fn(u64) -> bool,
) -> Option<(u64, u64, &'static str)> {
    let mut pc = start;
    let mut compared = false;
    for _ in 0..128 {
        if pc != start && boundaries.contains(&pc) {
            return None;
        }
        let word = *words.get(&pc)?;
        if let Some((target, call)) = arm_branch(word, pc) {
            if !call && target > pc && words.contains_key(&target) {
                pc = target;
                compared = false;
                continue;
            }
            let relation = if call { "direct_call" } else { "tail_jump" };
            return (indexed(target) && !stack_failure(target)).then_some((pc, target, relation));
        }
        if compared && word & 0xff00_001f == 0x5400_0001 {
            // B.NE may leave the normal path only for a bound failure stub.
            let fail = arm_cond_target(word, pc)?;
            let (target, call) = arm_branch(*words.get(&fail)?, fail)?;
            if !call || boundaries.contains(&fail) || !stack_failure(target) {
                return None;
            }
        } else {
            let ins = crate::aarch64::decode(&word.to_le_bytes()).ok()?;
            if crate::aarch64::flow(&ins)? != iced_x86::FlowControl::Next {
                return None;
            }
        }
        compared = word & 0xffe0_fc1f == 0xeb00_001f; // CMP Xn, Xm
        pc = pc.checked_add(4)?;
    }
    None
}

fn arm_invocations(
    image: &crate::image::Image,
    index: &FunctionIndex,
    class: &MetaObject,
    dispatcher: u64,
) -> Option<Vec<Dispatch>> {
    let function = index.at_entry(dispatcher)?;
    let words = arm_instructions(image, function)?;
    let (starts, boundaries) = arm_cases(&words, dispatcher, class.methods.len())?;
    Some(
        starts
            .into_iter()
            .map(|case_pc| {
                let edge = arm_direct_edge(
                    &words,
                    case_pc,
                    &boundaries,
                    |target| {
                        !function.contains(target) && indexed_target(index, dispatcher, target)
                    },
                    |target| stack_failure_stub(image, target),
                );
                let (site, target, relation) = match edge {
                    Some((site, target, relation)) => (Some(site), Some(target), relation),
                    None => (None, None, "branch_only"),
                };
                let mut evidence = vec![
                    "invoke_meta_method",
                    "case_branch",
                    "function_starts",
                    "selector_comparison",
                ];
                if target.is_some() {
                    evidence.push("direct_call_target");
                }
                let forwarding = site.and_then(|site| {
                    forward::arm(
                        &words,
                        case_pc,
                        site,
                        |slot| system_binding(image, slot, "___stack_chk_guard"),
                        |target| stack_failure_stub(image, target),
                    )
                });
                Dispatch {
                    invoke: invoke_evidence(case_pc, site, target, relation, evidence),
                    target,
                    forwarding,
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod arm_tests {
    use super::*;

    fn words(code: &[u32]) -> BTreeMap<u64, u32> {
        code.iter()
            .enumerate()
            .map(|(i, &word)| (i as u64 * 4, word))
            .collect()
    }

    #[test]
    fn arm_requires_individual_method_leaves_and_unmodified_selectors() {
        let code = words(&[
            0xd101_03ff, // sub sp, sp, #64
            0x3500_0161, // cbnz w1, default
            0x7100_045f, // cmp w2, #1
            0x5400_00ac, // b.gt 32
            0x3400_00e2, // cbz w2, 44
            0x7100_045f, // cmp w2, #1
            0x5400_00c1, // b.ne default
            0x1400_0010, // ID 1
            0x7100_085f, // cmp w2, #2
            0x5400_0061, // b.ne default
            0x9400_0010, // ID 2
            0x9400_0010, // ID 0
            0xd65f_03c0, // default
        ]);
        assert_eq!(arm_cases(&code, 0, 3).unwrap().0, [44, 28, 40]);
        assert!(arm_cases(&code, 0, 4).is_none());
        for (pc, word) in [
            (0, 0xf940_0002),  // ldr x2, [x0] clobbers the ID
            (4, 0x3500_0162),  // no Call check
            (8, 0x7100_0442),  // subs w2, w2, #1, not cmp
            (8, 0xf100_045f),  // cmp x2, #1 uses unspecified upper bits
            (12, 0x5400_00a4), // unsupported condition
            (16, 0x3400_0062), // IDs 0 and 1 share their entry
            (16, 0x3400_0102), // ID 0 reaches the Call default
            (16, 0x3400_0082), // ID 0 points at a selector subtree
            (36, 0x5400_0041), // local default aliases ID 0
            (24, 0xd503_201f), // compare without an adjacent branch
        ] {
            let mut changed = code.clone();
            changed.insert(pc, word);
            assert!(
                arm_cases(&changed, 0, 3).is_none(),
                "word {word:#x} at {pc}"
            );
        }
    }

    #[test]
    fn arm_split_switch_can_reuse_an_earlier_default_without_following_it() {
        let mut code = words(&[
            0x3500_0081, // cbnz w1, 16
            0x7100_005f, // cmp w2, #0
            0x5400_008c, // b.gt 24
            0x3400_0042, // cbz w2, 20
            0xd65f_03c0, // shared default at 16
            0x9400_0010, // ID 0
            0x7100_045f, // cmp w2, #1
            0x54ff_ffa1, // b.ne 16
            0x9400_0010, // ID 1
        ]);
        assert_eq!(arm_cases(&code, 0, 2).unwrap().0, [20, 32]);
        assert!(arm_cases(&code, 0, 3).is_none());
        code.insert(28, 0x54ff_ffe1); // back to the comparison, not a known exit
        assert!(arm_cases(&code, 0, 2).is_none());
    }

    #[test]
    fn arm_stops_at_unproven_branches_and_the_first_transfer() {
        let edge = |code: &[u32], boundaries: &[u64]| {
            arm_direct_edge(
                &words(code),
                0,
                &boundaries.iter().copied().collect(),
                |target| target >= 64,
                |target| target == 80,
            )
        };
        let guarded = [
            0x1400_0002, // b 8
            0xd65f_03c0, // ret
            0xeb08_013f, // cmp x9, x8
            0x5400_0041, // b.ne 20
            0x1400_000c, // b 64
            0x9400_000f, // bl 80, verified failure stub
        ];
        assert_eq!(edge(&guarded, &[]), Some((16, 64, "tail_jump")));
        assert_eq!(edge(&guarded, &[8]), None);
        let mut unknown = guarded;
        unknown[5] = 0x9400_0010;
        assert_eq!(edge(&unknown, &[]), None);
        assert_eq!(
            edge(&[0x9400_0010, 0x9400_0010], &[]),
            Some((0, 64, "direct_call"))
        );
        for first in [0x9400_0001, 0xd63f_0100, 0x3600_0042, 0xd65f_03c0] {
            assert_eq!(edge(&[first, 0x9400_0010], &[]), None);
        }
    }
}

fn recover_invocations(
    image: &crate::image::Image,
    index: &FunctionIndex,
    class: &MetaObject,
) -> Option<Vec<Dispatch>> {
    let dispatcher = class.dispatcher?;
    match image.info.architecture.as_str() {
        "x86_64" => x86::invocations(image, index, dispatcher, class.methods.len()),
        "aarch64" => arm_invocations(image, index, class, dispatcher),
        _ => None,
    }
}

fn write_invoke_note(text: &mut String, method: &Method) -> std::fmt::Result {
    if let Some(invoke) = &method.invoke {
        write!(text, " · invoke branch {}", invoke.case_pc)?;
        if let (Some(site), Some(target)) = (&invoke.call_pc, &invoke.call_target) {
            write!(text, " · {} {site} -> {target}", invoke.relation)?;
        }
    }
    Ok(())
}

fn body_note(
    class: &MetaObject,
    method: &Method,
    basis: &str,
    pc: u64,
    state: &str,
) -> Result<String> {
    let mut text = format!("// Inferred pseudocode ({state}) at {pc:#x}\n");
    if basis == "moc_forwarder" {
        write!(
            text,
            "// Inferred moc target for {} {} · local ID {}",
            method.result,
            method.cpp_name(&class.name),
            method.local_index
        )?;
        write_invoke_note(&mut text, method)?;
        text.push_str("\n// The argument transfers identify a callable target. The original C++ symbol is unavailable.\n");
    } else if basis == "symbol" {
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
            "// InvokeMetaMethod local IDs [0, {}). Edges show observed transfers, including shared helpers and import stubs.",
            class.methods.len()
        )?;
        for m in &class.methods {
            write!(
                text,
                "// [{}] {} {} {}{}",
                m.local_index,
                m.kind,
                m.result,
                m.signature(),
                m.qualifier()
            )?;
            write_invoke_note(&mut text, m)?;
            text.push('\n');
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
        let (pc, basis) = if let Some(pc) = direct {
            (pc, "symbol")
        } else if let Some((pc, proof)) = self.forwarded.get(&(class.address, m.local_index)) {
            entry["forwarding"] = serde_json::to_value(proof)?;
            write!(header, " · inferred moc target {pc:#x}")?;
            (*pc, "moc_forwarder")
        } else if let Some(dispatcher) = class.dispatcher {
            (dispatcher, "dispatcher")
        } else {
            return Ok(());
        };
        entry["target_basis"] = json!(basis);
        let kind = if basis == "dispatcher" {
            "dispatcher"
        } else {
            "method"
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
                let mut annotated = body_note(class, m, basis, pc, state)?;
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
            write_invoke_note(&mut header, m)?;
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
    let selected = |c: &MetaObject| {
        filter
            .as_ref()
            .is_none_or(|s| c.name.to_ascii_lowercase().contains(s))
    };
    let mut forwarded = forward::Methods::new();
    let mut symbols = BTreeMap::new();
    let mut name_bytes = 0;
    if method_limit > 0 && report.classes.iter().any(selected) {
        for class in report.classes.iter().filter(|c| selected(c)) {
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
        let mut claims = forward::Claims::default();
        // A filtered export must not turn a shared target into a unique one.
        // Bound the extra scan and keep the original dispatcher on exhaustion.
        let mut complete = report.warnings.is_empty() && report.classes.len() <= 512;
        for class in &mut report.classes {
            if !complete && !selected(class) {
                continue;
            }
            if class.methods.is_empty() {
                continue;
            }
            let Some(cases) = recover_invocations(image, &index, class) else {
                complete = false;
                continue;
            };
            for (i, case) in cases.into_iter().enumerate() {
                let method = &class.methods[i];
                if let Some(target) = case.target {
                    let proof = forward::candidate(class, method, case.forwarding);
                    claims.observe(target, class.address, method.local_index, proof);
                }
                class.methods[i].invoke = Some(case.invoke);
            }
        }
        if complete {
            forwarded = claims.resolve(&index, &report.classes);
        }
    }
    report.classes.retain(selected);
    fs::create_dir(output)?;
    fs::create_dir(output.join("Headers"))?;
    fs::create_dir(output.join("Implementations"))?;
    let mut project = Project {
        output,
        remaining: 256 * 1024 * 1024,
        limit: method_limit,
        selection: method,
        symbols,
        forwarded,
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
