//! Stack-slot spill aliases for the Swift source renderer.
//!
//! The emitter spills a value into a stack slot (`*(uint64_t*)(rsp - 0x68) =
//! v25` on x86_64, `*(uint64_t*)(sp - 0x70) = v9` on AArch64) and later
//! reloads it (`objc_msgSend(*(uint64_t*)(rsp - 0x68), "labelColor")`).
//! Swift source has no such unnamed slot: the reload is a use of the spilled
//! value. The slot key keeps the stack-pointer base (`rsp-0x68` and `sp-0x68`
//! are distinct slots). That store's value may be spelled by a plain local
//! (`vN`) only when the local is never assigned again as a plain statement
//! and the store is unconditional (not the brace-less body of a control
//! line).
//!
//! An entry-block stack store of a bare callee-saved register
//! (`x19`..`x30`, `rbx`, `rbp`, `r12`..`r15`; and, inside a function
//! header, AArch64's SIMD callee-saved `v8`..`v15`, which the emitter
//! prints as `vN`) at the start of the function body is a prologue
//! register save, not a Swift statement: the header's `saves of ... not
//! shown` already accounts for it. Such stores are dropped before alias
//! analysis, with their origins merged onto the next kept line; the slot
//! then behaves as unwritten, so a read with no other store stays as
//! printed.
//!
//! A slot written exactly once aliases every later read that lies in the
//! store's own block or in a block nested inside it: the single store
//! dominates the read even across loops and branches, as long as no jump
//! label or `goto` precedes the store (it could jump past it), no `goto`,
//! `return`, `break`, `continue` or label line sits between store and read,
//! and no intervening line assigns the slot. A slot written more than once
//! stays conservative: each read resolves to the nearest preceding store at
//! the same brace depth, and only with no control-flow boundary line (`if`,
//! `else`, `while`, `for`, `switch`, `do`, `goto`, `return`, `break`,
//! `continue`, labels, or any brace) between the store and the read.
//!
//! Two-word values spilled into adjacent slots (`rsp - 0x90` and `rsp - 0x88`)
//! are independent slots: each aliases its own single-write store, so a
//! later read naming both slots resolves both. Only the text the emitter
//! printed is used: the store line, the slot width (`uint64_t`), and the
//! stored name. Anything else (a computed value, a slot read before any
//! store, a branch between store and read, a reassigned local) stays as
//! printed. Rewrites preserve the covered tokens' origins so provenance
//! stays complete.

use super::origin::{Basis, OriginId};
use super::tokens::{Token, TokenKind};
use super::SourceLine;

/// Rewrite dominating stack-slot reloads to the stored local. Returns the
/// number of lines changed.
pub fn rewrite_spill_reads(lines: &mut Vec<SourceLine>) -> usize {
    let removed = suppress_prologue_saves(lines);
    removed + rewrite_spill_aliases(lines)
}

fn rewrite_spill_aliases(lines: &mut Vec<SourceLine>) -> usize {
    let mut meta: Vec<LineMeta> = Vec::with_capacity(lines.len());
    let mut stores: Vec<SlotStore> = Vec::new();
    let mut depth = 0i32;
    let mut block_stack: Vec<usize> = Vec::new();
    let mut next_block = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let text = line.text.as_str();
        let trimmed = text.trim();
        let before = depth;
        let block_path = block_stack.clone();
        let (opens, closes) = brace_delta(text);
        let boundary = is_control_boundary(trimmed);
        let hard_boundary = is_hard_boundary(trimmed);
        let jump = is_jump_line(trimmed);
        let mut rhs_start = None;
        if let Some(parts) = parse_store_line(text) {
            rhs_start = Some(parts.rhs_start);
            stores.push(SlotStore {
                key: parts.key,
                value: parts.value,
                line: index,
                depth: before,
                conditional: preceded_by_bare_control(lines, index),
                reassigned: false,
            });
        }
        let after = (before + opens - closes).max(0);
        // Track which brace blocks enclose each line. A one-line block
        // (`if (c) { ... }`) leaves the enclosing stack unchanged; a line
        // such as `} else {` closes one block and opens a new one.
        let self_contained = opens > 0 && closes > 0 && !trimmed.starts_with('}');
        if !self_contained {
            let pop = (closes.max(0) as usize).min(block_stack.len());
            block_stack.truncate(block_stack.len() - pop);
        }
        let target = after as usize;
        while block_stack.len() < target {
            next_block += 1;
            block_stack.push(next_block);
        }
        block_stack.truncate(target);
        depth = after;
        let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        meta.push(LineMeta {
            depth: before,
            boundary,
            hard_boundary,
            jump,
            rhs_start,
            compact,
            block_path,
        });
    }
    if stores.is_empty() {
        return 0;
    }
    // A local assigned again as a plain statement after its store no longer
    // holds the spilled value.
    for store in &mut stores {
        if let Some(value) = store.value.as_deref() {
            store.reassigned = lines
                .iter()
                .skip(store.line + 1)
                .any(|line| is_plain_assignment_to(line.text.trim(), value));
        }
    }
    let mut keys: Vec<&str> = stores.iter().map(|store| store.key.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    let mut changed = 0usize;
    for (index, line) in lines.iter_mut().enumerate() {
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
        for key in &keys {
            let mut count = 0usize;
            let mut only: Option<&SlotStore> = None;
            let mut nearest: Option<&SlotStore> = None;
            for store in &stores {
                if store.key.as_str() != *key {
                    continue;
                }
                count += 1;
                only = Some(store);
                if store.line >= index || store.depth != info.depth {
                    continue;
                }
                if nearest.is_none_or(|best| store.line > best.line) {
                    nearest = Some(store);
                }
            }
            if count == 1 {
                let Some(store) = only else {
                    continue;
                };
                let Some(value) = store.value.as_deref() else {
                    continue;
                };
                if !sole_store_dominates(store, index, info, &meta, *key) {
                    continue;
                }
                collect_reads(&line.text, *key, value, &mut replacements);
                continue;
            }
            // A slot written more than once stays conservative: nearest
            // preceding store at the same brace depth and a straight-line
            // path only.
            let Some(store) = nearest else {
                continue;
            };
            let Some(value) = store.value.as_deref() else {
                continue;
            };
            if store.conditional || store.reassigned {
                continue;
            }
            let crossed = ((store.line + 1)..index).any(|line_index| {
                meta[line_index].boundary || meta[line_index].depth != info.depth
            });
            if crossed {
                continue;
            }
            collect_reads(&line.text, *key, value, &mut replacements);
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

/// Drop stack stores of a bare callee-saved register at the very start of
/// the function body (entry depth, before the first statement that is not
/// a declaration). Such stores are prologue register saves, already
/// accounted for by the header's `saves of ... not shown`. Their tokens'
/// origins move onto the next kept line so provenance stays complete.
/// Returns the number of lines dropped.
fn suppress_prologue_saves(lines: &mut Vec<SourceLine>) -> usize {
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
    let dropped_count = dropped.iter().filter(|&&flag| flag).count();
    if dropped_count == 0 {
        return 0;
    }
    // Carry the dropped lines' origins onto the next kept line (or the last
    // kept line when the function ends): zero-length tokens, so every
    // instruction the dropped line cited stays cited.
    let mut pending: Vec<Token> = Vec::new();
    let mut kept: Vec<SourceLine> = Vec::with_capacity(lines.len() - dropped_count);
    for (index, mut line) in std::mem::take(lines).into_iter().enumerate() {
        if dropped[index] {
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
    dropped_count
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
    let slot = parse_slot_store(lhs).or_else(|| parse_pointee_slot(lhs));
    let Some(slot) = slot else {
        return false;
    };
    let rhs = rhs.trim();
    if is_callee_saved_register(rhs) {
        return true;
    }
    has_header && is_vector_register(rhs) && normalize_slot(&slot).starts_with("sp-")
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

/// Whether the sole store of a slot dominates a read on line `index`.
/// A single unconditional store at an enclosing or equal brace scope runs
/// on every fallthrough path to a read inside its own block or a block
/// nested below it. It is defeated by a jump label or `goto` before the
/// store (which could jump past it), by a hard control-flow boundary
/// between store and read, and by any intervening line that assigns the
/// slot (such as a one-line conditional store the store parser does not
/// split out).
fn sole_store_dominates(
    store: &SlotStore,
    index: usize,
    info: &LineMeta,
    meta: &[LineMeta],
    key: &str,
) -> bool {
    if store.line >= index || store.conditional || store.reassigned {
        return false;
    }
    if !info.block_path.starts_with(&meta[store.line].block_path) {
        return false;
    }
    if meta[..store.line].iter().any(|line| line.jump) {
        return false;
    }
    !((store.line + 1)..index).any(|line_index| {
        let line = &meta[line_index];
        line.hard_boundary || line.jump || compact_writes_slot(&line.compact, key)
    })
}

struct LineMeta {
    depth: i32,
    boundary: bool,
    /// A jump, return, break/continue or jump label: control can bypass
    /// the linear order, so no earlier store is known to dominate a read.
    hard_boundary: bool,
    /// A jump label or `goto` line; before the store it could jump past it.
    jump: bool,
    rhs_start: Option<usize>,
    /// The line with whitespace removed, for slot write detection.
    compact: String,
    /// Enclosing brace blocks, outermost first; each block is identified by
    /// the order in which its opening brace was seen.
    block_path: Vec<usize>,
}

struct SlotStore {
    key: String,
    /// `None` when the stored right side is not a plain local.
    value: Option<String>,
    line: usize,
    depth: i32,
    /// True when the store is the brace-less body of a preceding control line.
    conditional: bool,
    /// True when the stored local is assigned again as a plain statement.
    reassigned: bool,
}

struct StoreParts {
    key: String,
    value: Option<String>,
    rhs_start: usize,
}

/// `*(uint64_t*)(rsp - 0x68) = rhs;` → slot key, stored value and the byte
/// offset where `rhs` starts.
fn parse_store_line(text: &str) -> Option<StoreParts> {
    let lead = text.len() - text.trim_start().len();
    let trimmed = text[lead..].trim_end();
    let body = trimmed.trim_end_matches(';').trim_end();
    let (lhs, rhs) = body.split_once(" = ")?;
    let slot = parse_slot_store(lhs.trim())?;
    let rhs = rhs.trim();
    let value = is_plain_local(rhs).then(|| rhs.to_owned());
    Some(StoreParts {
        key: normalize_slot(&slot),
        value,
        rhs_start: lead + lhs.len() + 3,
    })
}

/// A jump, return, break/continue or jump label line.
fn is_hard_boundary(trimmed: &str) -> bool {
    let core = trimmed.trim_end_matches(';').trim_end();
    is_goto_label(trimmed)
        || core == "return"
        || core.starts_with("return ")
        || core.starts_with("goto ")
        || core == "break"
        || core == "continue"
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

/// Whether the whitespace-free `compact` line assigns to the slot `key`,
/// including a one-line conditional body the store parser does not see as
/// a standalone store line and assignments of another width. A comparison
/// (`==`) or a plain read of the slot is not an assignment.
fn compact_writes_slot(compact: &str, key: &str) -> bool {
    let needle = format!("({key})");
    let mut search = 0usize;
    while let Some(offset) = compact[search..].find(&needle) {
        let after = search + offset + needle.len();
        let rest = &compact[after..];
        if rest.starts_with("==") {
            search = after;
            continue;
        }
        if [
            "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "++", "--",
        ]
        .iter()
        .any(|operator| rest.starts_with(operator))
        {
            return true;
        }
        search = after;
    }
    false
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

/// `*(uint64_t*)(rsp - 0x68)` or `*(uint64_t*)(sp - 0x70)` on a store's
/// left side → the slot text `rsp - 0x68` / `sp - 0x70`.
fn parse_slot_store(lhs: &str) -> Option<String> {
    let after = lhs
        .strip_prefix("*(uint64_t*)")
        .or_else(|| lhs.strip_prefix("*(uint64_t *)"))?;
    let inner = after.strip_prefix('(')?.strip_suffix(')')?;
    let inner = inner.trim();
    let (base, offset) = inner.rsplit_once("- ")?;
    if !is_stack_base(base.trim()) || !is_hex_offset(offset.trim()) {
        return None;
    }
    Some(inner.to_owned())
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

/// Find reads of the slot `key` in `text` and push `(start, end, value)`.
fn collect_reads(text: &str, key: &str, value: &str, out: &mut Vec<(usize, usize, String)>) {
    let bytes = text.as_bytes();
    for prefix in ["*(uint64_t*)", "*(uint64_t *)"] {
        let mut search = 0usize;
        while let Some(offset) = text[search..].find(prefix) {
            let start = search + offset;
            let open = start + prefix.len();
            if bytes.get(open) != Some(&b'(') {
                search = open;
                continue;
            }
            let Some(close_rel) = super_matching_close(&text[open..]) else {
                break;
            };
            let close = open + close_rel;
            let inner = &text[open + 1..close - 1];
            if normalize_slot(inner) == key {
                out.push((start, close, value.to_owned()));
                search = close;
            } else {
                search = open + 1;
            }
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
