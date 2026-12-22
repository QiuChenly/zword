use super::super::test_support::lift;
use super::*;
use crate::{
    ir::IrBlock,
    macho_meta::MetaStatus,
    objc::{ClassTarget, ObjcIvar},
};

fn sample(signed: bool, args: usize) -> (ObjcClass, ObjcMethod) {
    let code = if signed { "q" } else { "Q" };
    let ivar = |name: &str, offset| ObjcIvar {
        name: name.into(),
        types: Some(code.into()),
        decoded_type: None,
        storage: None,
        offset_slot: None,
        offset: Some(offset),
        size: 8,
        alignment: 8,
    };
    let cls = ObjcClass {
        address: 0,
        name: Some("Pair".into()),
        superclass: ClassTarget::Null,
        metaclass: None,
        ro: None,
        ro_flags: 0,
        instance_start: 8,
        instance_size: 24,
        swift: false,
        root: true,
        methods: Default::default(),
        ivars: vec![ivar("a", 8), ivar("b", 16)],
        properties: vec![],
        class_properties: vec![],
        protocols: vec![],
        relative_methods: false,
        status: MetaStatus::Complete,
        problems: vec![],
    };
    let method = ObjcMethod {
        selector: ["read", "take:", "take:other:"][args].into(),
        types: Some(format!("{code}@:{}", code.repeat(args))),
        extended_types: None,
        signature: None,
        backing_ivar: None,
        property: None,
        imp: Some(0x1000),
    };
    (cls, method)
}

#[test]
fn signed_and_unsigned_selects_require_the_same_operands_and_live_flags() {
    let unsigned = ["488b4708", "4839d0", "480f47c2", "c3"]; // cmova rax, rdx
    let signed = ["488b4708", "4839d0", "480f4fc2", "c3"]; // cmovg rax, rdx
    for (is_signed, good, bad) in [(true, signed, unsigned), (false, unsigned, signed)] {
        let (cls, m) = sample(is_signed, 1);
        let run = |code: &[&str]| infer(&lift(true, code), true, &cls, &m);
        assert_eq!(run(&good).unwrap().statement, "return min(self->a, arg1);");
        assert!(run(&bad).is_none());
        for op in ["48ffc2", "4889c2", "4889d0"] {
            // inc rdx, replace either operand
            let mut changed = good.to_vec();
            changed.insert(2, op);
            assert!(run(&changed).is_none());
        }
    }
}

#[test]
fn parentheses_and_two_loads_survive_but_gaps_and_hidden_effects_do_not() {
    let (mut cls, m) = sample(false, 1);
    let code = ["48035710", "488b4708", "4829d0", "c3"];
    let ir = lift(true, &code);
    let view = infer(&ir, true, &cls, &m).unwrap();
    assert_eq!(view.statement, "return self->a - (self->b + arg1);");
    assert_eq!(view.reads.len(), 2);
    let mut gap = ir.clone();
    gap.blocks[0].instructions[1].address += 1;
    assert!(infer(&gap, true, &cls, &m).is_none());
    let mut flags = ir.clone();
    let wrong = flags.blocks[0].instructions[2].effects[1].clone();
    flags.blocks[0].instructions[0].effects[1] = wrong;
    assert!(infer(&flags, true, &cls, &m).is_none());
    for op in [
        "4889d7",
        "48895708",
        "e800010000",
        "488b4f10",
        "89d2",
        "4889d3",
    ] {
        let mut bad = code.to_vec();
        bad.insert(1, op); // wrong self, store, call, unused load, narrow or preserved register
        assert!(infer(&lift(true, &bad), true, &cls, &m).is_none(), "{op}");
    }
    cls.ivars[1].offset = Some(8);
    assert!(infer(&ir, true, &cls, &m).is_none());
}

#[test]
fn a_pure_fork_can_join_before_return_and_keeps_unknown_arms_out() {
    let (cls, m) = sample(false, 2);
    let ir = diamond(
        true,
        &[
            "4839ca", "7706", // cmp rcx, rdx and ja to taken
            "488b4710", "eb06", // fall: self->b and jump to return
            "488b4708", "eb00", // taken: self->a and jump to return
            "c3",
        ],
        [0, 2, 4, 6],
        3,
    );
    let view = infer(&ir, true, &cls, &m).unwrap();
    assert_eq!(view.statement, "return arg1 > arg2 ? self->a : self->b;");
    assert_eq!(
        view.branch.as_ref().and_then(|v| v.get("shape")),
        Some(&json!("merge"))
    );

    let mut unknown = ir.clone();
    unknown.blocks[1].instructions[0].effects = vec![Effect::Nop];
    assert!(infer(&unknown, true, &cls, &m).is_none());
    let mut cycle = ir;
    cycle.blocks[1].successors = vec![cycle.entry];
    assert!(infer(&cycle, true, &cls, &m).is_none());
}

// Block indices below are in address order, independent of execution order.
fn diamond(intel: bool, code: &[&str], starts: [usize; 4], join: usize) -> FunctionIr {
    let mut ir = lift(intel, code);
    let instructions = ir.blocks.pop().unwrap().instructions;
    let taken = match join {
        2 => 3,
        3 => 2,
        _ => panic!("the join must follow the fall-through arm"),
    };
    for (i, &index) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(instructions.len());
        let successors = match i {
            0 => vec![
                instructions[starts[1]].address,
                instructions[starts[taken]].address,
            ],
            n if n == join => vec![],
            _ => vec![instructions[starts[join]].address],
        };
        ir.blocks.push(IrBlock {
            start: instructions[index].address,
            instructions: instructions[index..end].to_vec(),
            successors,
        });
    }
    ir
}

#[test]
fn merge_keeps_shared_load_once_and_rejects_malformed_tails() {
    let (cls, m) = sample(false, 2);
    let ir = diamond(
        true,
        &[
            "55", "4889e5", "4839ca", "7705", // frame, cmp, ja
            "4889d0", "eb03", "4889c8", // select rdx or rcx
            "48034708", "5d", "c3", // common add, pop, ret
        ],
        [0, 4, 6, 7],
        3,
    );
    let run = |ir: &FunctionIr| infer(ir, true, &cls, &m);
    let view = run(&ir).unwrap();
    assert_eq!(
        view.statement,
        "return (arg1 > arg2 ? arg2 : arg1) + self->a;"
    );
    assert_eq!(view.reads.len(), 1);
    assert_eq!(view.reads[0]["instruction"], hex(ir.blocks[3].start));
    let mut shuffled = ir.clone();
    shuffled.blocks[0].successors.reverse();
    shuffled.blocks.reverse();
    assert_eq!(run(&shuffled).unwrap().statement, view.statement);
    for index in [1, 2, 3] {
        let mut bad = ir.clone();
        bad.blocks[index].instructions[0].effects = lift(true, &["48895708"]).blocks[0]
            .instructions[0]
            .effects
            .clone();
        assert!(run(&bad).is_none()); // a store on either edge or after the join
    }
    let mut bad = ir.clone();
    bad.blocks[3].instructions[1].address += 1;
    assert!(run(&bad).is_none());
    let mut bad = ir.clone();
    bad.blocks[3].instructions[2].status = crate::ir::LiftStatus::Partial;
    assert!(run(&bad).is_none());
    let mut bad = ir.clone();
    bad.blocks[2].instructions[0].size += 1;
    assert!(run(&bad).is_none()); // overlapping fall-through
    let mut bad = ir;
    bad.blocks[3].instructions[1].effects = vec![Effect::Nop];
    assert!(run(&bad).is_none()); // unbalanced frame
}

#[test]
fn arm_cold_path_can_jump_back_to_the_shared_add_without_a_loop() {
    let (cls, m) = sample(false, 2);
    let ir = diamond(
        false,
        &[
            "5f0003eb", "88000054", // cmp x2,x3 and b.hi to cold arm
            "080840f9", // fall: ldr x8,[x0,#16]
            "0001028b", "c0035fd6", // common add x0,x8,x2 and ret
            "080440f9", "fdffff17", // taken: ldr x8,[x0,#8] and b to add
        ],
        [0, 2, 3, 5],
        2,
    );
    let run = |ir: &FunctionIr| infer(ir, false, &cls, &m);
    let view = run(&ir).unwrap();
    assert_eq!(
        view.statement,
        "return (arg1 > arg2 ? self->a : self->b) + arg1;"
    );
    assert_eq!(view.reads.len(), 2);
    assert_eq!(view.branch.unwrap()["merge"], hex(ir.blocks[2].start));
    let mut bad = ir.clone();
    bad.blocks[3].instructions[1].effects = lift(false, &["40000094"]).blocks[0].instructions[0]
        .effects
        .clone();
    assert!(run(&bad).is_none());
    let mut bad = ir.clone();
    bad.blocks[3].instructions[0].effects = vec![Effect::Nop];
    assert!(run(&bad).is_none());
    let mut bad = ir;
    bad.blocks[2].successors.push(bad.entry);
    assert!(run(&bad).is_none());
}

#[test]
fn arm_return_and_field_width_are_part_of_the_expression() {
    let (cls, m) = sample(false, 1);
    let code = ["080440f9", "0001028b", "c0035fd6"]; // ldr x8,[x0,#8]; add x0,x8,x2; ret
    let run = |code: &[&str]| infer(&lift(false, code), false, &cls, &m);
    assert_eq!(run(&code).unwrap().statement, "return self->a + arg1;");
    for (idx, op) in [(0, "080840b9"), (1, "0001020b"), (2, "a0035fd6")] {
        let mut bad = code;
        bad[idx] = op;
        assert!(run(&bad).is_none());
    }
}

#[test]
fn edges_and_registers_are_checked_independently_on_both_paths() {
    let (cls, m) = sample(false, 2);
    let mut ir = lift(
        true,
        &["4839ca", "7705", "488b4710", "c3", "488b4708", "c3"],
    );
    let entry = &mut ir.blocks[0];
    let taken = entry.instructions.split_off(4);
    let fall = entry.instructions.split_off(2);
    entry.successors = vec![fall[0].address, taken[0].address];
    for instructions in [taken, fall] {
        ir.blocks.push(IrBlock {
            start: instructions[0].address,
            successors: vec![],
            instructions,
        });
    }
    let run = |ir: &FunctionIr| infer(ir, true, &cls, &m);
    let expected = "return arg1 > arg2 ? self->a : self->b;";
    assert_eq!(run(&ir).unwrap().statement, expected);
    ir.blocks.reverse();
    ir.blocks[2].successors.reverse();
    assert_eq!(run(&ir).unwrap().statement, expected);
    let mut wrong = ir.clone();
    wrong.blocks[2].successors[0] += 1;
    assert!(run(&wrong).is_none());
    for index in [0, 1] {
        let mut missing = ir.clone();
        missing.blocks[index].instructions[0].effects = vec![Effect::Nop];
        assert!(run(&missing).is_none());
        let mut cycle = ir.clone();
        cycle.blocks[index].successors.push(ir.entry);
        assert!(run(&cycle).is_none());
    }
}
