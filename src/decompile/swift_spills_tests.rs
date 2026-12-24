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
fn sequential_writes_resolve_each_read_to_the_latest_preceding_store() {
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 1);
    assert_eq!(lines[0].text, "*(uint64_t*)(rsp - 0x68) = v1;");
    assert_eq!(lines[1].text, "*(uint64_t*)(rsp - 0x68) = v2;");
    assert_eq!(lines[2].text, "uint64_t v3 = v2;");

    // A read between two writes uses the first, a read after the second
    // write uses the second.
    let mut between = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 2),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 3),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut between), 2);
    assert_eq!(between[1].text, "uint64_t v3 = v1;");
    assert_eq!(between[3].text, "uint64_t v4 = v2;");
}

#[test]
fn conditional_or_reassigned_stores_are_left_alone() {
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

    // Reassignment between the store and the read also defeats the alias.
    let mut reassigned_between = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("v1 += 1;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut reassigned_between), 0);
}

#[test]
fn writes_inside_a_loop_do_not_alias_reads_after_the_loop() {
    let mut lines = vec![
        line("while (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("}", 3),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 0);
    assert_eq!(lines[3].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");

    // A store after the loop dominates the read, while the loop-local one
    // does not collide with the outer depth.
    let mut outer = vec![
        line("while (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("}", 3),
        line("*(uint64_t*)(rsp - 0x68) = v4;", 4),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut outer), 1);
    assert_eq!(outer[4].text, "uint64_t v3 = v4;");

    // A loop-local store still aliases a dominated read inside the body.
    let mut inner = vec![
        line("while (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut inner), 1);
    assert_eq!(inner[2].text, "    uint64_t v3 = v2;");
}

#[test]
fn control_flow_between_store_and_read_keeps_the_slot_read() {
    // A block that neither writes the slot nor jumps: the single
    // unconditional store still dominates a read at the same depth.
    let mut soft = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0) {", 2),
        line("    v9 = 1;", 3),
        line("}", 4),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut soft), 1);
    assert_eq!(soft[4].text, "uint64_t v3 = v1;");

    // A branch that writes the slot (two stores) breaks the alias.
    let mut branch = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0) {", 2),
        line("    *(uint64_t*)(rsp - 0x68) = v9;", 3),
        line("}", 4),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut branch), 0);
    assert_eq!(branch[4].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");

    // A one-line conditional store is a boundary too (it names the slot).
    let mut one_line = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0) { *(uint64_t*)(rsp - 0x68) = v9; }", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut one_line), 0);

    // Label, return and goto lines break the straight-line path.
    for boundary in ["L_1:", "return v9;", "goto L_1;"] {
        let mut lines = vec![
            line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
            line(boundary, 2),
            line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        ];
        assert_eq!(rewrite_spill_reads(&mut lines), 0, "boundary {boundary}");
    }

    // A brace-less `if` makes the following store conditional.
    let mut bare = vec![
        line("if (v2 != 0)", 1),
        line("*(uint64_t*)(rsp - 0x68) = v1;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut bare), 0);

    // A read inside a one-line conditional body is conditional even when
    // the store dominates the line.
    let mut body = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0) { v9 = *(uint64_t*)(rsp - 0x68); }", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut body), 0);

    // A read in the condition header is evaluated on every path and may
    // use the dominating store; a read in the same line's body is not.
    let mut header = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (*(uint64_t*)(rsp - 0x68) != 0) {", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut header), 1);
    assert_eq!(header[1].text, "if (v1 != 0) {");

    let mut mixed = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line(
            "if (*(uint64_t*)(rsp - 0x68) != 0) { v9 = *(uint64_t*)(rsp - 0x68); }",
            2,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut mixed), 1);
    assert_eq!(
        mixed[1].text,
        "if (v1 != 0) { v9 = *(uint64_t*)(rsp - 0x68); }"
    );
}

#[test]
fn straight_line_multi_write_and_branch_blocks_alias() {
    // Sequential writes with straight-line code in between use the latest
    // value.
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("uint64_t v7 = add(v2, v3);", 2),
        line("*(uint64_t*)(rsp - 0x68) = v4;", 3),
        line("uint64_t v8 = *(uint64_t*)(rsp - 0x68);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 1);
    assert_eq!(lines[3].text, "uint64_t v8 = v4;");

    // A store whose right side reads another slot aliases that read, while
    // its left-side slot keeps its computed store and is not aliased.
    let mut from_slot = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = *(uint64_t*)(rsp - 0x70);", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut from_slot), 1);
    assert_eq!(from_slot[1].text, "*(uint64_t*)(rsp - 0x68) = v1;");
    assert_eq!(from_slot[2].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");

    // A store and read in the same branch block are dominated within the
    // block; the read elsewhere after the block is not.
    let mut block = vec![
        line("if (v1 != 0) {", 1),
        line("    *(uint64_t *)(rsp - 0x68) = v2;", 2),
        line("    uint64_t v3 = *(uint64_t *)(rsp - 0x68);", 3),
        line("}", 4),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut block), 1);
    assert_eq!(block[2].text, "    uint64_t v3 = v2;");
    assert_eq!(block[4].text, "uint64_t v4 = *(uint64_t*)(rsp - 0x68);");
}

#[test]
fn reads_of_other_slots_and_store_left_sides_stay() {
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x40) = v5;", 1),
        line("*(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 3),
        line("*(uint64_t*)(rsp - 0x40) = v9;", 4),
    ];
    // The read of 0x48 uses its own slot's store; the 0x40 store left
    // sides stay untouched and its value is not used by the 0x48 read.
    assert_eq!(rewrite_spill_reads(&mut lines), 1);
    assert_eq!(lines[0].text, "*(uint64_t*)(rsp - 0x40) = v5;");
    assert_eq!(lines[1].text, "*(uint64_t*)(rsp - 0x48) = v11;");
    assert_eq!(lines[2].text, "uint64_t v3 = v11;");
    assert_eq!(lines[3].text, "*(uint64_t*)(rsp - 0x40) = v9;");
    // A single write with a different slot address keeps its parentheses.
    let mut single = vec![
        line("*(uint64_t*)(rsp - 0x40) = v5;", 1),
        line("uint64_t *v6 = (uint64_t *)(*(uint64_t*)(rsp - 0x40) + 0x10);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut single), 1);
    assert_eq!(single[1].text, "uint64_t *v6 = (uint64_t *)(v5 + 0x10);");
}
