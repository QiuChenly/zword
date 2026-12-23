use super::*;
use crate::ir::{IrBlock, LiftStatus};
use crate::onecall::semantic::test_support::lift;

fn sample(arm: bool) -> FunctionIr {
    let (mut ir, entry_len, body_len) = if arm {
        (
            lift(
                false,
                &[
                    "4002f8b7", // tbnz x0, #63, zero
                    "ff0301d1", "f44f02a9", "fd7b03a9", "fdc30091", "f30300aa", "80820091",
                    "e1230091", "020080d2", "030080d2", "40000094", "881240f9", "1f0113eb",
                    "00b1939a", // load, cmp, csel lt
                    "fd7b43a9", "f44f42a9", "ff030191", "c0035fd6", "000080d2", "c0035fd6",
                ],
            ),
            1,
            17,
        )
    } else {
        (
            lift(
                true,
                &[
                    "55",
                    "4889e5",
                    "53",
                    "4883ec18",
                    "4885ff",
                    "7821", // test and js
                    "4889fb",
                    "498d7d20",
                    "488d75e0",
                    "31d2",
                    "31c9",
                    "e800010000",
                    "498b4520",
                    "4839d8",
                    "480f4cd8",
                    "eb02", // load, cmp, cmovl, jmp
                    "31db",
                    "4889d8",
                    "4883c418",
                    "5b",
                    "5d",
                    "c3",
                ],
            ),
            6,
            10,
        )
    };
    let entry = &mut ir.blocks[0];
    let mut body = entry.instructions.split_off(entry_len);
    let mut zero = body.split_off(body_len);
    entry.successors = vec![zero[0].address, body[0].address];
    let mut successors = Vec::new();
    if !arm {
        let tail = zero.split_off(1);
        successors.push(tail[0].address);
        ir.blocks.push(IrBlock {
            start: tail[0].address,
            successors: vec![],
            instructions: tail,
        });
    }
    for instructions in [body, zero] {
        ir.blocks.push(IrBlock {
            start: instructions[0].address,
            successors: successors.clone(),
            instructions,
        });
    }
    ir
}

#[test]
fn a_guard_is_proved_on_both_exits() {
    for arm in [false, true] {
        let mut ir = sample(arm);
        let (p, g) = infer(&ir, arm, |_| true).unwrap();
        assert!(g.min && g.negative_taken);
        assert_eq!(g.merge.is_some(), !arm);
        assert_eq!(p.loads, [32]);
        assert!(infer(&ir, arm, |_| false).is_none());
        ir.blocks.reverse();
        assert!(infer(&ir, arm, |_| true).is_some());
        let mut bad = ir.clone();
        bad.blocks[0].instructions[0].effects = vec![Effect::Nop];
        assert!(infer(&bad, arm, |_| true).is_none());
        let mut bad = ir.clone();
        bad.blocks[1].instructions[0].status = LiftStatus::Partial;
        assert!(infer(&bad, arm, |_| true).is_none());
        let mut bad = ir.clone();
        bad.blocks[1].successors = vec![ir.entry];
        assert!(infer(&bad, arm, |_| true).is_none());
        let mut bad = ir.clone();
        let pick = bad.blocks[1]
            .instructions
            .iter_mut()
            .find(|ins| ins.address == g.select)
            .unwrap();
        let Effect::Write {
            value: Value::Select { condition, .. },
            ..
        } = &mut pick.effects[0]
        else {
            panic!()
        };
        *condition = if arm {
            SelectCondition::Aarch64 { code: 12 }
        } else {
            SelectCondition::X86 { code: "g".into() }
        };
        assert!(!infer(&bad, arm, |_| true).unwrap().1.min);
        let mut bad = ir.clone();
        let pick = bad.blocks[1]
            .instructions
            .iter_mut()
            .find(|ins| ins.address == g.select)
            .unwrap();
        let Effect::Write {
            value: Value::Select { condition, .. },
            ..
        } = &mut pick.effects[0]
        else {
            panic!()
        };
        *condition = if arm {
            SelectCondition::Aarch64 { code: 3 }
        } else {
            SelectCondition::X86 { code: "b".into() }
        };
        assert!(infer(&bad, arm, |_| true).is_none());
    }
}
