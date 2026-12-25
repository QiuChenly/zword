//! Stack-slot spill aliases for the Swift source renderer.
//!
//! The emitter spills a value into a stack slot (`*(uint64_t*)(rsp - 0x68) =
//! v25` on x86_64, `*(uint128_t*)(sp - 0xb0) = v12` on AArch64) and later
//! reloads it (`objc_msgSend(*(uint64_t*)(rsp - 0x68), "labelColor")`).
//! Swift source has no such unnamed slot: the reload is a use of the spilled
//! value. The slot key is the whitespace-free address including the stack
//! base and the width in bytes (`rsp-0x68`/8, `sp-0xb0`/16); neighbouring
//! words do not overlap. A stored value may be spelled by a plain local
//! (`vN`), a bare entry register (`x0`, `rdi`, `r13`, `x20`; every register
//! name denotes its entry value and never changes) or a width-matching cast
//! of one (`(uint64_t)v10`), when the local is never assigned again as a
//! plain statement and the store is unconditional (not the brace-less body
//! of a control line). Chained stores (`a = b = v`) register every slot
//! target on the line.
//!
//! A read resolves to the latest preceding store of the same slot and width
//! whose enclosing brace blocks are a prefix of the read's (the store
//! dominates the read's region), provided no jump label or `goto` precedes
//! that store, no `goto`, `break`, `continue` or label line sits between,
//! no `return` line at the read's own or an enclosing brace scope sits
//! between (a `return` inside a nested block that closes before the read,
//! or inside a one-line conditional, can only exit on its branch and does
//! not defeat the store), and no intervening line writes a slot overlapping
//! it (a chained target, a one-line conditional store or another width).
//! For a loop that encloses the read (or is opened by a read in its
//! condition) but lies outside the store, a later write inside the loop
//! defeats the alias because the loop can run again and observe it.
//! Anything else (a computed value, a slot read before any store, a
//! conditional store, a reassigned local, a width mismatch) stays as
//! printed. Rewrites preserve the covered tokens' origins so provenance
//! stays complete.
//!
//! An entry-block stack store of a bare callee-saved register
//! (`x19`..`x30`, `rbx`, `rbp`, `r12`..`r15`; and, inside a function header,
//! AArch64's SIMD callee-saved `v8`..`v15`, which the emitter prints as `vN`)
//! at the start of the function body is a prologue register save, not a
//! Swift statement: the header's `saves of ... not shown` accounts for it.
//! The same applies to a named frame slot LHS (`local_<hex>`, `var_<hex>`,
//! `local_res<hex>`, with an optional `_<bits>` suffix). Such stores are
//! dropped with their origins merged onto the next kept line. A read of a
//! dropped self-register save (`r13` / `x20`) resolves to that register;
//! other dropped saves (and the ambiguous SIMD names, which collide with
//! `vN` locals) leave reads as printed.

use super::origin::{Basis, OriginId};
use super::tokens::{Token, TokenKind};
use super::SourceLine;

/// Rewrite dominating stack-slot reloads to the stored local and drop
/// prologue register saves. Returns the number of lines changed or dropped.
pub fn rewrite_spill_reads(lines: &mut Vec<SourceLine>) -> usize {
    let suppressed = plan_prologue_saves(lines);
    let dropped = suppressed.iter().filter(|&&drop| drop).count();
    let changed = rewrite_spill_aliases(lines, &suppressed);
    if dropped > 0 {
        remove_suppressed_lines(lines, &suppressed);
    }
    dropped + changed
}

fn rewrite_spill_aliases(lines: &mut Vec<SourceLine>, suppressed: &[bool]) -> usize {
    let mut meta: Vec<LineMeta> = Vec::with_capacity(lines.len());
    let mut stores: Vec<SlotStore> = Vec::new();
    let mut writes: Vec<SlotWrite> = Vec::new();
    let mut depth = 0i32;
    let mut block_stack: Vec<usize> = Vec::new();
    let mut loop_flags: Vec<bool> = vec![false];
    let mut next_block = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let text = line.text.as_str();
        let trimmed = text.trim();
        let before = depth;
        let (opens, closes) = brace_delta(text);
        let mut block_path = block_stack.clone();
        if trimmed.starts_with('}')
            && trimmed
                .trim_start_matches('}')
                .trim_start()
                .starts_with("else")
        {
            // A `} else if (...)` condition is evaluated in the enclosing
            // block after the closed branch, not in that branch.
            let pop = (closes.max(0) as usize).min(block_path.len());
            block_path.truncate(block_path.len() - pop);
        }
        let enclosing_loops: Vec<usize> = block_path
            .iter()
            .copied()
            .filter(|&id| loop_flags.get(id).copied().unwrap_or(false))
            .collect();
        let boundary = is_control_boundary(trimmed);
        let hard_boundary = is_hard_boundary(trimmed);
        let return_boundary = is_return_line(trimmed);
        let jump = is_jump_line(trimmed);
        let dropped = suppressed.get(index).copied().unwrap_or(false);
        let mut rhs_start = None;
        if let Some(parts) = parse_store_line(text) {
            rhs_start = Some(parts.rhs_start);
            for target in &parts.targets {
                let mut value = parts.value.clone();
                if dropped
                    && !value
                        .as_ref()
                        .is_some_and(|value| is_self_register_name(&value.name))
                {
                    value = None;
                }
                stores.push(SlotStore {
                    key: target.key.clone(),
                    base: target.base.clone(),
                    start: target.start,
                    width: target.width,
                    value,
                    line: index,
                    conditional: preceded_by_bare_control(lines, index),
                    reassigned: false,
                });
            }
        }
        let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        for write in compact_slot_writes(&compact) {
            writes.push(SlotWrite {
                line: index,
                base: write.base,
                start: write.start,
                width: write.width,
            });
        }
        let opens_loop = line_opens_loop(trimmed);
        // Track which brace blocks enclose each line. A one-line block
        // (`if (c) { ... }`) leaves the enclosing stack unchanged; a line
        // such as `} else {` closes one block and opens a new one.
        let self_contained = opens > 0 && closes > 0 && !trimmed.starts_with('}');
        let after = (before + opens - closes).max(0);
        let target = after as usize;
        let mut opened_loops: Vec<usize> = Vec::new();
        if !self_contained {
            let pop = (closes.max(0) as usize).min(block_stack.len());
            block_stack.truncate(block_stack.len() - pop);
        }
        while block_stack.len() < target {
            next_block += 1;
            loop_flags.push(opens_loop);
            block_stack.push(next_block);
            if opens_loop {
                opened_loops.push(next_block);
            }
        }
        if block_stack.len() > target {
            block_stack.truncate(target);
        }
        if self_contained && opens > 0 && opens_loop && opened_loops.is_empty() {
            // A one-line loop body does not enclose later lines, but a read
            // in its condition still sees the loop back-edge.
            next_block += 1;
            loop_flags.push(true);
            opened_loops.push(next_block);
        }
        depth = after;
        meta.push(LineMeta {
            boundary,
            hard_boundary,
            return_boundary,
            jump,
            rhs_start,
            block_path,
            enclosing_loops,
            opened_loops,
        });
    }
    if stores.is_empty() {
        return 0;
    }
    // A local assigned again as a plain statement after its store no longer
    // holds the spilled value.
    for store in &mut stores {
        if let Some(value) = store.value.as_ref() {
            store.reassigned = lines
                .iter()
                .skip(store.line + 1)
                .any(|line| is_plain_assignment_to(line.text.trim(), &value.name));
        }
    }
    let mut keys: Vec<KeySpec> = stores
        .iter()
        .map(|store| KeySpec {
            key: store.key.clone(),
            width: store.width,
            base: store.base.clone(),
            start: store.start,
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let mut changed = 0usize;
    for (index, line) in lines.iter_mut().enumerate() {
        if suppressed.get(index).copied().unwrap_or(false) {
            continue;
        }
        let info = &meta[index];
        // Reads on a store line are only on its right side; reads on a
        // control-flow line are only allowed inside a header condition.
        let (min_start, max_end) = if let Some(rhs_start) = info.rhs_start {
            (rhs_start, line.text.len())
        } else if info.boundary {
            (0, boundary_read_limit(&line.text))
        } else {
            (0, line.text.len())
        };
        if max_end == 0 || min_start >= max_end {
            continue;
        }
        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for spec in &keys {
            let Some(store) = dominating_store(&stores, &writes, spec, index, info, &meta) else {
                continue;
            };
            let Some(value) = store.value.as_ref() else {
                continue;
            };
            collect_reads(
                &line.text,
                &spec.key,
                spec.width,
                &value.text,
                &mut replacements,
            );
        }
        replacements.retain(|(start, end, _)| *start >= min_start && *end <= max_end);
        if replacements.is_empty() {
            continue;
        }
        replacements.sort_by_key(|(start, _, _)| *start);
        replacements.dedup_by_key(|(start, _, _)| *start);
        if let Some(rewritten) = rewrite_line_spans(line, &replacements) {
            *line = rewritten;
            changed += 1;
        }
    }
    changed
}

/// Mark stack stores of a bare callee-saved register at the very start of
/// the function body (entry depth, before the first statement that is not
/// a declaration). Such stores are prologue register saves, already
/// accounted for by the header's `saves of ... not shown`.
fn plan_prologue_saves(lines: &[SourceLine]) -> Vec<bool> {
    // Entry scope: inside the function header when one is printed,
    // otherwise the top level of the table.
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut entry_depth = 0i32;
    let mut has_header = false;
    for (index, line) in lines.iter().enumerate() {
        let text = line.text.as_str();
        let trimmed = text.trim();
        let (opens, closes) = brace_delta(text);
        if depth == 0 && is_function_header_line(trimmed) {
            start = index + 1;
            entry_depth = (opens - closes).max(0);
            has_header = true;
            break;
        }
        depth = (depth + opens - closes).max(0);
    }
    let mut dropped = vec![false; lines.len()];
    let mut scan_depth = entry_depth;
    let mut index = start;
    while index < lines.len() {
        let text = lines[index].text.as_str();
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            index += 1;
            continue;
        }
        let (opens, closes) = brace_delta(text);
        let before = scan_depth;
        scan_depth = (scan_depth + opens - closes).max(0);
        if before == entry_depth && is_prologue_register_save(trimmed, has_header) {
            dropped[index] = true;
            index += 1;
            continue;
        }
        if opens + closes > 0 || !is_declaration_line(trimmed) {
            break;
        }
        index += 1;
    }
    dropped
}

/// Remove the marked prologue-save lines, carrying their origins onto the
/// next kept line (or the last kept line when the function ends) as
/// zero-length tokens, so every instruction the dropped line cited stays
/// cited.
fn remove_suppressed_lines(lines: &mut Vec<SourceLine>, dropped: &[bool]) {
    // Carry the dropped lines' origins onto the next kept line (or the last
    // kept line when the function ends): zero-length tokens, so every
    // instruction the dropped line cited stays cited.
    let mut pending: Vec<Token> = Vec::new();
    let mut kept: Vec<SourceLine> = Vec::with_capacity(lines.len());
    for (index, mut line) in std::mem::take(lines).into_iter().enumerate() {
        if dropped.get(index).copied().unwrap_or(false) {
            for token in &line.tokens {
                if token.origin == 0 || pending.iter().any(|held| held.origin == token.origin) {
                    continue;
                }
                pending.push(Token {
                    start: 0,
                    len: 0,
                    kind: TokenKind::Unknown,
                    origin: token.origin,
                    basis: token.basis,
                    origin_truncated: token.origin_truncated,
                    entity: None,
                    assumption: None,
                });
            }
            continue;
        }
        if !pending.is_empty() {
            let mut merged = std::mem::take(&mut pending);
            merged.append(&mut line.tokens);
            line.tokens = merged;
        }
        kept.push(line);
    }
    if !pending.is_empty()
        && let Some(target) = kept.last_mut()
    {
        let at = target.text.len() as u32;
        for mut token in pending {
            token.start = at;
            target.tokens.push(token);
        }
    }
    *lines = kept;
}

/// Whether `trimmed` is a function definition line (`T Name(params) {`,
/// `func Name() {`) rather than a branch, block or type preamble.
fn is_function_header_line(trimmed: &str) -> bool {
    if !trimmed.ends_with('{') || !trimmed.contains('(') || !trimmed.contains(')') {
        return false;
    }
    let head = trimmed.trim_end_matches('{').trim_end();
    let core = head.trim_start_matches(['}', ' ', '\t']);
    let word = first_word(core);
    !matches!(
        word,
        "if" | "else"
            | "while"
            | "for"
            | "switch"
            | "do"
            | "case"
            | "struct"
            | "union"
            | "enum"
            | "catch"
    )
}

/// `(sp - 0x70).pointee = x20`, `(sp - 0x70).pointee = v9` (an AArch64
/// SIMD save printed as `vN`) or `*(uint64_t*)(rsp - 0x20) = rbx`: an
/// entry stack-slot store of a bare callee-saved register. The `v8`..`v15`
/// vector register names are only read that way on AArch64 `sp` slots
/// inside a printed function header; without a header (or on `rsp` slots)
/// they are ordinary locals.
fn is_prologue_register_save(trimmed: &str, has_header: bool) -> bool {
    let body = trimmed.trim_end_matches(';').trim_end();
    let Some((lhs, rhs)) = body.split_once(" = ") else {
        return false;
    };
    let lhs = lhs.trim();
    let rhs = rhs.trim();
    if is_named_frame_slot(lhs) {
        if is_callee_saved_register(rhs) {
            return true;
        }
        return has_header && is_vector_register(rhs);
    }
    let slot = parse_slot_deref(lhs)
        .map(|deref| deref.slot)
        .or_else(|| parse_pointee_slot(lhs));
    let Some(slot) = slot else {
        return false;
    };
    if is_callee_saved_register(rhs) {
        return true;
    }
    has_header && is_vector_register(rhs) && normalize_slot(&slot).starts_with("sp-")
}

/// A named stack-frame slot the emitter prints: `local_<hex>`,
/// `local_<hex>_<bits>`, `var_<hex>[_<bits>]` (frame-pointer relative) or
/// `local_res<hex>[_<bits>]` (Microsoft home space).
fn is_named_frame_slot(name: &str) -> bool {
    let rest = name
        .strip_prefix("local_res")
        .or_else(|| name.strip_prefix("local_"))
        .or_else(|| name.strip_prefix("var_"));
    let Some(rest) = rest else {
        return false;
    };
    let digits = rest.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
    if digits == 0 {
        return false;
    }
    let tail = &rest[digits..];
    tail.is_empty()
        || tail
            .strip_prefix('_')
            .is_some_and(|bits| !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit()))
}

/// `(sp - 0x70).pointee` → the slot text `sp - 0x70`.
fn parse_pointee_slot(lhs: &str) -> Option<String> {
    let inner = lhs.strip_suffix(".pointee")?.trim();
    let inner = inner.strip_prefix('(')?.strip_suffix(')')?.trim();
    let (base, offset) = inner.rsplit_once("- ")?;
    if !is_stack_base(base.trim()) || !is_hex_offset(offset.trim()) {
        return None;
    }
    Some(inner.to_owned())
}

/// A bare callee-saved register name: storing its entry value into the
/// frame is a prologue save, not a Swift statement.
fn is_callee_saved_register(text: &str) -> bool {
    matches!(
        text,
        "x19" | "x20"
            | "x21"
            | "x22"
            | "x23"
            | "x24"
            | "x25"
            | "x26"
            | "x27"
            | "x28"
            | "x29"
            | "x30"
            | "rbx"
            | "rbp"
            | "r12"
            | "r13"
            | "r14"
            | "r15"
    )
}

/// The AArch64 SIMD registers the ABI preserves (`v8`..`v15`), which the
/// emitter's spelling collides with `vN` locals outside a function body.
fn is_vector_register(text: &str) -> bool {
    matches!(
        text,
        "v8" | "v9" | "v10" | "v11" | "v12" | "v13" | "v14" | "v15"
    )
}

/// Whether `trimmed` is a declaration that can precede the first statement
/// of a function body: an uninitialized Swift `var`, a C declaration, an
/// `extern` declaration or a struct preamble line. An initialized
/// declaration or assignment is a statement.
fn is_declaration_line(trimmed: &str) -> bool {
    if trimmed.starts_with("var ") {
        return !trimmed.contains(" = ");
    }
    if trimmed.starts_with("let ") {
        return false;
    }
    if trimmed.starts_with("extern ") {
        return true;
    }
    if trimmed.starts_with("struct ")
        || trimmed.starts_with("union ")
        || trimmed.starts_with("enum ")
    {
        return true;
    }
    if !trimmed.ends_with(';') || trimmed.contains(" = ") {
        return false;
    }
    let word = first_word(trimmed);
    word.ends_with("_t")
        || matches!(
            word,
            "void" | "int" | "char" | "short" | "long" | "float" | "double" | "bool"
                | "unsigned" | "signed" | "const" | "volatile" | "static" | "struct" | "union"
                | "enum"
        )
}

/// The latest preceding store of `spec` that dominates a read on line
/// `index`, or `None` when no store dominates or the dominating store is
/// unusable. The dominating store's enclosing brace blocks are a prefix of
/// the read's; a jump label or `goto` before it, a hard control-flow line
/// or an overlapping write between, and a later write inside a loop that
/// encloses the read but not the store each defeat the alias.
fn dominating_store<'a>(
    stores: &'a [SlotStore],
    writes: &[SlotWrite],
    spec: &KeySpec,
    index: usize,
    info: &LineMeta,
    meta: &[LineMeta],
) -> Option<&'a SlotStore> {
    let mut candidate: Option<&SlotStore> = None;
    for store in stores {
        if store.key != spec.key || store.width != spec.width || store.line >= index {
            continue;
        }
        if !info.block_path.starts_with(&meta[store.line].block_path) {
            continue;
        }
        if candidate.is_none_or(|best| store.line > best.line) {
            candidate = Some(store);
        }
    }
    let store = candidate?;
    if store.conditional || store.reassigned || store.value.is_none() {
        return None;
    }
    if meta[..store.line].iter().any(|line| line.jump) {
        return None;
    }
    for line in &meta[(store.line + 1)..index] {
        if line.jump {
            return None;
        }
        if !line.hard_boundary {
            continue;
        }
        if line.return_boundary && !info.block_path.starts_with(&line.block_path) {
            // A return inside a nested block that closes before the read
            // can only exit on its branch; the fallthrough read is still
            // reached only after the store.
            continue;
        }
        return None;
    }
    if writes.iter().any(|write| {
        write.line > store.line
            && write.line < index
            && spans_overlap(
                &write.base,
                write.start,
                write.width,
                &spec.base,
                spec.start,
                spec.width,
            )
    }) {
        return None;
    }
    // A loop that encloses (or is opened by) the read but not the store can
    // run again and observe a later write to the slot.
    let mut hazard_loops: Vec<usize> = Vec::new();
    for &id in info.enclosing_loops.iter().chain(info.opened_loops.iter()) {
        if !meta[store.line].block_path.contains(&id) && !hazard_loops.contains(&id) {
            hazard_loops.push(id);
        }
    }
    if !hazard_loops.is_empty()
        && writes.iter().any(|write| {
            spans_overlap(
                &write.base,
                write.start,
                write.width,
                &spec.base,
                spec.start,
                spec.width,
            ) && write.line >= index
                && (meta[write.line]
                    .block_path
                    .iter()
                    .any(|id| hazard_loops.contains(id))
                    || (write.line == index
                        && info.opened_loops.iter().any(|id| hazard_loops.contains(id))))
        })
    {
        return None;
    }
    Some(store)
}

/// Whether two stack-slot byte spans at the same stack base overlap.
fn spans_overlap(
    base_a: &str,
    start_a: i128,
    width_a: u8,
    base_b: &str,
    start_b: i128,
    width_b: u8,
) -> bool {
    base_a == base_b
        && start_a < start_b + i128::from(width_b)
        && start_b < start_a + i128::from(width_a)
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct KeySpec {
    key: String,
    width: u8,
    base: String,
    start: i128,
}

struct LineMeta {
    boundary: bool,
    /// A jump, return, break/continue or jump label: control can bypass
    /// the linear order, so no earlier store is known to dominate a read.
    hard_boundary: bool,
    /// A bare `return` statement line; inside a nested block that closes
    /// before the read it only exits on its branch and does not block.
    return_boundary: bool,
    /// A jump label or `goto` line; before the store it could jump past it.
    jump: bool,
    rhs_start: Option<usize>,
    /// Enclosing brace blocks, outermost first; each block is identified by
    /// the order in which its opening brace was seen.
    block_path: Vec<usize>,
    /// Loop blocks among `block_path`.
    enclosing_loops: Vec<usize>,
    /// Loop blocks opened on this line (including a one-line loop body,
    /// which does not enclose later lines).
    opened_loops: Vec<usize>,
}

#[derive(Clone)]
struct StoredValue {
    /// Text written in place of a read of the slot (`v11`, `x0`,
    /// `(uint64_t)v10`).
    text: String,
    /// The local or register assigned by the store, for reassignment checks.
    name: String,
}

struct SlotStore {
    key: String,
    base: String,
    start: i128,
    width: u8,
    /// `None` when the stored value is not a plain local, bare entry
    /// register or width-matching cast of one.
    value: Option<StoredValue>,
    line: usize,
    /// True when the store is the brace-less body of a preceding control line.
    conditional: bool,
    /// True when the stored local is assigned again as a plain statement.
    reassigned: bool,
}

struct SlotWrite {
    line: usize,
    base: String,
    start: i128,
    width: u8,
}

struct StoreParts {
    targets: Vec<StoreTarget>,
    value: Option<StoredValue>,
    rhs_start: usize,
}

struct StoreTarget {
    key: String,
    base: String,
    start: i128,
    width: u8,
}

/// `*(uint64_t*)(rsp - 0x68) = rhs;` and slot store chains
/// (`*(uint64_t*)(rsp - 0xa8) = *(uint64_t*)(rsp - 0x38) = v5;`) → every
/// slot target on the line, the shared stored value and the byte offset
/// where the final value expression starts.
fn parse_store_line(text: &str) -> Option<StoreParts> {
    let lead = text.len() - text.trim_start().len();
    let trimmed = text[lead..].trim_end();
    let body = trimmed.trim_end_matches(';').trim_end();
    let first = parse_slot_deref(body)?;
    let mut pos = first.len + assignment_rhs_start(&body[first.len..])?;
    let mut targets = vec![StoreTarget {
        key: first.key,
        base: first.base,
        start: first.start,
        width: first.width,
    }];
    while let Some(next) = parse_slot_deref(&body[pos..]) {
        let Some(rel) = assignment_rhs_start(&body[pos + next.len..]) else {
            break;
        };
        targets.push(StoreTarget {
            key: next.key,
            base: next.base,
            start: next.start,
            width: next.width,
        });
        pos += next.len + rel;
    }
    let width = targets[0].width;
    let uniform = targets.iter().all(|target| target.width == width);
    let value = if uniform {
        stored_value(body[pos..].trim(), width)
    } else {
        None
    };
    Some(StoreParts {
        targets,
        value,
        rhs_start: lead + pos,
    })
}

/// Byte offset just after an assignment operator (`=`, not `==`) following
/// a slot dereference; `None` when the dereference is read rather than
/// assigned.
fn assignment_rhs_start(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos == 0 || bytes.get(pos) != Some(&b'=') || bytes.get(pos + 1) == Some(&b'=') {
        return None;
    }
    pos += 1;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    Some(pos)
}

/// The value a slot store may be spelled by: a plain local, a bare entry
/// register (every register name denotes its entry value and never
/// changes), or a width-matching cast of either (`(uint64_t)v10`).
fn stored_value(text: &str, width: u8) -> Option<StoredValue> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if is_plain_local(text) {
        return Some(StoredValue {
            text: text.to_owned(),
            name: text.to_owned(),
        });
    }
    if width >= 8 && is_entry_register(text) {
        return Some(StoredValue {
            text: text.to_owned(),
            name: text.to_owned(),
        });
    }
    let rest = text.strip_prefix('(')?;
    let close = rest.find(')')?;
    if type_width(rest[..close].trim()) != Some(width) {
        return None;
    }
    let inner = rest[close + 1..].trim();
    if !(is_plain_local(inner) || (width >= 8 && is_entry_register(inner))) {
        return None;
    }
    Some(StoredValue {
        text: text.to_owned(),
        name: inner.to_owned(),
    })
}

/// Width in bytes of a scalar slot type spelling.
fn type_width(ty: &str) -> Option<u8> {
    match ty {
        "uint128_t" => Some(16),
        "uint64_t" => Some(8),
        "uint32_t" => Some(4),
        "uint16_t" => Some(2),
        "uint8_t" => Some(1),
        _ => None,
    }
}

/// A bare register name the emitter prints for a register's entry value.
fn is_entry_register(text: &str) -> bool {
    matches!(
        text,
        "rax"
            | "rbx"
            | "rcx"
            | "rdx"
            | "rsi"
            | "rdi"
            | "rbp"
            | "r8"
            | "r9"
            | "r10"
            | "r11"
            | "r12"
            | "r13"
            | "r14"
            | "r15"
            | "x0"
            | "x1"
            | "x2"
            | "x3"
            | "x4"
            | "x5"
            | "x6"
            | "x7"
            | "x8"
            | "x9"
            | "x10"
            | "x11"
            | "x12"
            | "x13"
            | "x14"
            | "x15"
            | "x16"
            | "x17"
            | "x18"
            | "x19"
            | "x20"
            | "x21"
            | "x22"
            | "x23"
            | "x24"
            | "x25"
            | "x26"
            | "x27"
            | "x28"
            | "x29"
            | "x30"
    )
}

/// The Swift self registers by architecture (`r13` on x86_64, `x20` on
/// AArch64); a dropped entry save of one resolves reads to it.
fn is_self_register_name(text: &str) -> bool {
    matches!(text, "r13" | "x20")
}

/// A jump, return, break/continue or jump label line.
fn is_hard_boundary(trimmed: &str) -> bool {
    let core = trimmed.trim_end_matches(';').trim_end();
    is_goto_label(trimmed)
        || is_return_line(trimmed)
        || core.starts_with("goto ")
        || core == "break"
        || core == "continue"
}

/// Whether `trimmed` is a bare `return` statement line (`return;`,
/// `return v9;`), not a one-line conditional containing one.
fn is_return_line(trimmed: &str) -> bool {
    let core = trimmed.trim_end_matches(';').trim_end();
    core == "return" || core.starts_with("return ")
}

/// A jump label or `goto` statement, including a `goto` inside a one-line
/// conditional body (`if (c) { goto L_1; }`).
fn is_jump_line(text: &str) -> bool {
    let trimmed = text.trim();
    if is_goto_label(trimmed) {
        return true;
    }
    let code = trimmed.split("//").next().unwrap_or(trimmed);
    code.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .any(|word| word == "goto")
}

struct CompactWrite {
    base: String,
    start: i128,
    width: u8,
}

/// Every stack-slot assignment in a whitespace-free line, including chained
/// targets, one-line conditional bodies the store parser does not see as a
/// standalone store line, and widths other than `uint64_t`. A comparison
/// (`==`) or a plain read of the slot is not an assignment.
fn compact_slot_writes(compact: &str) -> Vec<CompactWrite> {
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(offset) = compact[search..].find("*(uint") {
        let start = search + offset;
        if let Some(deref) = parse_slot_deref(&compact[start..]) {
            let after = start + deref.len;
            if is_assignment_after(&compact[after..]) {
                out.push(CompactWrite {
                    base: deref.base,
                    start: deref.start,
                    width: deref.width,
                });
            }
            search = after;
        } else {
            search = start + 1;
        }
    }
    out
}

/// Whether `rest` begins with an assignment operator (`=`, `+=`, ... or
/// `++`/`--`) rather than a comparison (`==`).
fn is_assignment_after(rest: &str) -> bool {
    if rest.starts_with("==") {
        return false;
    }
    [
        "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "++", "--",
    ]
    .iter()
    .any(|operator| rest.starts_with(operator))
}

/// Whether `text` is a plain assignment (or increment) to `name`.
fn is_plain_assignment_to(text: &str, name: &str) -> bool {
    let Some(rest) = text.strip_prefix(name) else {
        return false;
    };
    if rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    let rest = rest.trim_start();
    if rest.starts_with("==") {
        return false;
    }
    [
        "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "++", "--",
    ]
    .iter()
    .any(|operator| rest.starts_with(operator))
}

/// Count `{` and `}` outside string and character literals, stopping at a
/// line comment.
fn brace_delta(text: &str) -> (i32, i32) {
    let mut opens = 0i32;
    let mut closes = 0i32;
    let mut double = false;
    let mut single = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                double = false;
            }
            continue;
        }
        if single {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '\'' {
                single = false;
            }
            continue;
        }
        match ch {
            '"' => double = true,
            '\'' => single = true,
            '/' if chars.peek() == Some(&'/') => break,
            '{' => opens += 1,
            '}' => closes += 1,
            _ => {}
        }
    }
    (opens, closes)
}

/// Whether a line ends a straight-line path or starts a branch or block.
fn is_control_boundary(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let (opens, closes) = brace_delta(text);
    if opens + closes > 0 {
        return true;
    }
    if is_goto_label(text) {
        return true;
    }
    let word = first_word(text);
    if word.starts_with("L_") {
        return true;
    }
    matches!(
        word,
        "if" | "else"
            | "while"
            | "for"
            | "switch"
            | "do"
            | "goto"
            | "return"
            | "break"
            | "continue"
            | "case"
            | "default"
            | "try"
            | "catch"
            | "throw"
            | "defer"
            | "repeat"
    )
}

/// Whether a brace line opens a loop block (`while`, `for`, `do`,
/// `repeat`); `} else` is not a loop.
fn line_opens_loop(trimmed: &str) -> bool {
    let core = trimmed.trim_start_matches('}').trim_start();
    if core.starts_with("else") {
        return false;
    }
    matches!(first_word(core), "while" | "for" | "do" | "repeat")
}

fn first_word(text: &str) -> &str {
    let end = text
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || b == b'_'))
        .unwrap_or(text.len());
    &text[..end]
}

fn is_goto_label(text: &str) -> bool {
    let Some(colon) = text.find(':') else {
        return false;
    };
    let label = &text[..colon];
    !label.is_empty()
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && text[colon + 1..].trim().is_empty()
}

/// On a control-flow line, reads may be rewritten only inside a header
/// condition (`if (...)`, `while (...)`) or on a `return`; anything in a
/// one-line body is conditional and stays as printed.
fn boundary_read_limit(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut position = 0usize;
    while position < text.len() && bytes[position].is_ascii_whitespace() {
        position += 1;
    }
    if bytes.get(position) == Some(&b'}') {
        position += 1;
        while position < text.len() && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
    }
    if text[position..].starts_with("else") {
        let rest = &text[position + 4..];
        if rest.is_empty() || rest.starts_with(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        {
            position += 4;
            while position < text.len() && bytes[position].is_ascii_whitespace() {
                position += 1;
            }
        }
    }
    let word = first_word(&text[position..]);
    match word {
        "if" | "while" | "for" | "switch" => {
            let Some(open_rel) = text[position..].find('(') else {
                return 0;
            };
            let open = position + open_rel;
            match super_matching_close(&text[open..]) {
                Some(close_rel) => open + close_rel,
                None => 0,
            }
        }
        "return" => text.len(),
        _ => 0,
    }
}

/// Whether the nearest preceding non-empty line is a brace-less control
/// header (`if (c)`, `else`, `while (c)`, `for (...)`, `do`), which makes
/// the store its conditional body.
fn preceded_by_bare_control(lines: &[SourceLine], index: usize) -> bool {
    let Some(previous) = lines[..index]
        .iter()
        .rev()
        .find(|line| !line.text.trim().is_empty())
    else {
        return false;
    };
    let text = previous.text.trim();
    if !is_control_boundary(text) {
        return false;
    }
    if text.ends_with('{') || text.ends_with('}') || text.ends_with(';') {
        return false;
    }
    let head = text.trim_start_matches('}').trim_start();
    matches!(first_word(head), "if" | "else" | "while" | "for" | "do" | "switch")
}

/// A stack-slot dereference `*(uint64_t*)(rsp - 0x68)` or
/// `*(uint128_t *)(sp - 0xb0)` at the start of `text`: the slot text,
/// whitespace-free key, stack base, negative byte offset and width (bytes),
/// plus the bytes consumed.
struct ParsedDeref {
    slot: String,
    key: String,
    base: String,
    start: i128,
    width: u8,
    len: usize,
}

fn parse_slot_deref(text: &str) -> Option<ParsedDeref> {
    let rest = text.strip_prefix("*(uint")?;
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    let width = match &rest[..digits_len] {
        "128" => 16,
        "64" => 8,
        "32" => 4,
        "16" => 2,
        "8" => 1,
        _ => return None,
    };
    let after_type = rest[digits_len..].strip_prefix("_t")?;
    let after_star = after_type
        .strip_prefix("*)")
        .or_else(|| after_type.strip_prefix(" *)"))?;
    if !after_star.starts_with('(') {
        return None;
    }
    let close = super_matching_close(after_star)?;
    let inner = &after_star[1..close - 1];
    let parsed = parse_slot_inner(inner)?;
    Some(ParsedDeref {
        slot: parsed.inner,
        key: parsed.key,
        base: parsed.base,
        start: parsed.start,
        width,
        len: text.len() - after_star.len() + close,
    })
}

struct ParsedSlot {
    inner: String,
    key: String,
    base: String,
    start: i128,
}

/// `sp - 0x70` / `rsp-0x68` → trimmed text, whitespace-free key, stack base
/// and negative byte offset.
fn parse_slot_inner(inner: &str) -> Option<ParsedSlot> {
    let trimmed = inner.trim();
    let compact: String = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
    let (base, offset) = compact.split_once('-')?;
    if !is_stack_base(base) || !is_hex_offset(offset) {
        return None;
    }
    let value = i128::from_str_radix(offset.strip_prefix("0x")?, 16).ok()?;
    let base = base.to_owned();
    Some(ParsedSlot {
        inner: trimmed.to_owned(),
        key: compact,
        base,
        start: -value,
    })
}

/// Stack pointer register names printed in slot addresses. x86_64 uses
/// `rsp`; AArch64 uses `sp`. The base stays part of the normalized slot key,
/// so `rsp-0x70` and `sp-0x70` never collide.
fn is_stack_base(text: &str) -> bool {
    matches!(text, "rsp" | "sp")
}

fn is_hex_offset(text: &str) -> bool {
    let Some(hex) = text.strip_prefix("0x") else {
        return false;
    };
    !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_slot(slot: &str) -> String {
    slot.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A plain local name (`v12`, `var_48`) that is not a register, C keyword
/// or numeric constant.
fn is_plain_local(text: &str) -> bool {
    if text.is_empty() || text.len() > 32 {
        return false;
    }
    let first = text.as_bytes()[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    const RESERVED: &[&str] = &[
        "rsp", "rbp", "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11",
        "r12", "r13", "r14", "r15", "sp", "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7",
        "x8", "x9", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28",
        "x29", "x30", "self",
    ];
    !RESERVED.contains(&text)
}

/// Find reads of the slot `key` at `width` in `text` and push
/// `(start, end, value)`.
fn collect_reads(
    text: &str,
    key: &str,
    width: u8,
    value: &str,
    out: &mut Vec<(usize, usize, String)>,
) {
    let mut search = 0usize;
    while let Some(offset) = text[search..].find("*(uint") {
        let start = search + offset;
        if let Some(deref) = parse_slot_deref(&text[start..]) {
            if deref.key == key && deref.width == width {
                out.push((start, start + deref.len, value.to_owned()));
            }
            search = start + deref.len;
        } else {
            search = start + 1;
        }
    }
}

/// Index of the closing parenthesis matching the `(` at `text[0]`, + 1.
fn super_matching_close(text: &str) -> Option<usize> {
    if !text.starts_with('(') {
        return None;
    }
    let mut depth = 0i32;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Rebuild `line` with `spans` replaced, keeping covered tokens' origins
/// (first origin on the replacement token, the rest as zero-length tokens).
fn rewrite_line_spans(
    line: &SourceLine,
    spans: &[(usize, usize, String)],
) -> Option<SourceLine> {
    let original = line.text.as_str();
    let mut out = String::with_capacity(original.len());
    let mut tokens: Vec<Token> = Vec::with_capacity(line.tokens.len() + spans.len());
    let mut cursor = 0usize;
    let mut token_cursor = 0usize;
    for (start, end, replacement) in spans {
        let (start, end) = (*start, *end);
        if start < cursor || end > original.len() || start >= end {
            continue;
        }
        out.push_str(&original[cursor..start]);
        let new_start = out.len() as u32;
        while token_cursor < line.tokens.len() {
            let token = &line.tokens[token_cursor];
            let ts = token.start as usize;
            let te = ts + token.len as usize;
            if te <= start {
                tokens.push(shifted(token, new_start as i32 - start as i32));
                token_cursor += 1;
                continue;
            }
            break;
        }
        let mut first_origin: Option<OriginId> = None;
        let mut basis = Basis::Derived;
        let mut extra: Vec<(OriginId, Basis, bool)> = Vec::new();
        while token_cursor < line.tokens.len() {
            let token = &line.tokens[token_cursor];
            let ts = token.start as usize;
            let te = ts + token.len as usize;
            if ts >= end {
                break;
            }
            if te > start {
                if first_origin.is_none() {
                    first_origin = Some(token.origin);
                    basis = token.basis;
                } else if Some(token.origin) != first_origin {
                    if token.basis == Basis::Observed {
                        basis = Basis::Observed;
                    }
                    extra.push((token.origin, token.basis, token.origin_truncated));
                }
                token_cursor += 1;
            } else {
                token_cursor += 1;
            }
        }
        let origin = first_origin.unwrap_or(0);
        tokens.push(Token {
            start: new_start,
            len: replacement.len().min(usize::from(u16::MAX)) as u16,
            kind: TokenKind::Local,
            origin,
            basis,
            origin_truncated: false,
            entity: None,
            assumption: None,
        });
        for (extra_origin, extra_basis, truncated) in extra {
            tokens.push(Token {
                start: new_start,
                len: 0,
                kind: TokenKind::Unknown,
                origin: extra_origin,
                basis: extra_basis,
                origin_truncated: truncated,
                entity: None,
                assumption: None,
            });
        }
        out.push_str(replacement);
        cursor = end;
    }
    if cursor < original.len() {
        out.push_str(&original[cursor..]);
    }
    // Tokens after the last replaced span.
    while token_cursor < line.tokens.len() {
        let token = &line.tokens[token_cursor];
        tokens.push(shifted(token, out.len() as i32 - original.len() as i32));
        token_cursor += 1;
    }
    let len = out.len() as u32;
    for token in &mut tokens {
        if token.start > len {
            token.start = len;
        }
        let end = token.start.saturating_add(u32::from(token.len)).min(len);
        token.len = (end - token.start).min(u32::from(u16::MAX)) as u16;
    }
    Some(SourceLine {
        text: out,
        source: line.source.clone(),
        call_sites: line.call_sites.clone(),
        stack_accesses: line.stack_accesses.clone(),
        tokens,
    })
}

fn shifted(token: &Token, delta: i32) -> Token {
    Token {
        start: (token.start as i64 + i64::from(delta)).max(0) as u32,
        len: token.len,
        kind: token.kind,
        origin: token.origin,
        basis: token.basis,
        origin_truncated: token.origin_truncated,
        entity: token.entity,
        assumption: token.assumption,
    }
}

#[cfg(test)]
#[path = "swift_spills_tests.rs"]
mod tests;
