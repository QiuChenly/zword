//! Prove a signed guard and a single guarded field bound. Calls are partial
//! in the lifter. Only a verified read-only beginAccess can close that gap.
#[cfg(test)]
mod tests;
use super::super::access;
use super::{Abi, Bound, Field, Immediate, Input, Proof, State, Word, transfer};
use crate::ir::{
    Aarch64Condition, BinaryOp, ControlTarget, Effect, FlagRule, FunctionIr, InstructionIr,
    Location, SelectCondition, Value,
};

#[derive(Debug)]
pub(in crate::onecall::semantic) struct Guard {
    pub test: u64,
    pub jump: u64,
    pub taken: u64,
    pub fall: u64,
    pub negative_taken: bool,
    pub merge: Option<u64>,
    pub compare: u64,
    pub select: u64,
    pub min: bool,
}

fn operand(state: &State<'_>, value: &Value) -> Option<Word> {
    let Value::Read { location } = value else {
        return None;
    };
    let Location::Register { slice } = location.as_ref() else {
        return None;
    };
    state.reg(slice)
}

fn select<'a>(
    state: &mut State<'a>,
    abi: &Abi,
    offset: i64,
    cmp: &InstructionIr,
    pick: &'a InstructionIr,
) -> Option<()> {
    let [
        Effect::Flags {
            op: BinaryOp::Subtract,
            rule,
            bits: 64,
            left,
            right,
        },
    ] = cmp.effects.as_slice()
    else {
        return None;
    };
    let [
        Effect::Write {
            destination: Location::Register { slice },
            zero_extend_upper: false,
            value:
                Value::Select {
                    condition,
                    when_true,
                    when_false,
                    bits: 64,
                },
        },
    ] = pick.effects.as_slice()
    else {
        return None;
    };
    if slice.bits != 64
        || slice.low_bit != 0
        || !abi.writable(slice.root.as_str())
        || slice.root == abi.sp
    {
        return None;
    }
    let less = match (abi.arm, rule, condition) {
        (false, FlagRule::X86Subtract, SelectCondition::X86 { code }) => match code.as_str() {
            "l" | "le" => true,
            "g" | "ge" => false,
            _ => return None,
        },
        (true, FlagRule::Aarch64Subtract, SelectCondition::Aarch64 { code: 11 | 13 }) => true,
        (true, FlagRule::Aarch64Subtract, SelectCondition::Aarch64 { code: 10 | 12 }) => false,
        _ => return None,
    };
    let pair = (operand(state, left)?, operand(state, right)?);
    if pair != (Field(offset), Input(0)) && pair != (Input(0), Field(offset)) {
        return None;
    }
    let selected = (operand(state, when_true)?, operand(state, when_false)?);
    let min = if selected == pair {
        less
    } else if selected == (pair.1, pair.0) {
        !less
    } else {
        return None;
    };
    state.regs.insert(slice.root.as_str(), Bound { min });
    Some(())
}

pub(super) fn infer(
    ir: &FunctionIr,
    arm: bool,
    begin_access: impl Fn(u64) -> bool,
) -> Option<(Proof, Guard)> {
    if ir.opaque_count != 0 || ir.partial_count > 1 {
        return None;
    }
    let abi = Abi::new(arm);
    let original = abi.entry();
    let mut incoming = original.clone();
    incoming.regs.insert(abi.args[0], Input(0));
    let entry = ir.blocks.iter().find(|b| b.start == ir.entry)?;
    let (jump, prefix) = entry.instructions.split_last()?;
    let (frame, test, target, negative_taken) = match jump.effects.as_slice() {
        [
            Effect::Aarch64Branch {
                target,
                condition:
                    Aarch64Condition::Bit {
                        value,
                        bit: 63,
                        set,
                    },
            },
        ] if arm && access::reads(value, abi.args[0]) => (prefix, jump.address, *target, *set),
        [
            Effect::Branch {
                target: ControlTarget::Direct { address },
                condition: Some(code),
            },
        ] if !arm => {
            let (cmp, frame) = prefix.split_last()?;
            let [
                Effect::Flags {
                    op: BinaryOp::And,
                    rule: FlagRule::X86Logic,
                    bits: 64,
                    left,
                    right,
                },
            ] = cmp.effects.as_slice()
            else {
                return None;
            };
            if left != right || !access::reads(left, abi.args[0]) {
                return None;
            }
            (
                frame,
                cmp.address,
                *address,
                match code.as_str() {
                    "s" => true,
                    "ns" => false,
                    _ => return None,
                },
            )
        }
        _ => return None,
    };
    for ins in frame {
        transfer(&abi, &mut incoming, &mut Proof::default(), ins)?;
    }
    if incoming.get(abi.args[0]) != Some(Input(0)) {
        return None;
    }
    let fork = access::fork(ir, target, |ins| abi.direct_call(ins).is_some())?;
    let (zero, bounded) = if negative_taken {
        (fork.taken, fork.fall)
    } else {
        (fork.fall, fork.taken)
    };
    let (zero, bounded, tail) = match fork.merge {
        Some(merge) => (
            access::incoming_body(zero, merge.start)?,
            access::incoming_body(bounded, merge.start)?,
            access::returning(merge, !arm)?,
        ),
        None => (
            access::returning(zero, !arm)?,
            access::returning(bounded, !arm)?,
            &[][..],
        ),
    };
    let restored = |state: &State<'_>| original.regs.iter().all(|(r, v)| state.get(r) == Some(*v));
    let mut early = incoming.clone();
    for ins in zero.iter().chain(tail) {
        transfer(&abi, &mut early, &mut Proof::default(), ins)?;
    }
    if !restored(&early) || early.get(abi.result[0]) != Some(Immediate(0)) {
        return None;
    }

    let mut proof = Proof::default();
    let mut state = incoming;
    let mut comparison = None;
    let mut ops = bounded.iter().chain(tail);
    while let Some(ins) = ops.next() {
        if let Some(addr) = abi.direct_call(ins) {
            if !proof.calls.is_empty() || !begin_access(addr) {
                return None;
            }
            proof.call(&mut state, &abi, "_swift_beginAccess", ins.address, None)?;
        } else if matches!(ins.effects.as_slice(), [Effect::Flags { .. }]) {
            if comparison.is_some() {
                return None;
            }
            let pick = ops.next()?;
            select(&mut state, &abi, proof.offset?, ins, pick)?;
            comparison = Some((ins.address, pick.address));
        } else {
            transfer(&abi, &mut state, &mut proof, ins)?;
        }
    }
    if !restored(&state) || proof.loads != [proof.offset?] || !proof.stores.is_empty() {
        return None;
    }
    let Bound { min } = state.get(abi.result[0])? else {
        return None;
    };
    let (compare, select) = comparison?;
    Some((
        proof,
        Guard {
            test,
            jump: jump.address,
            taken: target,
            fall: fork.fall.start,
            negative_taken,
            merge: fork.merge.map(|b| b.start),
            compare,
            select,
            min,
        },
    ))
}
