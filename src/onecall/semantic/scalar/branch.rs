//! A bounded fork with two independent returns. Resolve the taken edge from
//! the instruction, never from block order. Keep each read inside its arm.
use super::{Builder, Expr, Id, Json, access, evaluate, hex, json};
use crate::ir::{Aarch64Condition, ControlTarget, Effect, FunctionIr};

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

pub(super) fn conditional(b: &mut Builder<'_>, ir: &FunctionIr) -> Option<(Id, Json)> {
    let block = |start| ir.blocks.iter().find(|x| x.start == start);
    let entry = block(ir.entry)?;
    let next = access::checked_end(entry)?;
    let [frame @ .., cmp, jump] = entry.instructions.as_slice() else {
        return None;
    };
    let (target, op) = match jump.effects.as_slice() {
        [
            Effect::Branch {
                target: ControlTarget::Direct { address },
                condition: Some(code),
            },
        ] if b.intel => (*address, Relation::x86(code, b.signed)?),
        [
            Effect::Aarch64Branch {
                target,
                condition: Aarch64Condition::Nzcv { code },
            },
        ] if !b.intel => (*target, Relation::arm(*code, b.signed)?),
        _ => return None,
    };
    if target <= next
        || entry.successors.len() != 2
        || !entry.successors.contains(&target)
        || !entry.successors.contains(&next)
    {
        return None;
    }
    let taken = block(target)?;
    let fall = block(next)?;
    access::checked_end(taken)?;
    if access::checked_end(fall)? > target {
        return None;
    }
    evaluate(b, std::slice::from_ref(cmp))?;
    let (left, right) = b.comparison.take()?;
    // Share only immutable expression nodes between paths. A definition in
    // one successor must never supply a missing register in the other.
    let incoming = b.regs.clone();
    let mut arm = |block| {
        let body = access::returning(block, b.intel)?;
        let body = match (frame, body) {
            ([], _) => body,
            ([push, mov], [inner @ .., pop]) if b.intel && access::saved_frame(push, mov, pop) => {
                inner
            }
            _ => return None,
        };
        b.regs.clone_from(&incoming);
        b.comparison = None;
        evaluate(b, body)?;
        b.regs.get(b.result()).copied()
    };
    let yes = arm(taken)?;
    let no = arm(fall)?;
    let root = b.push(Expr::Conditional {
        op,
        left,
        right,
        yes,
        no,
    })?;
    let evidence = json!({"compare":hex(cmp.address),"instruction":hex(jump.address),
        "taken":hex(target),"fallthrough":hex(next),"condition":op.symbol(),"signed":b.signed});
    Some((root, evidence))
}
