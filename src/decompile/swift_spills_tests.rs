//! Tests of the Swift stack-slot spill alias pass. Synthesized lines only.

use super::*;
use crate::decompile::origin::OriginTable;
use crate::decompile::tokens::TokenKind;
use crate::decompile::SourceLine;

fn line(text: &str, origin: u32) -> SourceLine {
    let mut origins = OriginTable::new();
    let id = origins.single(origin);
    SourceLine {
        text: text.to_owned(),
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens: vec![Token {
            start: 0,
            len: text.len().min(usize::from(u16::MAX)) as u16,
            kind: TokenKind::Unknown,
            origin: id,
            basis: Basis::Derived,
            origin_truncated: false,
            entity: None,
            assumption: None,
        }],
    }
}

#[test]
fn single_write_slot_read_is_replaced_by_the_stored_local() {
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line(
            "uint64_t v30 = objc_msgSend(*(uint64_t*)(rsp - 0x48), \"addRowWithViews:\", v29);",
            2,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 1);
    assert_eq!(lines[0].text, "*(uint64_t*)(rsp - 0x48) = v11;");
    assert_eq!(
        lines[1].text,
        "uint64_t v30 = objc_msgSend(v11, \"addRowWithViews:\", v29);"
    );
    // Origins of the replaced line survive on its tokens.
    assert!(lines[1].tokens.iter().any(|token| token.origin != 0));
}

#[test]
fn multiple_writes_reassigned_local_and_plain_locals_are_left_alone() {
    // Slot written twice: ambiguous between the two values.
    let mut twice = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut twice), 0);
    assert_eq!(twice[2].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");

    // Read before the store is not rewritten.
    let mut before = vec![
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 1),
        line("*(uint64_t*)(rsp - 0x68) = v1;", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut before), 0);

    // A computed stored value is not a plain local.
    let mut computed = vec![
        line("*(uint64_t*)(rsp - 0x68) = objc_opt_self(g_1000 /* NSView */);", 1),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut computed), 0);

    // A stored local assigned again later is not stable.
    let mut reassigned = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 2),
        line("v1 = v4;", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut reassigned), 0);
    assert_eq!(reassigned[1].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");
}

#[test]
fn reads_of_other_slots_and_store_left_sides_stay() {
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x40) = v5;", 1),
        line("*(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x40);", 3),
        line("*(uint64_t*)(rsp - 0x40) = v9;", 4),
    ];
    // v5 slot written once? second write makes it twice, so nothing changes.
    assert_eq!(rewrite_spill_reads(&mut lines), 0);
    // A single write with a different slot address keeps its parentheses.
    let mut single = vec![
        line("*(uint64_t*)(rsp - 0x40) = v5;", 1),
        line("uint64_t *v6 = (uint64_t *)(*(uint64_t*)(rsp - 0x40) + 0x10);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut single), 1);
    assert_eq!(single[1].text, "uint64_t *v6 = (uint64_t *)(v5 + 0x10);");
}
