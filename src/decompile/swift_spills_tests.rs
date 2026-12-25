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
    // The write-only store feeding the read is dropped after the alias pass
    // and only the aliased read remains.
    assert_eq!(rewrite_spill_reads(&mut lines), 2);
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0].text,
        "uint64_t v30 = objc_msgSend(v11, \"addRowWithViews:\", v29);"
    );
    // Origins of the dropped store and the replaced line survive on its
    // tokens.
    assert!(lines[0].tokens.iter().any(|token| token.origin != 0));
}

#[test]
fn sequential_writes_resolve_each_read_to_the_latest_preceding_store() {
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 3);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "uint64_t v3 = v2;");

    // A read between two writes uses the first, a read after the second
    // write uses the second. Both dead stores are removed.
    let mut between = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 2),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 3),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut between), 4);
    assert_eq!(between.len(), 2);
    assert_eq!(between[0].text, "uint64_t v3 = v1;");
    assert_eq!(between[1].text, "uint64_t v4 = v2;");
}

#[test]
fn conditional_or_reassigned_stores_are_left_alone() {
    // Read before the store is not rewritten; the write-only store after it
    // is dead and dropped.
    let mut before = vec![
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 1),
        line("*(uint64_t*)(rsp - 0x68) = v1;", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut before), 1);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");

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
    // does not collide with the outer depth. The outer store is dead once
    // the read no longer names the slot; the loop-local one is not (the
    // loop can rerun, and its store is inside the loop).
    let mut outer = vec![
        line("while (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("}", 3),
        line("*(uint64_t*)(rsp - 0x68) = v4;", 4),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut outer), 3);
    assert_eq!(outer.len(), 3);
    assert_eq!(outer[0].text, "while (v1 != 0) {");
    assert_eq!(outer[1].text, "}");
    assert_eq!(outer[2].text, "uint64_t v3 = v4;");

    // A loop-local store still aliases a dominated read inside the body;
    // the store is dead once the read no longer names the slot.
    let mut inner = vec![
        line("while (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut inner), 2);
    assert_eq!(inner.len(), 3);
    assert_eq!(inner[1].text, "    uint64_t v3 = v2;");
}

#[test]
fn control_flow_between_store_and_read_keeps_the_slot_read() {
    // A block that neither writes the slot nor jumps: the single
    // unconditional store still dominates a read at the same depth, and is
    // dropped as dead after the alias.
    let mut soft = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0) {", 2),
        line("    v9 = 1;", 3),
        line("}", 4),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut soft), 2);
    assert_eq!(soft.len(), 4);
    assert_eq!(soft[0].text, "if (v2 != 0) {");
    assert_eq!(soft[3].text, "uint64_t v3 = v1;");

    // A branch that writes the slot (two stores) breaks the alias; both
    // stores stay because the later read still names the slot.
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
    assert_eq!(rewrite_spill_reads(&mut header), 2);
    assert_eq!(header.len(), 1);
    assert_eq!(header[0].text, "if (v1 != 0) {");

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
    assert_eq!(rewrite_spill_reads(&mut lines), 3);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "uint64_t v7 = add(v2, v3);");
    assert_eq!(lines[1].text, "uint64_t v8 = v4;");

    // The first store is overwritten before any read and dropped as dead;
    // the second store's right side is a slot read, which resolves to the
    // first store's value, while the stored value itself is a stack-slot
    // dereference (not a plain local) and does not alias the later read.
    let mut from_slot = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = *(uint64_t*)(rsp - 0x70);", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut from_slot), 2);
    assert_eq!(from_slot.len(), 2);
    assert_eq!(from_slot[0].text, "*(uint64_t*)(rsp - 0x68) = v1;");
    assert_eq!(from_slot[1].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x68);");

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
    // sides stay untouched and its value is not used by the 0x48 read. The
    // write-only stores are dead and dropped.
    assert_eq!(rewrite_spill_reads(&mut lines), 4);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "uint64_t v3 = v11;");
    // A single write with a different slot address keeps its parentheses.
    let mut single = vec![
        line("*(uint64_t*)(rsp - 0x40) = v5;", 1),
        line("uint64_t *v6 = (uint64_t *)(*(uint64_t*)(rsp - 0x40) + 0x10);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut single), 2);
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].text, "uint64_t *v6 = (uint64_t *)(v5 + 0x10);");
}

#[test]
fn arm64_sp_slots_alias_like_rsp_slots() {
    // AArch64 spills use `sp - 0xNN`; a single unconditional store aliases
    // its later reads and is dropped once it is write-only.
    let mut lines = vec![
        line("*(uint64_t*)(sp - 0x70) = v9;", 1),
        line("uint64_t v10 = objc_msgSend(*(uint64_t*)(sp - 0x70), \"description\");", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 2);
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0].text,
        "uint64_t v10 = objc_msgSend(v9, \"description\");"
    );

    // `*(uint64_t *)` spacing is accepted on both store and read.
    let mut spaced = vec![
        line("*(uint64_t *)(sp - 0x70) = v9;", 1),
        line("uint64_t v10 = *(uint64_t *)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut spaced), 2);
    assert_eq!(spaced.len(), 1);
    assert_eq!(spaced[0].text, "uint64_t v10 = v9;");

    // Multi-write sp slots resolve to the nearest preceding store, and a
    // loop-local sp store does not leak past its brace.
    let mut twice = vec![
        line("*(uint64_t*)(sp - 0x70) = v1;", 1),
        line("*(uint64_t*)(sp - 0x70) = v2;", 2),
        line("uint64_t v3 = *(uint64_t*)(sp - 0x70);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut twice), 3);
    assert_eq!(twice.len(), 1);
    assert_eq!(twice[0].text, "uint64_t v3 = v2;");

    let mut looped = vec![
        line("while (v1 != 0) {", 1),
        line("    *(uint64_t*)(sp - 0x70) = v2;", 2),
        line("}", 3),
        line("uint64_t v3 = *(uint64_t*)(sp - 0x70);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut looped), 0);
    assert_eq!(looped[3].text, "uint64_t v3 = *(uint64_t*)(sp - 0x70);");
}

#[test]
fn rsp_and_sp_slots_with_the_same_offset_do_not_collide() {
    // The same offset on `rsp` and `sp` are different slots.
    let mut mixed = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("*(uint64_t*)(sp - 0x70) = v2;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x70);", 3),
        line("uint64_t v4 = *(uint64_t*)(sp - 0x70);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut mixed), 4);
    assert_eq!(mixed.len(), 2);
    assert_eq!(mixed[0].text, "uint64_t v3 = v1;");
    assert_eq!(mixed[1].text, "uint64_t v4 = v2;");

    // An sp store never aliases an rsp read when only one base is written;
    // the write-only rsp store is dead and dropped.
    let mut rsp_only = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("uint64_t v3 = *(uint64_t*)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut rsp_only), 1);
    assert_eq!(rsp_only.len(), 1);
    assert_eq!(rsp_only[0].text, "uint64_t v3 = *(uint64_t*)(sp - 0x70);");

    // Non-stack bases with the same offset are never slots.
    let mut other_base = vec![
        line("*(uint64_t*)(rbp - 0x70) = v1;", 1),
        line("uint64_t v3 = *(uint64_t*)(rbp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut other_base), 0);
}

#[test]
fn two_word_slot_pairs_alias_independently() {
    // A two-word value spilled into adjacent slots: each slot aliases its
    // own store, and a read naming both resolves both.
    let mut pair = vec![
        line("*(uint64_t*)(rsp - 0x90) = v34;", 1),
        line("*(uint64_t*)(rsp - 0x88) = v35;", 2),
        line(
            "uint64_t v40 = String._bridgeToObjectiveC(*(uint64_t*)(rsp - 0x90), *(uint64_t*)(rsp - 0x88));",
            3,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut pair), 3);
    assert_eq!(pair.len(), 1);
    assert_eq!(
        pair[0].text,
        "uint64_t v40 = String._bridgeToObjectiveC(v34, v35);"
    );

    // The second word reassigned later leaves the pair unaliased as a whole
    // only for that slot: the first word still resolves. The 0x90 store is
    // dead and dropped; the 0x88 store stays because the read still names
    // it.
    let mut half_reassigned = vec![
        line("*(uint64_t*)(rsp - 0x90) = v34;", 1),
        line("*(uint64_t*)(rsp - 0x88) = v35;", 2),
        line("uint64_t v40 = f(*(uint64_t*)(rsp - 0x90), *(uint64_t*)(rsp - 0x88));", 3),
        line("v35 = v36;", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut half_reassigned), 2);
    assert_eq!(half_reassigned.len(), 3);
    assert_eq!(
        half_reassigned[0].text,
        "*(uint64_t*)(rsp - 0x88) = v35;"
    );
    assert_eq!(
        half_reassigned[1].text,
        "uint64_t v40 = f(v34, *(uint64_t*)(rsp - 0x88));"
    );

    // A two-word pair on arm64 `sp` slots behaves the same.
    let mut arm = vec![
        line("*(uint64_t*)(sp - 0x90) = v34;", 1),
        line("*(uint64_t *)(sp - 0x88) = v35;", 2),
        line("uint64_t v40 = f(*(uint64_t*)(sp - 0x90), *(uint64_t *)(sp - 0x88));", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 3);
    assert_eq!(arm.len(), 1);
    assert_eq!(arm[0].text, "uint64_t v40 = f(v34, v35);");
}

#[test]
fn single_store_dominates_nested_blocks_below_its_depth() {
    // A store at the top of the function body (depth 1) is read inside a
    // `while (true)` loop and a nested `if` at depth 3.
    let mut lines = vec![
        line("void buildPanel() {", 1),
        line("    *(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("    while (true) {", 3),
        line("        if (v2 != 0) {", 4),
        line(
            "            uint64_t v30 = objc_msgSend(*(uint64_t*)(rsp - 0x48), \"addRowWithViews:\", v29);",
            5,
        ),
        line("        }", 6),
        line("        v3 = *(uint64_t*)(rsp - 0x48);", 7),
        line("    }", 8),
        line("}", 9),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 3);
    assert_eq!(lines.len(), 8);
    assert_eq!(lines[0].text, "void buildPanel() {");
    assert_eq!(lines[1].text, "    while (true) {");
    assert_eq!(lines[2].text, "        if (v2 != 0) {");
    assert_eq!(
        lines[3].text,
        "            uint64_t v30 = objc_msgSend(v11, \"addRowWithViews:\", v29);"
    );
    assert_eq!(lines[5].text, "        v3 = v11;");

    // The arm64 `sp` slot behaves the same across depths.
    let mut arm = vec![
        line("void buildPanel() {", 1),
        line("    *(uint64_t*)(sp - 0x50) = v7;", 2),
        line("    while (true) {", 3),
        line("        if (v2 != 0) {", 4),
        line("            uint64_t v8 = *(uint64_t*)(sp - 0x50);", 5),
        line("        }", 6),
        line("    }", 7),
        line("}", 8),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 2);
    assert_eq!(arm.len(), 7);
    assert_eq!(arm[3].text, "            uint64_t v8 = v7;");

    // A line that reads the slot without assigning it is not a second
    // write and does not defeat the single-store alias.
    let mut mentioned = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("while (v4 != *(uint64_t*)(rsp - 0x48)) {", 2),
        line("    uint64_t v5 = *(uint64_t*)(rsp - 0x48);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut mentioned), 3);
    assert_eq!(mentioned.len(), 3);
    assert_eq!(mentioned[0].text, "while (v4 != v11) {");
    assert_eq!(mentioned[1].text, "    uint64_t v5 = v11;");

    // An equality comparison against the slot is a read, not an assignment.
    let mut compared = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("if (*(uint64_t*)(rsp - 0x48) == v4) {", 2),
        line("    uint64_t v5 = *(uint64_t*)(rsp - 0x48);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut compared), 3);
    assert_eq!(compared.len(), 3);
    assert_eq!(compared[0].text, "if (v11 == v4) {");
    assert_eq!(compared[1].text, "    uint64_t v5 = v11;");

    // A store inside a branch dominates a read nested deeper in the same
    // branch; a read after the branch stays unaliased.
    let mut nested_branch = vec![
        line("if (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("    while (v2 != 0) {", 3),
        line("        uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 4),
        line("    }", 5),
        line("}", 6),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x48);", 7),
    ];
    assert_eq!(rewrite_spill_reads(&mut nested_branch), 1);
    assert_eq!(nested_branch[3].text, "        uint64_t v3 = v11;");
    assert_eq!(
        nested_branch[6].text,
        "uint64_t v4 = *(uint64_t*)(rsp - 0x48);"
    );

    // A read in a sibling branch at the same depth is not dominated, and
    // the store stays because the sibling branch still names the slot.
    let mut sibling = vec![
        line("if (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("} else {", 3),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut sibling), 0);
    assert_eq!(
        sibling[3].text,
        "    uint64_t v3 = *(uint64_t*)(rsp - 0x48);"
    );
}

#[test]
fn jump_before_store_and_writes_between_keep_nested_reads() {
    // A jump label or goto before the single store could jump past it.
    let mut label_before = vec![
        line("L_1:", 1),
        line("*(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("while (true) {", 3),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut label_before), 0);
    assert_eq!(
        label_before[3].text,
        "    uint64_t v3 = *(uint64_t*)(rsp - 0x48);"
    );

    let mut goto_before = vec![
        line("if (v1 != 0) { goto L_1; }", 1),
        line("*(uint64_t*)(rsp - 0x48) = v11;", 2),
        line("while (true) {", 3),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut goto_before), 0);

    // A one-line conditional store nested between the store and the read
    // is a second write even though it is not a standalone store line.
    let mut one_line_write = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("while (true) {", 2),
        line("    if (v2 != 0) { *(uint64_t*)(rsp - 0x48) = v9; }", 3),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut one_line_write), 0);

    // A return inside a nested block that closes before the read only exits
    // on its branch; the fallthrough read still uses the dominating store,
    // and the store is then dead and dropped.
    let mut returned = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("while (true) {", 2),
        line("    if (v2 != 0) {", 3),
        line("        return v9;", 4),
        line("    }", 5),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 6),
        line("}", 7),
    ];
    assert_eq!(rewrite_spill_reads(&mut returned), 2);
    assert_eq!(returned.len(), 6);
    assert_eq!(returned[4].text, "    uint64_t v3 = v11;");
}

#[test]
fn entry_prologue_callee_save_stores_are_dropped_with_origins_kept() {
    // AArch64 prologue save of a callee-saved register in the entry block
    // before the first statement: dropped, its origin carried onto the next
    // kept line. Two dropped lines with distinct origins both survive.
    let mut origins = OriginTable::new();
    let mut arm = vec![
        line_with(&mut origins, "func buildPanel() {", 10),
        line_with(&mut origins, "    var v117, v118: UInt64", 11),
        line_with(&mut origins, "    *(uint64_t*)(sp - 0x70) = x20;", 12),
        line_with(&mut origins, "    (sp - 0x68).pointee = x19", 13),
        line_with(&mut origins, "    let v1 = Swift.getObjectType(self)", 14),
        line_with(&mut origins, "}", 15),
    ];
    let first = origins.single(12);
    let second = origins.single(13);
    assert_ne!(first, second);
    assert_eq!(rewrite_spill_reads(&mut arm), 2);
    assert_eq!(
        arm.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    var v117, v118: UInt64",
            "    let v1 = Swift.getObjectType(self)",
            "}",
        ]
    );
    // Both dropped origins survive as tokens of the next kept line.
    let origins: Vec<u32> = arm[2].tokens.iter().map(|token| token.origin).collect();
    assert!(origins.contains(&first), "{origins:?}");
    assert!(origins.contains(&second), "{origins:?}");
}

/// A line whose token origin comes from a shared table, so different lines
/// can carry distinct origin ids.
fn line_with(origins: &mut OriginTable, text: &str, origin: u32) -> SourceLine {
    let id = origins.single(origin);
    let mut source = line(text, origin);
    source.tokens[0].origin = id;
    source
}

#[test]
fn arm64_vector_register_entry_saves_are_dropped_inside_a_header_only() {
    // The AArch64 SIMD callee-saved roots `v8`..`v15` print as `vN`. At the
    // start of a function body on `sp` slots they are prologue saves, not
    // locals even though later locals reuse the same names.
    let mut arm = vec![
        line("func buildPanel() {", 1),
        line("    var v117, v118: UInt64", 2),
        line("    (sp - 0x70).pointee = v9", 3),
        line("    (sp - 0x68).pointee = v8", 4),
        line("    let v1 = Swift.getObjectType(self)", 5),
        line("    let v8 = v7", 6),
        line("    let v9 = self.modeControl", 7),
        line("}", 8),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 2);
    assert_eq!(
        arm.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    var v117, v118: UInt64",
            "    let v1 = Swift.getObjectType(self)",
            "    let v8 = v7",
            "    let v9 = self.modeControl",
            "}",
        ]
    );
    // A later local store to the same slot still aliases its read; both the
    // prologue save and the dead local store are dropped.
    let mut with_read = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = v9", 2),
        line("    let v8 = v7", 3),
        line("    *(uint64_t*)(sp - 0x70) = v8;", 4),
        line("    let v10 = *(uint64_t*)(sp - 0x70);", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut with_read), 3);
    // The `v9` prologue save is gone; the local `v8` store aliases v10 and
    // is dropped once nothing reads the slot.
    assert_eq!(
        with_read.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v8 = v7",
            "    let v10 = v8;",
            "}",
        ]
    );

    // Without a header, `v9` on an `sp` slot is a plain local: existing
    // table-driven alias tests rely on it and it is not dropped as a save.
    let mut no_header = vec![
        line("*(uint64_t*)(sp - 0x70) = v9;", 1),
        line("uint64_t v10 = *(uint64_t*)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut no_header), 2);
    assert_eq!(no_header.len(), 1);
    assert_eq!(no_header[0].text, "uint64_t v10 = v9;");
    // On an `rsp` slot inside a header, a `v8` store is still a plain local.
    let mut rsp_local = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    *(uint64_t*)(rsp - 0x20) = v8;", 2),
        line("    uint64_t v9 = *(uint64_t*)(rsp - 0x20);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut rsp_local), 2);
    assert_eq!(rsp_local.len(), 3);
    assert_eq!(rsp_local[1].text, "    uint64_t v9 = v8;");
}

#[test]
fn prologue_save_detection_covers_x64_and_spacing_and_stops_at_the_first_statement() {
    // x86_64 `*(uint64_t*)(rsp - 0x20) = rbx` and the `.pointee` form.
    let mut x64 = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    *(uint64_t*)(rsp - 0x20) = rbx;", 2),
        line("    *(uint64_t *)(rsp - 0x18) = r12;", 3),
        line("    uint64_t v1 = add(rdi, 1);", 4),
        line("    *(uint64_t*)(rsp - 0x10) = r13;", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut x64), 3);
    assert_eq!(
        x64.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "uint64_t sub_1000(uint64_t rdi) {",
            "    uint64_t v1 = add(rdi, 1);",
            "}"
        ]
    );

    // An initialized declaration (`let v7 = ...`) is already a statement:
    // a register store after it is not an entry save, and it is not dropped
    // as a prologue save: a later read still aliases to its stored value.
    let mut after_let = vec![
        line("func buildPanel() {", 1),
        line("    let v7 = NSGridView.self", 2),
        line("    (sp - 0x70).pointee = x20", 3),
        line("    let v8 = (sp - 0x70).pointee", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut after_let), 2);
    assert_eq!(
        after_let
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v7 = NSGridView.self",
            "    let v8 = x20",
            "}",
        ]
    );

    // No function header: the top-level table is the entry scope. Both
    // stores are pure and never read, so both are dropped as dead; the
    // entry save before any statement is a prologue save.
    let mut bare = vec![
        line("(sp - 0x50).pointee = x22", 1),
        line("let v1 = Self.run()", 2),
        line("(sp - 0x48).pointee = x23", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut bare), 2);
    assert_eq!(
        bare.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec!["let v1 = Self.run()"]
    );

    // A non-callee-saved register (`x0`) or a non-register value at entry is
    // not a prologue save; pure stores nothing reads are dropped as dead.
    let mut others = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x0", 2),
        line("    (sp - 0x68).pointee = v9", 3),
        line("    *(uint64_t*)(sp - 0x60) = (uint64_t)0x1000", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut others), 3);
    assert_eq!(
        others.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec!["func buildPanel() {", "}"]
    );
}

#[test]
fn dropped_prologue_save_leaves_no_slot_for_alias_and_keeps_later_read() {
    // The only store of the slot was the dropped self-register save: a later
    // read of that slot resolves to the register (the `x20` save is dropped,
    // the read is the register's entry value).
    let mut read_only = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x20", 2),
        line("    let v9 = (sp - 0x70).pointee", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut read_only), 2);
    assert_eq!(
        read_only.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec!["func buildPanel() {", "    let v9 = x20", "}"]
    );

    // A dropped non-self callee-saved save leaves no stored local: the read
    // stays as printed.
    let mut other_save = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x22", 2),
        line("    let v9 = (sp - 0x70).pointee", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut other_save), 1);
    assert_eq!(
        other_save.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v9 = (sp - 0x70).pointee",
            "}",
        ]
    );

    // A local store later in the same slot still aliases its read; the
    // prologue save and the dead local store are both dropped.
    let mut later_store = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x20", 2),
        line("    let v9 = self.modeControl", 3),
        line("    *(uint64_t*)(sp - 0x70) = v9;", 4),
        line("    let v10 = *(uint64_t*)(sp - 0x70);", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut later_store), 3);
    assert_eq!(
        later_store.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v9 = self.modeControl",
            "    let v10 = v9;",
            "}",
        ]
    );

    // An entry-block spill read (`let v2 = (sp - 0x70).pointee`) is not a
    // store: it is kept and does not carry the dropped origin twice.
    let mut origins = OriginTable::new();
    let mut read_then_save = vec![
        line_with(&mut origins, "func buildPanel() {", 1),
        line_with(&mut origins, "    *(uint64_t*)(sp - 0x70) = x22;", 2),
        line_with(&mut origins, "    uint64_t v2 = *(uint64_t*)(sp - 0x70);", 3),
    ];
    let dropped = origins.single(2);
    assert_eq!(rewrite_spill_reads(&mut read_then_save), 1);
    assert_eq!(
        read_then_save[1].text,
        "    uint64_t v2 = *(uint64_t*)(sp - 0x70);"
    );
    assert!(
        read_then_save[1]
            .tokens
            .iter()
            .any(|token| token.origin == dropped)
    );
}

#[test]
fn chained_slot_stores_register_every_target() {
    // `A = B = v5`: both slots hold v5, and the inner target on the chain
    // line is never rewritten by an earlier store of that slot.
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x38) = v1;", 1),
        line(
            "*(uint64_t*)(rsp - 0xa8) = *(uint64_t*)(rsp - 0x38) = v5;",
            2,
        ),
        line("uint64_t v6 = *(uint64_t*)(rsp - 0x38);", 3),
        line("uint64_t v7 = *(uint64_t*)(rsp - 0xa8);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 4);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "uint64_t v6 = v5;");
    assert_eq!(lines[1].text, "uint64_t v7 = v5;");

    // A later store to one target only changes that target's reads; all
    // stores are then write-only and dropped.
    let mut split = vec![
        line(
            "*(uint64_t*)(rsp - 0xa8) = *(uint64_t*)(rsp - 0x38) = v5;",
            1,
        ),
        line("*(uint64_t*)(rsp - 0x38) = v9;", 2),
        line("uint64_t v6 = *(uint64_t*)(rsp - 0xa8);", 3),
        line("uint64_t v7 = *(uint64_t*)(rsp - 0x38);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut split), 4);
    assert_eq!(split.len(), 2);
    assert_eq!(split[0].text, "uint64_t v6 = v5;");
    assert_eq!(split[1].text, "uint64_t v7 = v9;");

    // A chained one-line conditional store is an intervening write.
    let mut conditional_chain = vec![
        line("*(uint64_t*)(rsp - 0x38) = v1;", 1),
        line(
            "if (v2 != 0) { *(uint64_t*)(rsp - 0xa8) = *(uint64_t*)(rsp - 0x38) = v9; }",
            2,
        ),
        line("uint64_t v6 = *(uint64_t*)(rsp - 0x38);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut conditional_chain), 0);
}

#[test]
fn uint128_slot_stores_alias_and_neighbouring_words_do_not_overlap() {
    // A 128-bit value spilled to `sp - 0xb0` and reloaded.
    let mut lines = vec![
        line("uint128_t v13 = *(uint128_t*)&g_10002000;", 1),
        line("*(uint128_t*)(sp - 0xb0) = v13;", 2),
        line("*(uint128_t*)(v71 + 2) = *(uint128_t*)(sp - 0xb0);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 2);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "uint128_t v13 = *(uint128_t*)&g_10002000;");
    assert_eq!(lines[1].text, "*(uint128_t*)(v71 + 2) = v13;");

    // The same read inside a branch is dominated.
    let mut nested = vec![
        line("*(uint128_t*)(sp - 0xb0) = v13;", 1),
        line("if (v2 != 0) {", 2),
        line("    *(uint128_t*)(v71 + 2) = *(uint128_t*)(sp - 0xb0);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut nested), 2);
    assert_eq!(nested.len(), 3);
    assert_eq!(nested[1].text, "    *(uint128_t*)(v71 + 2) = v13;");

    // The adjacent 64-bit word `sp - 0xa0` does not overlap the 16-byte
    // slot; a 64-bit write at `sp - 0xb0` does and blocks the alias.
    let mut adjacent = vec![
        line("*(uint128_t*)(sp - 0xb0) = v13;", 1),
        line("*(uint64_t*)(sp - 0xa0) = v9;", 2),
        line("uint128_t v14 = *(uint128_t*)(sp - 0xb0);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut adjacent), 3);
    assert_eq!(adjacent.len(), 1);
    assert_eq!(adjacent[0].text, "uint128_t v14 = v13;");

    let mut overlapping = vec![
        line("*(uint128_t*)(sp - 0xb0) = v13;", 1),
        line("*(uint64_t*)(sp - 0xb0) = v9;", 2),
        line("uint128_t v14 = *(uint128_t*)(sp - 0xb0);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut overlapping), 0);
    assert_eq!(
        overlapping[2].text,
        "uint128_t v14 = *(uint128_t*)(sp - 0xb0);"
    );

    // A 64-bit read of a 16-byte store (width mismatch) is not aliased.
    let mut width_mismatch = vec![
        line("*(uint128_t*)(sp - 0xb0) = v13;", 1),
        line("uint64_t v14 = *(uint64_t*)(sp - 0xb0);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut width_mismatch), 0);

    // A 128-bit chained store registers the inner target as well.
    let mut chained = vec![
        line(
            "*(uint128_t*)(sp - 0x80) = *(uint128_t*)(sp - 0x70) = v7;",
            1,
        ),
        line("uint128_t v8 = *(uint128_t*)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut chained), 2);
    assert_eq!(chained.len(), 1);
    assert_eq!(chained[0].text, "uint128_t v8 = v7;");
}

#[test]
fn entry_register_and_cast_stores_alias_their_reads() {
    // A parameter register store reaches its read; Swift renders the
    // register as the parameter name later.
    let mut arm = vec![
        line("*(uint64_t*)(sp - 0xb8) = x0;", 1),
        line("uint64_t v11 = *(uint64_t*)(sp - 0xb8);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 2);
    assert_eq!(arm.len(), 1);
    assert_eq!(arm[0].text, "uint64_t v11 = x0;");

    let mut x64 = vec![
        line("*(uint64_t *)(rsp - 0x38) = rdi;", 1),
        line("v9->field_18 = *(uint64_t*)(rsp - 0x38);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut x64), 2);
    assert_eq!(x64.len(), 1);
    assert_eq!(x64[0].text, "v9->field_18 = rdi;");

    // An unmapped entry register is still its entry value.
    let mut unmapped = vec![
        line("*(uint64_t*)(rsp - 0x50) = rsi;", 1),
        line("uint64_t v10 = *(uint64_t*)(rsp - 0x50);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut unmapped), 2);
    assert_eq!(unmapped.len(), 1);
    assert_eq!(unmapped[0].text, "uint64_t v10 = rsi;");

    // A width-matching cast of a local is kept as written; reassigning the
    // local still defeats the alias.
    let mut cast = vec![
        line("*(uint64_t*)(sp - 0x68) = (uint64_t)v10;", 1),
        line("uint64_t v15 = *(uint64_t*)(sp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut cast), 2);
    assert_eq!(cast.len(), 1);
    assert_eq!(cast[0].text, "uint64_t v15 = (uint64_t)v10;");

    let mut cast_reassigned = vec![
        line("*(uint64_t*)(sp - 0x68) = (uint64_t)v10;", 1),
        line("uint64_t v15 = *(uint64_t*)(sp - 0x68);", 2),
        line("v10 = v11;", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut cast_reassigned), 0);

    // A cast of another width is not the slot's value.
    let mut wrong_cast = vec![
        line("*(uint64_t*)(sp - 0x68) = (uint32_t)v10;", 1),
        line("uint64_t v15 = *(uint64_t*)(sp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut wrong_cast), 0);
}

#[test]
fn dropped_self_register_save_resolves_c_register_reads() {
    // `x20` (AArch64 self) and `r13` (x86_64 self) entry saves are dropped,
    // and reads of their slots resolve to the register instead of an
    // unknown slot; the Swift rewrite maps the register to `self`.
    let mut arm = vec![
        line("func buildPanel() {", 1),
        line("    *(uint64_t*)(sp - 0x70) = x20;", 2),
        line("    uint64_t v9 = *(uint64_t*)(sp - 0x70);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 2);
    assert_eq!(
        arm.iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec!["func buildPanel() {", "    uint64_t v9 = x20;", "}"]
    );

    let mut x64 = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    *(uint64_t*)(rsp - 0x50) = r13;", 2),
        line("    uint64_t v20 = *(uint64_t*)(rsp - 0x50);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut x64), 2);
    assert_eq!(
        x64.iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "uint64_t sub_1000(uint64_t rdi) {",
            "    uint64_t v20 = r13;",
            "}"
        ]
    );

    // A non-self callee-saved save stays ambiguous: its slot read is left
    // as printed, while the save line is still dropped.
    let mut other = vec![
        line("func buildPanel() {", 1),
        line("    *(uint64_t*)(sp - 0x68) = x19;", 2),
        line("    uint64_t v10 = *(uint64_t*)(sp - 0x68);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut other), 1);
    assert_eq!(other[1].text, "    uint64_t v10 = *(uint64_t*)(sp - 0x68);");
}

#[test]
fn multi_write_dominance_crosses_branches_and_loops_but_not_loop_writes() {
    // A slot written twice: reads before the second store resolve to the
    // first, even inside nested branches after a loop that does not write
    // the slot; reads after the second store resolve to the second.
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x40) = v28;", 1),
        line("while (true) {", 2),
        line("    if (v33 == 0xa) { break; }", 3),
        line("}", 4),
        line("if (v2 != 0) {", 5),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x40);", 6),
        line("} else {", 7),
        line("    uint64_t v4 = *(uint64_t*)(rsp - 0x40);", 8),
        line("}", 9),
        line("*(uint64_t*)(rsp - 0x40) = v187;", 10),
        line("uint64_t v5 = *(uint64_t*)(rsp - 0x40);", 11),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 5);
    assert_eq!(lines.len(), 9);
    assert_eq!(lines[0].text, "while (true) {");
    assert_eq!(lines[4].text, "    uint64_t v3 = v28;");
    assert_eq!(lines[6].text, "    uint64_t v4 = v28;");
    assert_eq!(lines[8].text, "uint64_t v5 = v187;");

    // Store before an if, read inside both branches.
    let mut both = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("if (v2 != 0) {", 2),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 3),
        line("} else {", 4),
        line("    uint64_t v4 = *(uint64_t*)(rsp - 0x48);", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut both), 3);
    assert_eq!(both.len(), 5);
    assert_eq!(both[1].text, "    uint64_t v3 = v11;");
    assert_eq!(both[3].text, "    uint64_t v4 = v11;");

    // A loop that writes the slot after the read defeats a store before the
    // loop: the next iteration can observe the loop's write.
    let mut back_edge = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("while (v2 != 0) {", 2),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        line("    *(uint64_t*)(rsp - 0x68) = v9;", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut back_edge), 0);

    // A read in a loop header sees the loop's body write on later
    // iterations.
    let mut header = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("while (*(uint64_t*)(rsp - 0x68) != 0) {", 2),
        line("    *(uint64_t*)(rsp - 0x68) = v9;", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut header), 0);
    assert_eq!(header[1].text, "while (*(uint64_t*)(rsp - 0x68) != 0) {");

    // Without a loop write the header read and a body read alias.
    let mut clean = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("while (*(uint64_t*)(rsp - 0x68) != 0) {", 2),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut clean), 3);
    assert_eq!(clean.len(), 3);
    assert_eq!(clean[0].text, "while (v1 != 0) {");
    assert_eq!(clean[1].text, "    uint64_t v3 = v1;");
}

#[test]
fn dominating_store_does_not_fall_back_past_a_conditional_or_computed_store() {
    // Latest store is brace-less conditional: older store is not used.
    let mut conditional = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0)", 2),
        line("*(uint64_t*)(rsp - 0x68) = v9;", 3),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut conditional), 0);

    // Latest store has a computed value: no fallback to the older local.
    // The older store is overwritten before any read and dropped as dead.
    let mut computed = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x70) = *(uint64_t*)(rsp - 0x60);", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x70);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut computed), 1);
    assert_eq!(computed.len(), 2);
    assert_eq!(
        computed[0].text,
        "*(uint64_t*)(rsp - 0x70) = *(uint64_t*)(rsp - 0x60);"
    );
    assert_eq!(computed[1].text, "uint64_t v3 = *(uint64_t*)(rsp - 0x70);");

    // A store inside a branch dominates a nested read in the same branch,
    // while a read in a later sibling branch is not dominated.
    let mut nested = vec![
        line("if (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("    if (v3 != 0) {", 3),
        line("        uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 4),
        line("    }", 5),
        line("}", 6),
        line("if (v5 != 0) {", 7),
        line("    uint64_t v6 = *(uint64_t*)(rsp - 0x68);", 8),
        line("}", 9),
    ];
    assert_eq!(rewrite_spill_reads(&mut nested), 1);
    assert_eq!(nested[3].text, "        uint64_t v4 = v2;");
    assert_eq!(
        nested[7].text,
        "    uint64_t v6 = *(uint64_t*)(rsp - 0x68);"
    );

    // A store in an `if` branch does not dominate a read in the `else if`
    // condition (evaluated in the enclosing block after the branch).
    let mut else_if = vec![
        line("if (v1 != 0) {", 1),
        line("    *(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("} else if (*(uint64_t*)(rsp - 0x68) != 0) {", 3),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut else_if), 0);
}

#[test]
fn named_frame_slot_entry_saves_are_dropped_and_later_stores_kept() {
    // AArch64 event handler: entry saves to named frame slots with SIMD
    // register roots (`v8`..`v15`) are prologue saves inside a header.
    let mut arm = vec![
        line(
            "// assumes: aapcs64 at 9 calls; saves of x22, x21, x20, x19, x29, x30 not shown",
            1,
        ),
        line("uint64_t FixtureApp_Grid_scrollWheel(uint64_t x0) {", 2),
        line("    uint64_t local_40, local_38;", 3),
        line("    extern uint64_t direct_field_offset;", 4),
        line("    uint64_t v19;", 5),
        line("    uint128_t v8;", 6),
        line("    local_40 = v9;", 7),
        line("    local_38 = v8;", 8),
        line("    if (v1 < 2) return;", 9),
        line("    uint64_t v9 = x20->field;", 10),
        line("}", 11),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 2);
    assert_eq!(
        arm.iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "// assumes: aapcs64 at 9 calls; saves of x22, x21, x20, x19, x29, x30 not shown",
            "uint64_t FixtureApp_Grid_scrollWheel(uint64_t x0) {",
            "    uint64_t local_40, local_38;",
            "    extern uint64_t direct_field_offset;",
            "    uint64_t v19;",
            "    uint128_t v8;",
            "    if (v1 < 2) return;",
            "    uint64_t v9 = x20->field;",
            "}",
        ]
    );

    // Callee-saved GPR saves to named frame slots keep their origins on the
    // next kept line; `var_<hex>` and split-width `local_<hex>_<bits>` and
    // `local_res<hex>` names are frame slots too.
    let mut origins = OriginTable::new();
    let mut gpr = vec![
        line_with(&mut origins, "uint64_t sub_1000(uint64_t rdi) {", 1),
        line_with(&mut origins, "    uint64_t local_40, local_38;", 2),
        line_with(&mut origins, "    local_40 = x22;", 3),
        line_with(&mut origins, "    local_38 = x21;", 4),
        line_with(&mut origins, "    uint64_t v1 = add(rdi, 1);", 5),
        line_with(&mut origins, "}", 6),
    ];
    let first = origins.single(3);
    let second = origins.single(4);
    assert_eq!(rewrite_spill_reads(&mut gpr), 2);
    assert_eq!(
        gpr.iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "uint64_t sub_1000(uint64_t rdi) {",
            "    uint64_t local_40, local_38;",
            "    uint64_t v1 = add(rdi, 1);",
            "}"
        ]
    );
    let tokens: Vec<u32> = gpr[2].tokens.iter().map(|token| token.origin).collect();
    assert!(tokens.contains(&first), "{tokens:?}");
    assert!(tokens.contains(&second), "{tokens:?}");

    let mut other_names = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    uint64_t var_20, local_40_64, local_res8;", 2),
        line("    var_20 = rbx;", 3),
        line("    local_40_64 = r12;", 4),
        line("    local_res8 = r13;", 5),
        line("    uint64_t v1 = add(rdi, 1);", 6),
        line("}", 7),
    ];
    assert_eq!(rewrite_spill_reads(&mut other_names), 3);
    assert_eq!(
        other_names
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "uint64_t sub_1000(uint64_t rdi) {",
            "    uint64_t var_20, local_40_64, local_res8;",
            "    uint64_t v1 = add(rdi, 1);",
            "}"
        ]
    );

    // A constant, a non-saved register, and any store after the first
    // statement are kept, even to a frame-slot name.
    let mut constant = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    uint64_t local_40;", 2),
        line("    local_40 = 5;", 3),
        line("    local_40 = x22;", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut constant), 0);

    let mut later = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    uint64_t local_40;", 2),
        line("    uint64_t v1 = add(rdi, 1);", 3),
        line("    local_40 = x22;", 4),
        line("    local_40 = v9;", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut later), 0);

    // Without a printed header, `v8`..`v15` are ordinary locals and are not
    // dropped; a headerless callee-saved GPR store still is a save.
    let mut headerless_vector = vec![line("local_40 = v9;", 1), line("let v1 = run();", 2)];
    assert_eq!(rewrite_spill_reads(&mut headerless_vector), 0);

    let mut headerless_gpr = vec![line("local_40 = x22;", 1), line("let v1 = run();", 2)];
    assert_eq!(rewrite_spill_reads(&mut headerless_gpr), 1);
    assert_eq!(
        headerless_gpr
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec!["let v1 = run();"]
    );
}

#[test]
fn returns_and_loop_reads_follow_block_dominance() {
    // A one-line conditional return (with or without braces) only exits on
    // its branch; reads after it keep the dominating store, which is then
    // dead and dropped.
    for guard in ["if (v2 == 0) { return; }", "if (v2 == 0) return;"] {
        let mut lines = vec![
            line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
            line(guard, 2),
            line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        ];
        assert_eq!(rewrite_spill_reads(&mut lines), 2, "guard {guard}");
        assert_eq!(lines.len(), 2, "guard {guard}");
        assert_eq!(lines[0].text, guard, "guard {guard}");
        assert_eq!(lines[1].text, "uint64_t v3 = v1;", "guard {guard}");
    }

    // A bare return in a nested block that closes before the read does not
    // block; a bare return at the read's own depth does.
    let mut nested = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 == 0) {", 2),
        line("    return v9;", 3),
        line("}", 4),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut nested), 2);
    assert_eq!(nested.len(), 4);
    assert_eq!(nested[3].text, "uint64_t v3 = v1;");

    let mut same_depth = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("return v9;", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut same_depth), 0);
    assert_eq!(
        same_depth[2].text,
        "uint64_t v3 = *(uint64_t*)(rsp - 0x68);"
    );

    // A read inside a loop is dominated by a store before the loop when the
    // loop body never writes the slot; the store is then dead and dropped.
    let mut loop_read = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("while (v2 != 0) {", 2),
        line("    if (v3 != 0) {", 3),
        line("        uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 4),
        line("    }", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut loop_read), 2);
    assert_eq!(loop_read.len(), 5);
    assert_eq!(loop_read[2].text, "        uint64_t v4 = v1;");
}

#[test]
fn safe_expression_slot_stores_alias_with_reassignment_and_call_guards() {
    // A side-effect-free arithmetic expression with nested parentheses and
    // hex constants is parenthesized when substituted so precedence holds.
    let mut arithmetic = vec![
        line(
            "*(uint64_t*)(rsp - 0x40) = rsp - 0xb8 - ((v2 + 0xf) & 0xfffffffffffffff0);",
            1,
        ),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x40);", 2),
        line(
            "uint64_t v4 = *(uint64_t*)(*(uint64_t*)(rsp - 0x40) + 8);",
            3,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut arithmetic), 3);
    assert_eq!(arithmetic.len(), 2);
    assert_eq!(
        arithmetic[0].text,
        "uint64_t v3 = (rsp - 0xb8 - ((v2 + 0xf) & 0xfffffffffffffff0));"
    );
    assert_eq!(
        arithmetic[1].text,
        "uint64_t v4 = *(uint64_t*)((rsp - 0xb8 - ((v2 + 0xf) & 0xfffffffffffffff0)) + 8);"
    );

    // A dereference of pointer arithmetic (`(v1 - 8).pointee`) is kept as
    // written and substitutes without extra parentheses.
    let mut deref = vec![
        line("*(uint64_t*)(sp - 0xa0) = *(uint64_t*)(v1 - 8);", 1),
        line("uint64_t v4 = *(uint64_t*)(sp - 0xa0);", 2),
        line(
            "uint64_t v5 = *(uint64_t*)(*(uint64_t*)(sp - 0xa0) + 8);",
            3,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut deref), 3);
    assert_eq!(deref.len(), 2);
    assert_eq!(deref[0].text, "uint64_t v4 = *(uint64_t*)(v1 - 8);");
    assert_eq!(
        deref[1].text,
        "uint64_t v5 = *(uint64_t*)(*(uint64_t*)(v1 - 8) + 8);"
    );

    // Nested parentheses and a conditional expression; a bare conditional
    // is wrapped so it stays one operand.
    let mut ternary = vec![
        line(
            "*(uint64_t*)(rsp - 0x68) = ((v1 != 0) ? (v2 + 1) : (v3 - 2));",
            1,
        ),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut ternary), 2);
    assert_eq!(ternary.len(), 1);
    assert_eq!(
        ternary[0].text,
        "uint64_t v4 = ((v1 != 0) ? (v2 + 1) : (v3 - 2));"
    );

    let mut ternary_bare = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1 ? v2 : v3;", 1),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut ternary_bare), 2);
    assert_eq!(ternary_bare.len(), 1);
    assert_eq!(ternary_bare[0].text, "uint64_t v4 = (v1 ? v2 : v3);");

    // A hex constant and a width-matching cast of an expression.
    let mut constant = vec![
        line("*(uint64_t*)(rsp - 0x68) = 0x10002000;", 1),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut constant), 2);
    assert_eq!(constant.len(), 1);
    assert_eq!(constant[0].text, "uint64_t v4 = 0x10002000;");

    let mut cast_expr = vec![
        line("*(uint64_t*)(rsp - 0x68) = (uint64_t)(v1 + 4);", 1),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut cast_expr), 2);
    assert_eq!(cast_expr.len(), 1);
    assert_eq!(cast_expr[0].text, "uint64_t v4 = (uint64_t)(v1 + 4);");

    // A call result is not side-effect-free and stays unaliased.
    let mut call = vec![
        line("*(uint64_t*)(rsp - 0x38) = _Block_copy(rsp - 0xb8);", 1),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x38);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut call), 0);

    // Reassigning any local mentioned by the expression defeats the alias.
    let mut reassigned = vec![
        line("*(uint64_t*)(rsp - 0x40) = rsp - 0xb8 - v2;", 1),
        line("v2 = v5;", 2),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x40);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut reassigned), 0);

    // Assignments, address-of and stack-slot dereferences are rejected.
    let mut assignment = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1 = v2;", 1),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut assignment), 0);

    let mut address_of = vec![
        line("*(uint64_t*)(rsp - 0x68) = (uint64_t)&g_1000;", 1),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut address_of), 0);

    let mut slot_deref = vec![
        line(
            "*(uint64_t*)(rsp - 0x40) = *(uint64_t*)(rsp - 0x40) + 1;",
            1,
        ),
        line("uint64_t v4 = *(uint64_t*)(rsp - 0x40);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut slot_deref), 0);
}

#[test]
fn dead_pure_slot_stores_are_dropped_and_mentions_protect_reads() {
    // A pure store whose slot is never mentioned again is dead and dropped.
    let mut write_only = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("v9 = 2;", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut write_only), 1);
    assert_eq!(write_only.len(), 1);
    assert_eq!(write_only[0].text, "v9 = 2;");

    // A store followed by a read the alias pass cannot rewrite (a jump
    // boundary) stays: the read still names the slot.
    let mut read_later = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("L_1:", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut read_later), 0);

    // A slot passed as a plain address (a call argument, pointer
    // arithmetic, a set operation) is read: the store stays.
    let mut call_arg = vec![
        line("*(uint64_t*)(rsp - 0x90) = v1;", 1),
        line("foo(rsp - 0x90);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut call_arg), 0);

    let mut pointer_arithmetic = vec![
        line("*(uint64_t*)(sp - 0xa8) = v1;", 1),
        line("let p = (sp - 0xa8) + 8;", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut pointer_arithmetic), 0);

    let mut set_operation = vec![
        line("*(uint64_t*)(rsp - 0x88) = v2;", 1),
        line("SetAlgebra(rsp - 0x88, v12, v13, v15, v11);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut set_operation), 0);

    // An overwritten pure store is dead, and a later pure store with no
    // read is dead too.
    let mut overwritten = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("v9 = 3;", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut overwritten), 2);
    assert_eq!(overwritten.len(), 1);
    assert_eq!(overwritten[0].text, "v9 = 3;");

    // The overwritten store is dropped, while the latest store stays when a
    // later call argument reads its slot.
    let mut latest_read = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x68) = v2;", 2),
        line("foo(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut latest_read), 1);
    assert_eq!(latest_read.len(), 2);
    assert_eq!(latest_read[0].text, "*(uint64_t*)(rsp - 0x68) = v2;");
    assert_eq!(latest_read[1].text, "foo(rsp - 0x68);");

    // Call-result right sides are never dropped, even with no read: they
    // may have side effects.
    let mut call_results = vec![
        line(
            "*(uint64_t*)(rsp - 0x58) = Swift.allocObject(v15, 0x30, 7);",
            1,
        ),
        line("*(uint64_t*)(rsp - 0x38) = _Block_copy(rsp - 0xb8);", 2),
        line("v9 = 2;", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut call_results), 0);

    // A stack block literal's fields are built by nearby stores and read
    // through one address mention (`_Block_copy(sp - 0x80)`): the mention
    // protects the whole contiguous object.
    let mut block_literal = vec![
        line("*(uint64_t*)(sp - 0x80) = v3;", 1),
        line("*(uint64_t*)(sp - 0x78) = v4;", 2),
        line("let v5 = _Block_copy(sp - 0x80);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut block_literal), 0);

    // Without a mention, the same stores are dead and dropped.
    let mut unmentioned = vec![
        line("*(uint64_t*)(sp - 0x80) = v3;", 1),
        line("*(uint64_t*)(sp - 0x78) = v4;", 2),
        line("let v5 = v6;", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut unmentioned), 2);
    assert_eq!(unmentioned.len(), 1);
    assert_eq!(unmentioned[0].text, "let v5 = v6;");

    // A brace-less conditional body store is never dropped.
    let mut conditional = vec![
        line("if (v2 != 0)", 1),
        line("*(uint64_t*)(rsp - 0x68) = v1;", 2),
        line("v9 = 2;", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut conditional), 0);

    // A read inside the same loop can observe the store on the next
    // iteration, even when the read precedes the store in the body.
    let mut loop_wrap = vec![
        line("while (v1 != 0) {", 1),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 2),
        line("    *(uint64_t*)(rsp - 0x68) = v9;", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut loop_wrap), 0);

    // The dropped store's origin is carried onto the next kept line.
    let mut origins = OriginTable::new();
    let mut carried = vec![
        line_with(&mut origins, "*(uint64_t*)(rsp - 0x68) = v1;", 2),
        line_with(&mut origins, "let v3 = self.modeControl", 3),
    ];
    let dropped = origins.single(2);
    assert_eq!(rewrite_spill_reads(&mut carried), 1);
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].text, "let v3 = self.modeControl");
    assert!(
        carried[0]
            .tokens
            .iter()
            .any(|token| token.origin == dropped)
    );
}

#[test]
fn pointer_typed_slot_derefs_alias_pointer_width_stores() {
    // `*(uint64_t **)(rsp - 0x60)` reads a stored pointer through the slot
    // at pointer width (8 bytes); the same slot's 8-byte store supplies it.
    let mut lines = vec![
        line("*(uint64_t*)(rsp - 0x60) = v5;", 1),
        line("uint64_t *v25 = *(uint64_t **)(rsp - 0x60);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 2);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "uint64_t *v25 = v5;");

    // A dereference of pointer arithmetic as the stored value substitutes:
    // the `**` read reads the same pointer the slot holds.
    let mut deref = vec![
        line(
            "*(uint64_t*)(rsp - 0x60) = *(uint64_t*)(v1 - 8);",
            1,
        ),
        line("uint64_t *v25 = *(uint64_t **)(rsp - 0x60);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut deref), 2);
    assert_eq!(deref.len(), 1);
    assert_eq!(
        deref[0].text,
        "uint64_t *v25 = *(uint64_t*)(v1 - 8);"
    );

    // Space between the base type and the star (`uint64_t * *`) is the
    // same pointer read.
    let mut spaced = vec![
        line("*(uint64_t*)(sp - 0x68) = v7;", 1),
        line("uint64_t *v9 = *(uint64_t * *)(sp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut spaced), 2);
    assert_eq!(spaced.len(), 1);
    assert_eq!(spaced[0].text, "uint64_t *v9 = v7;");

    // A narrower store does not supply a pointer read (different width); the
    // store stays because the read still names its slot.
    let mut narrower = vec![
        line("*(uint32_t*)(rsp - 0x60) = v5;", 1),
        line("uint64_t *v25 = *(uint64_t **)(rsp - 0x60);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut narrower), 0);
    assert_eq!(narrower.len(), 2);
    assert_eq!(
        narrower[0].text,
        "*(uint32_t*)(rsp - 0x60) = v5;"
    );
    assert_eq!(
        narrower[1].text,
        "uint64_t *v25 = *(uint64_t **)(rsp - 0x60);"
    );

    // A pointer-typed write on a one-line conditional is an intervening
    // write for the same slot's read.
    let mut intervening = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("if (v2 != 0) { *(uint64_t **)(rsp - 0x68) = v9; }", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut intervening), 0);
    assert_eq!(
        intervening[2].text,
        "uint64_t v3 = *(uint64_t*)(rsp - 0x68);"
    );
}

#[test]
fn pointee_spelling_aliases_and_symbol_address_stores_keep_comments() {
    // The source layer's `.pointee` spelling: the store and the read of the
    // same slot alias, including a lane label or a cast around the read.
    let mut pointee = vec![
        line("    (rsp - 0x98).pointee = NSFontWeightMedium", 1),
        line(
            "    let v24 = NSFont.system(fontOfSize: 13.0, weight: /*double*/ (rsp - 0x98).pointee)",
            2,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut pointee), 2);
    assert_eq!(pointee.len(), 1);
    assert_eq!(
        pointee[0].text,
        "    let v24 = NSFont.system(fontOfSize: 13.0, weight: /*double*/ NSFontWeightMedium)"
    );

    // A read inside a cast or a ternary resolves the same way.
    let mut ternary = vec![
        line("    (rsp - 0x98).pointee = v3", 1),
        line(
            "    let v4 = (v1 != 0) ? (uint64_t)(rsp - 0x98).pointee : 0",
            2,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut ternary), 2);
    assert_eq!(ternary.len(), 1);
    assert_eq!(ternary[0].text, "    let v4 = (v1 != 0) ? (uint64_t)v3 : 0");

    // A later `.pointee` store to the same slot is an intervening write: the
    // earlier store no longer supplies the read, and both now-dead stores are
    // dropped.
    let mut rewrite = vec![
        line("    (rsp - 0x98).pointee = v1", 1),
        line("    (rsp - 0x98).pointee = v2", 2),
        line("    let v5 = (rsp - 0x98).pointee", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut rewrite), 3);
    assert_eq!(rewrite.len(), 1);
    assert_eq!(rewrite[0].text, "    let v5 = v2");

    // A `.pointee` store that is never read is pure and dead, dropped with
    // its origins kept.
    let mut origins = OriginTable::new();
    let mut dead = vec![
        line_with(&mut origins, "    (rsp - 0x98).pointee = v3", 2),
        line_with(&mut origins, "    let v4 = self.modeControl", 3),
    ];
    let dropped = origins.single(2);
    assert_eq!(rewrite_spill_reads(&mut dead), 1);
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].text, "    let v4 = self.modeControl");
    assert!(dead[0].tokens.iter().any(|token| token.origin == dropped));

    // A load through a symbol's address (`*(uint64_t*)&Symbol`, with the
    // emitter's import-pointer comment) stores that symbol's value; a read
    // of the slot substitutes the address-dereference expression, which the
    // source layer renders as the symbol itself.
    let mut symbol = vec![
        line(
            "    *(uint64_t*)(rsp - 0x98) = *(uint64_t*)&NSFontWeightMedium /* 0x10002000, import pointer */;",
            1,
        ),
        line(
            "    let v24 = NSFont.system(fontOfSize: 13.0, weight: /*double*/ *(uint64_t*)(rsp - 0x98))",
            2,
        ),
    ];
    assert_eq!(rewrite_spill_reads(&mut symbol), 2);
    assert_eq!(symbol.len(), 1);
    assert_eq!(
        symbol[0].text,
        "    let v24 = NSFont.system(fontOfSize: 13.0, weight: /*double*/ *(uint64_t*)&NSFontWeightMedium)"
    );

    // A mismatched width does not alias: a 32-bit load of a 64-bit slot.
    let mut mismatch = vec![
        line("    *(uint64_t*)(rsp - 0x68) = *(uint64_t*)&symbol", 1),
        line("    uint64_t v3 = *(uint32_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut mismatch), 0);

    // A call result is not a symbol address: the store stays unaliased.
    let mut call = vec![
        line("    *(uint64_t*)(rsp - 0x68) = *(uint64_t*)&f()", 1),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut call), 0);
}
