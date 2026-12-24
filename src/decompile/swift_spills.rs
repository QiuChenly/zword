//! Stack-slot spill aliases for the Swift source renderer.
//!
//! The emitter spills a value into a stack slot (`*(uint64_t*)(rsp - 0x68) =
//! v25`) and later reloads it (`objc_msgSend(*(uint64_t*)(rsp - 0x68),
//! "labelColor")`). Swift source has no such unnamed slot: the reload is a
//! use of the spilled value. When a slot is written exactly once in the
//! function with a plain local (`vN`), and that local is never assigned
//! again, every later read of the same slot on a later line can be spelled
//! by that local.
//!
//! Only the text the emitter printed is used: the store line, the slot
//! width (`uint64_t`), and the stored name. Anything else (a computed
//! value, a slot written more than once, a read before the store, a
//! reassigned local) stays as printed. Rewrites preserve the covered
//! tokens' origins so provenance stays complete.

use super::origin::{Basis, OriginId};
use super::tokens::{Token, TokenKind};
use super::SourceLine;

/// Rewrite single-write stack-slot reloads to the stored local. Returns the
/// number of lines changed.
pub fn rewrite_spill_reads(lines: &mut Vec<SourceLine>) -> usize {
    // Slot key: the inner text of the parenthesised address with spaces
    // removed (`rsp-0x68`). Collected from plain store lines.
    let mut writes: Vec<SlotWrite> = Vec::new();
    let mut unusable: Vec<String> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let text = line.text.trim();
        let body = text.trim_end_matches(';').trim_end();
        let Some((lhs, rhs)) = body.split_once(" = ") else {
            continue;
        };
        let lhs = lhs.trim();
        let Some(slot) = parse_slot_store(lhs) else {
            continue;
        };
        let key = normalize_slot(&slot);
        let rhs = rhs.trim();
        if !is_plain_local(rhs) {
            if !unusable.contains(&key) {
                unusable.push(key);
            }
            continue;
        }
        if let Some(existing) = writes.iter_mut().find(|write| write.key == key) {
            existing.multiple = true;
        } else {
            let _ = slot;
            writes.push(SlotWrite {
                key,
                value: rhs.to_owned(),
                line: index,
                multiple: false,
            });
        }
    }
    writes.retain(|write| !write.multiple && !unusable.contains(&write.key));
    if writes.is_empty() {
        return 0;
    }
    // A local assigned again after its declaration is not a stable name.
    let reassigned: Vec<&str> = lines
        .iter()
        .filter_map(|line| {
            let text = line.text.trim();
            let (name, _) = text.split_once(" = ")?;
            let name = name.trim();
            is_plain_local(name).then_some(name)
        })
        .collect();
    writes.retain(|write| {
        !reassigned
            .iter()
            .any(|name| *name == write.value.as_str() && lines_is_assignment_after(lines, write, name))
    });
    if writes.is_empty() {
        return 0;
    }
    let mut changed = 0usize;
    for (index, line) in lines.iter_mut().enumerate() {
        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for write in &writes {
            if write.line >= index {
                continue;
            }
            collect_reads(&line.text, &write.key, &write.value, &mut replacements);
        }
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

struct SlotWrite {
    key: String,
    value: String,
    line: usize,
    multiple: bool,
}

/// Whether some line after `write.line` assigns `name` as a plain
/// statement (`name = ...`). Declarations (`uint64_t name = ...`) are not
/// plain assignments.
fn lines_is_assignment_after(lines: &[SourceLine], write: &SlotWrite, name: &str) -> bool {
    lines.iter().skip(write.line + 1).any(|line| {
        let text = line.text.trim();
        let Some(rest) = text.strip_prefix(name) else {
            return false;
        };
        rest.trim_start().starts_with("= ") || rest.trim_start().starts_with('=')
    })
}

/// `*(uint64_t*)(rsp - 0x68)` on a store's left side → the slot text
/// `rsp - 0x68`.
fn parse_slot_store(lhs: &str) -> Option<String> {
    let after = lhs
        .strip_prefix("*(uint64_t*)")
        .or_else(|| lhs.strip_prefix("*(uint64_t *)"))?;
    let inner = after.strip_prefix('(')?.strip_suffix(')')?;
    let inner = inner.trim();
    let (base, offset) = inner.rsplit_once("- ")?;
    if base.trim() != "rsp" || !is_hex_offset(offset.trim()) {
        return None;
    }
    Some(inner.to_owned())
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
        "r12", "r13", "r14", "r15", "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8",
        "x9", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28", "self",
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
