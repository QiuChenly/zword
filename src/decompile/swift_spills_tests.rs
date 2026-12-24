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

#[test]
fn arm64_sp_slots_alias_like_rsp_slots() {
    // AArch64 spills use `sp - 0xNN`; a single unconditional store aliases
    // its later reads.
    let mut lines = vec![
        line("*(uint64_t*)(sp - 0x70) = v9;", 1),
        line("uint64_t v10 = objc_msgSend(*(uint64_t*)(sp - 0x70), \"description\");", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 1);
    assert_eq!(lines[0].text, "*(uint64_t*)(sp - 0x70) = v9;");
    assert_eq!(
        lines[1].text,
        "uint64_t v10 = objc_msgSend(v9, \"description\");"
    );

    // `*(uint64_t *)` spacing is accepted on both store and read.
    let mut spaced = vec![
        line("*(uint64_t *)(sp - 0x70) = v9;", 1),
        line("uint64_t v10 = *(uint64_t *)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut spaced), 1);
    assert_eq!(spaced[1].text, "uint64_t v10 = v9;");

    // Multi-write sp slots resolve to the nearest preceding store, and a
    // loop-local sp store does not leak past its brace.
    let mut twice = vec![
        line("*(uint64_t*)(sp - 0x70) = v1;", 1),
        line("*(uint64_t*)(sp - 0x70) = v2;", 2),
        line("uint64_t v3 = *(uint64_t*)(sp - 0x70);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut twice), 1);
    assert_eq!(twice[2].text, "uint64_t v3 = v2;");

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
    assert_eq!(rewrite_spill_reads(&mut mixed), 2);
    assert_eq!(mixed[2].text, "uint64_t v3 = v1;");
    assert_eq!(mixed[3].text, "uint64_t v4 = v2;");

    // An sp store never aliases an rsp read when only one base is written.
    let mut rsp_only = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("uint64_t v3 = *(uint64_t*)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut rsp_only), 0);
    assert_eq!(rsp_only[1].text, "uint64_t v3 = *(uint64_t*)(sp - 0x70);");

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
    assert_eq!(rewrite_spill_reads(&mut pair), 1);
    assert_eq!(pair[0].text, "*(uint64_t*)(rsp - 0x90) = v34;");
    assert_eq!(pair[1].text, "*(uint64_t*)(rsp - 0x88) = v35;");
    assert_eq!(
        pair[2].text,
        "uint64_t v40 = String._bridgeToObjectiveC(v34, v35);"
    );

    // The second word reassigned later leaves the pair unaliased as a whole
    // only for that slot: the first word still resolves.
    let mut half_reassigned = vec![
        line("*(uint64_t*)(rsp - 0x90) = v34;", 1),
        line("*(uint64_t*)(rsp - 0x88) = v35;", 2),
        line("uint64_t v40 = f(*(uint64_t*)(rsp - 0x90), *(uint64_t*)(rsp - 0x88));", 3),
        line("v35 = v36;", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut half_reassigned), 1);
    assert_eq!(
        half_reassigned[2].text,
        "uint64_t v40 = f(v34, *(uint64_t*)(rsp - 0x88));"
    );

    // A two-word pair on arm64 `sp` slots behaves the same.
    let mut arm = vec![
        line("*(uint64_t*)(sp - 0x90) = v34;", 1),
        line("*(uint64_t *)(sp - 0x88) = v35;", 2),
        line("uint64_t v40 = f(*(uint64_t*)(sp - 0x90), *(uint64_t *)(sp - 0x88));", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 1);
    assert_eq!(arm[2].text, "uint64_t v40 = f(v34, v35);");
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
    assert_eq!(rewrite_spill_reads(&mut lines), 2);
    assert_eq!(lines[1].text, "    *(uint64_t*)(rsp - 0x48) = v11;");
    assert_eq!(
        lines[4].text,
        "            uint64_t v30 = objc_msgSend(v11, \"addRowWithViews:\", v29);"
    );
    assert_eq!(lines[6].text, "        v3 = v11;");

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
    assert_eq!(rewrite_spill_reads(&mut arm), 1);
    assert_eq!(arm[4].text, "            uint64_t v8 = v7;");

    // A line that reads the slot without assigning it is not a second
    // write and does not defeat the single-store alias.
    let mut mentioned = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("while (v4 != *(uint64_t*)(rsp - 0x48)) {", 2),
        line("    uint64_t v5 = *(uint64_t*)(rsp - 0x48);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut mentioned), 2);
    assert_eq!(mentioned[1].text, "while (v4 != v11) {");
    assert_eq!(mentioned[2].text, "    uint64_t v5 = v11;");

    // An equality comparison against the slot is a read, not an assignment.
    let mut compared = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("if (*(uint64_t*)(rsp - 0x48) == v4) {", 2),
        line("    uint64_t v5 = *(uint64_t*)(rsp - 0x48);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut compared), 2);
    assert_eq!(compared[1].text, "if (v11 == v4) {");
    assert_eq!(compared[2].text, "    uint64_t v5 = v11;");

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

    // A read in a sibling branch at the same depth is not dominated.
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

    // A return between the store and a nested read still blocks the alias.
    let mut returned = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("while (true) {", 2),
        line("    if (v2 != 0) {", 3),
        line("        return v9;", 4),
        line("    }", 5),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 6),
        line("}", 7),
    ];
    assert_eq!(rewrite_spill_reads(&mut returned), 0);
    assert_eq!(
        returned[5].text,
        "    uint64_t v3 = *(uint64_t*)(rsp - 0x48);"
    );
}
