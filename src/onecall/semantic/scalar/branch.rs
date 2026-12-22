//! A bounded fork with two independent returns or a shared return block.
//! Resolve the taken edge from the instruction, never from block order.
use super::{Builder, Expr, Id, Json, access, evaluate, hex, json};
use crate::ir::{Aarch64Condition, ControlTarget, Effect, FunctionIr, InstructionIr, IrBlock};

#[derive(Clone, Copy)]
pub(super) enum Relation {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl Relation {
    pub(super) fn x86(code: &str, signed: bool) -> Option<Self> {
        match (signed, code) {
            (false, "b") | (true, "l") => Some(Self::Lt),
            (false, "be") | (true, "le") => Some(Self::Le),
            (false, "a") | (true, "g") => Some(Self::Gt),
            (false, "ae") | (true, "ge") => Some(Self::Ge),
            (_, "e") => Some(Self::Eq),
            (_, "ne") => Some(Self::Ne),
            _ => None,
        }
    }
    pub(super) fn arm(code: u8, signed: bool) -> Option<Self> {
        match (signed, code) {
            (false, 3) | (true, 11) => Some(Self::Lt),
            (false, 9) | (true, 13) => Some(Self::Le),
            (false, 8) | (true, 12) => Some(Self::Gt),
            (false, 2) | (true, 10) => Some(Self::Ge),
            (_, 0) => Some(Self::Eq),
            (_, 1) => Some(Self::Ne),
            _ => None,
        }
    }
    pub(super) fn less(self) -> Option<bool> {
        match self {
            Self::Lt | Self::Le => Some(true),
            Self::Gt | Self::Ge => Some(false),
            Self::Eq | Self::Ne => None,
        }
    }
    pub(super) fn symbol(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Eq => "==",
            Self::Ne => "!=",
        }
    }
}

fn conditional_jump(jump: &InstructionIr, b: &Builder<'_>) -> Option<(u64, Relation)> {
    match jump.effects.as_slice() {
        [
            Effect::Branch {
                target: ControlTarget::Direct { address },
                condition: Some(code),
            },
        ] if b.intel => Some((*address, Relation::x86(code, b.signed)?)),
        [
            Effect::Aarch64Branch {
                target,
                condition: Aarch64Condition::Nzcv { code },
            },
        ] if !b.intel => Some((*target, Relation::arm(*code, b.signed)?)),
        _ => None,
    }
}

fn returning<'a>(
    block: &'a IrBlock,
    frame: &[InstructionIr],
    intel: bool,
) -> Option<&'a [InstructionIr]> {
    match (frame, access::returning(block, intel)?) {
        ([], body) => Some(body),
        ([push, mov], [inner @ .., pop]) if intel && access::saved_frame(push, mov, pop) => {
            Some(inner)
        }
        _ => None,
    }
}

fn incoming_body(block: &IrBlock, merge: u64) -> Option<&[InstructionIr]> {
    let (last, body) = block.instructions.split_last()?;
    match last.effects.as_slice() {
        [
            Effect::Branch {
                target: ControlTarget::Direct { address },
                condition: None,
            },
        ] if *address == merge => Some(body),
        _ if last.address.checked_add(u64::from(last.size))? == merge => Some(&block.instructions),
        _ => None,
    }
}

pub(super) fn conditional(b: &mut Builder<'_>, ir: &FunctionIr) -> Option<(Id, Json)> {
    let entry = ir.blocks.iter().find(|x| x.start == ir.entry)?;
    let [frame @ .., cmp, jump] = entry.instructions.as_slice() else {
        return None;
    };
    let (target, op) = conditional_jump(jump, b)?;
    let (taken, fall) = access::fork(ir, target)?;
    let intel = b.intel;
    let mut evidence = json!({"compare":hex(cmp.address),"instruction":hex(jump.address),
        "taken":hex(target),"fallthrough":hex(fall.start),"condition":op.symbol(),"signed":b.signed});
    let (yes_body, no_body, tail) = match (
        ir.blocks.len(),
        taken.successors.as_slice(),
        fall.successors.as_slice(),
    ) {
        (3, [], []) => (
            returning(taken, frame, intel)?,
            returning(fall, frame, intel)?,
            None,
        ),
        (4, [a], [c]) if a == c && ![ir.entry, target, fall.start].contains(a) => {
            let merge = ir.blocks.iter().find(|block| block.start == *a)?;
            evidence["shape"] = json!("merge");
            evidence["merge"] = json!(hex(*a));
            (
                incoming_body(taken, *a)?,
                incoming_body(fall, *a)?,
                Some(returning(merge, frame, intel)?),
            )
        }
        _ => return None,
    };
    evaluate(b, std::slice::from_ref(cmp))?;
    let (left, right) = b.comparison.take()?;
    let choice = |yes, no| Expr::Conditional {
        op,
        left,
        right,
        yes,
        no,
    };

    // Share only immutable expression nodes. The two paths have independent
    // register definitions and neither path inherits flags from the other.
    let incoming = b.regs.clone();
    evaluate(b, yes_body)?;
    let taken_regs = std::mem::replace(&mut b.regs, incoming);
    b.comparison = None;
    evaluate(b, no_body)?;
    let Some(tail) = tail else {
        let root = b.push(choice(
            *taken_regs.get(b.result())?,
            *b.regs.get(b.result())?,
        ))?;
        return Some((root, evidence));
    };

    // Merge before interpreting the common tail. Each shared field read is
    // observed once, even if its value contributes to both possible returns.
    // An absent receiver register means original self, so never drop a
    // one-sided overwrite and accidentally restore that identity.
    let fall_regs = std::mem::take(&mut b.regs);
    if taken_regs.contains_key(b.receiver) != fall_regs.contains_key(b.receiver) {
        return None;
    }
    for (reg, yes) in taken_regs {
        if let Some(&no) = fall_regs.get(&reg) {
            let value = if yes == no {
                yes
            } else {
                b.push(choice(yes, no))?
            };
            b.regs.insert(reg, value);
        }
    }
    b.comparison = None;
    evaluate(b, tail)?;
    Some((*b.regs.get(b.result())?, evidence))
}
