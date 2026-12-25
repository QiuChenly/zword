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

    // A return inside a nested block that closes before the read only exits
    // on its branch; the fallthrough read still uses the dominating store.
    let mut returned = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("while (true) {", 2),
        line("    if (v2 != 0) {", 3),
        line("        return v9;", 4),
        line("    }", 5),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 6),
        line("}", 7),
    ];
    assert_eq!(rewrite_spill_reads(&mut returned), 1);
    assert_eq!(returned[5].text, "    uint64_t v3 = v11;");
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
    // A later local store to the same slot still aliases its read.
    let mut with_read = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = v9", 2),
        line("    let v8 = v7", 3),
        line("    *(uint64_t*)(sp - 0x70) = v8;", 4),
        line("    let v10 = *(uint64_t*)(sp - 0x70);", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut with_read), 2);
    // The `v9` prologue save is gone; the local `v8` store aliases v10.
    assert_eq!(
        with_read.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v8 = v7",
            "    *(uint64_t*)(sp - 0x70) = v8;",
            "    let v10 = v8;",
            "}",
        ]
    );

    // Without a header, `v9` on an `sp` slot is a plain local: existing
    // table-driven alias tests rely on it and it is not dropped.
    let mut no_header = vec![
        line("*(uint64_t*)(sp - 0x70) = v9;", 1),
        line("uint64_t v10 = *(uint64_t*)(sp - 0x70);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut no_header), 1);
    assert_eq!(no_header[0].text, "*(uint64_t*)(sp - 0x70) = v9;");
    assert_eq!(no_header[1].text, "uint64_t v10 = v9;");
    // On an `rsp` slot inside a header, a `v8` store is still a plain local.
    let mut rsp_local = vec![
        line("uint64_t sub_1000(uint64_t rdi) {", 1),
        line("    *(uint64_t*)(rsp - 0x20) = v8;", 2),
        line("    uint64_t v9 = *(uint64_t*)(rsp - 0x20);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut rsp_local), 1);
    assert_eq!(rsp_local[2].text, "    uint64_t v9 = v8;");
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
    assert_eq!(rewrite_spill_reads(&mut x64), 2);
    assert_eq!(x64[1].text, "    uint64_t v1 = add(rdi, 1);");
    // The store after the first statement is kept as printed.
    assert_eq!(x64[2].text, "    *(uint64_t*)(rsp - 0x10) = r13;");

    // An initialized declaration (`let v7 = ...`) is already a statement:
    // a register store after it is not an entry save.
    let mut after_let = vec![
        line("func buildPanel() {", 1),
        line("    let v7 = NSGridView.self", 2),
        line("    (sp - 0x70).pointee = x20", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut after_let), 0);

    // No function header: the top-level table is the entry scope.
    let mut bare = vec![
        line("(sp - 0x50).pointee = x22", 1),
        line("let v1 = Self.run()", 2),
        line("(sp - 0x48).pointee = x23", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut bare), 1);
    assert_eq!(
        bare.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec!["let v1 = Self.run()", "(sp - 0x48).pointee = x23"]
    );

    // A non-callee-saved register (self `x20`? no: `x0`) or a non-register
    // value at entry stays as printed.
    let mut others = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x0", 2),
        line("    (sp - 0x68).pointee = v9", 3),
        line("    *(uint64_t*)(sp - 0x60) = (uint64_t)0x1000", 4),
        line("}", 5),
    ];
    assert_eq!(rewrite_spill_reads(&mut others), 0);
    assert_eq!(others.len(), 5);
}

#[test]
fn dropped_prologue_save_leaves_no_slot_for_alias_and_keeps_later_read() {
    // The only store of the slot was the dropped prologue save: a later
    // read of that slot has no stored local and stays as printed.
    let mut read_only = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x20", 2),
        line("    let v9 = (sp - 0x70).pointee", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut read_only), 1);
    assert_eq!(
        read_only.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v9 = (sp - 0x70).pointee",
            "}",
        ]
    );

    // A local store later in the same slot still aliases its read.
    let mut later_store = vec![
        line("func buildPanel() {", 1),
        line("    (sp - 0x70).pointee = x20", 2),
        line("    let v9 = self.modeControl", 3),
        line("    *(uint64_t*)(sp - 0x70) = v9;", 4),
        line("    let v10 = *(uint64_t*)(sp - 0x70);", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut later_store), 2);
    assert_eq!(
        later_store.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec![
            "func buildPanel() {",
            "    let v9 = self.modeControl",
            "    *(uint64_t*)(sp - 0x70) = v9;",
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
    assert_eq!(rewrite_spill_reads(&mut lines), 2);
    assert_eq!(
        lines[1].text,
        "*(uint64_t*)(rsp - 0xa8) = *(uint64_t*)(rsp - 0x38) = v5;"
    );
    assert_eq!(lines[2].text, "uint64_t v6 = v5;");
    assert_eq!(lines[3].text, "uint64_t v7 = v5;");

    // A later store to one target only changes that target's reads.
    let mut split = vec![
        line(
            "*(uint64_t*)(rsp - 0xa8) = *(uint64_t*)(rsp - 0x38) = v5;",
            1,
        ),
        line("*(uint64_t*)(rsp - 0x38) = v9;", 2),
        line("uint64_t v6 = *(uint64_t*)(rsp - 0xa8);", 3),
        line("uint64_t v7 = *(uint64_t*)(rsp - 0x38);", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut split), 2);
    assert_eq!(split[2].text, "uint64_t v6 = v5;");
    assert_eq!(split[3].text, "uint64_t v7 = v9;");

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
        line("uint128_t v13 = *(uint128_t*)&g_10003fd80;", 1),
        line("*(uint128_t*)(sp - 0xb0) = v13;", 2),
        line("*(uint128_t*)(v71 + 2) = *(uint128_t*)(sp - 0xb0);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut lines), 1);
    assert_eq!(lines[1].text, "*(uint128_t*)(sp - 0xb0) = v13;");
    assert_eq!(lines[2].text, "*(uint128_t*)(v71 + 2) = v13;");

    // The same read inside a branch is dominated.
    let mut nested = vec![
        line("*(uint128_t*)(sp - 0xb0) = v13;", 1),
        line("if (v2 != 0) {", 2),
        line("    *(uint128_t*)(v71 + 2) = *(uint128_t*)(sp - 0xb0);", 3),
        line("}", 4),
    ];
    assert_eq!(rewrite_spill_reads(&mut nested), 1);
    assert_eq!(nested[2].text, "    *(uint128_t*)(v71 + 2) = v13;");

    // The adjacent 64-bit word `sp - 0xa0` does not overlap the 16-byte
    // slot; a 64-bit write at `sp - 0xb0` does and blocks the alias.
    let mut adjacent = vec![
        line("*(uint128_t*)(sp - 0xb0) = v13;", 1),
        line("*(uint64_t*)(sp - 0xa0) = v9;", 2),
        line("uint128_t v14 = *(uint128_t*)(sp - 0xb0);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut adjacent), 1);
    assert_eq!(adjacent[2].text, "uint128_t v14 = v13;");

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
    assert_eq!(rewrite_spill_reads(&mut chained), 1);
    assert_eq!(chained[1].text, "uint128_t v8 = v7;");
}

#[test]
fn entry_register_and_cast_stores_alias_their_reads() {
    // A parameter register store reaches its read; Swift renders the
    // register as the parameter name later.
    let mut arm = vec![
        line("*(uint64_t*)(sp - 0xb8) = x0;", 1),
        line("uint64_t v11 = *(uint64_t*)(sp - 0xb8);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut arm), 1);
    assert_eq!(arm[1].text, "uint64_t v11 = x0;");

    let mut x64 = vec![
        line("*(uint64_t *)(rsp - 0x38) = rdi;", 1),
        line("v9->field_18 = *(uint64_t*)(rsp - 0x38);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut x64), 1);
    assert_eq!(x64[1].text, "v9->field_18 = rdi;");

    // An unmapped entry register is still its entry value.
    let mut unmapped = vec![
        line("*(uint64_t*)(rsp - 0x50) = rsi;", 1),
        line("uint64_t v10 = *(uint64_t*)(rsp - 0x50);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut unmapped), 1);
    assert_eq!(unmapped[1].text, "uint64_t v10 = rsi;");

    // A width-matching cast of a local is kept as written; reassigning the
    // local still defeats the alias.
    let mut cast = vec![
        line("*(uint64_t*)(sp - 0x68) = (uint64_t)v10;", 1),
        line("uint64_t v15 = *(uint64_t*)(sp - 0x68);", 2),
    ];
    assert_eq!(rewrite_spill_reads(&mut cast), 1);
    assert_eq!(cast[1].text, "uint64_t v15 = (uint64_t)v10;");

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
    assert_eq!(rewrite_spill_reads(&mut lines), 3);
    assert_eq!(lines[5].text, "    uint64_t v3 = v28;");
    assert_eq!(lines[7].text, "    uint64_t v4 = v28;");
    assert_eq!(lines[10].text, "uint64_t v5 = v187;");

    // Store before an if, read inside both branches.
    let mut both = vec![
        line("*(uint64_t*)(rsp - 0x48) = v11;", 1),
        line("if (v2 != 0) {", 2),
        line("    uint64_t v3 = *(uint64_t*)(rsp - 0x48);", 3),
        line("} else {", 4),
        line("    uint64_t v4 = *(uint64_t*)(rsp - 0x48);", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut both), 2);
    assert_eq!(both[2].text, "    uint64_t v3 = v11;");
    assert_eq!(both[4].text, "    uint64_t v4 = v11;");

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
    assert_eq!(rewrite_spill_reads(&mut clean), 2);
    assert_eq!(clean[1].text, "while (v1 != 0) {");
    assert_eq!(clean[2].text, "    uint64_t v3 = v1;");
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
    let mut computed = vec![
        line("*(uint64_t*)(rsp - 0x70) = v1;", 1),
        line("*(uint64_t*)(rsp - 0x70) = *(uint64_t*)(rsp - 0x60);", 2),
        line("uint64_t v3 = *(uint64_t*)(rsp - 0x70);", 3),
    ];
    assert_eq!(rewrite_spill_reads(&mut computed), 0);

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
    // AArch64 scrollWheel/mouseUp: entry saves to named frame slots with
    // SIMD register roots (`v8`..`v15`) are prologue saves inside a header.
    let mut arm = vec![
        line(
            "// assumes: aapcs64 at 9 calls; saves of x22, x21, x20, x19, x29, x30 not shown",
            1,
        ),
        line("uint64_t LaunchOS_Grid_scrollWheel(uint64_t x0) {", 2),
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
            "uint64_t LaunchOS_Grid_scrollWheel(uint64_t x0) {",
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
    // its branch; reads after it keep the dominating store.
    for guard in ["if (v2 == 0) { return; }", "if (v2 == 0) return;"] {
        let mut lines = vec![
            line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
            line(guard, 2),
            line("uint64_t v3 = *(uint64_t*)(rsp - 0x68);", 3),
        ];
        assert_eq!(rewrite_spill_reads(&mut lines), 1, "guard {guard}");
        assert_eq!(lines[2].text, "uint64_t v3 = v1;");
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
    assert_eq!(rewrite_spill_reads(&mut nested), 1);
    assert_eq!(nested[4].text, "uint64_t v3 = v1;");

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
    // loop body never writes the slot.
    let mut loop_read = vec![
        line("*(uint64_t*)(rsp - 0x68) = v1;", 1),
        line("while (v2 != 0) {", 2),
        line("    if (v3 != 0) {", 3),
        line("        uint64_t v4 = *(uint64_t*)(rsp - 0x68);", 4),
        line("    }", 5),
        line("}", 6),
    ];
    assert_eq!(rewrite_spill_reads(&mut loop_read), 1);
    assert_eq!(loop_read[3].text, "        uint64_t v4 = v1;");
}
