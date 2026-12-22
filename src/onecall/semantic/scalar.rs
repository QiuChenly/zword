//! Recover pure, whole-word integer expressions from the return register.
//! Each register definition points to an immutable node. A load is consumed
//! exactly once in the final expression, including across a compare/select.
mod branch;
#[cfg(test)]
mod tests;
use super::{access, hex};
use crate::{
    analysis::AnalysisStatus,
    ir::{
        BinaryOp as Op, Effect, FlagRule, FunctionIr, Location, RegisterSlice, SelectCondition,
        Value,
    },
    objc::{ObjcClass, ObjcMethod},
};
use branch::Relation;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

type Id = usize;
#[derive(Clone, Copy)]
enum Expr<'a> {
    Param(usize),
    Number(u64),
    Field(&'a str, u32, u64),
    Binary(Op, Id, Id),
    Bound {
        min: bool,
        left: Id,
        right: Id,
    },
    Conditional {
        op: Relation,
        left: Id,
        right: Id,
        yes: Id,
        no: Id,
    },
}

pub(super) struct Expression {
    pub statement: String,
    pub reads: Vec<Json>,
    pub branch: Option<Json>,
}

struct Builder<'a> {
    class: &'a ObjcClass,
    signed: bool,
    intel: bool,
    receiver: &'static str,
    regs: BTreeMap<String, Id>,
    comparison: Option<(Id, Id)>,
    nodes: Vec<Expr<'a>>,
}
impl<'a> Builder<'a> {
    fn result(&self) -> &'static str {
        if self.intel { "rax" } else { "x0" }
    }
    fn push(&mut self, node: Expr<'a>) -> Option<Id> {
        if self.nodes.len() >= 64 {
            return None;
        }
        self.nodes.push(node);
        Some(self.nodes.len() - 1)
    }
    fn reg(&self, s: &RegisterSlice) -> Option<Id> {
        if s.bits != 64 || s.low_bit != 0 {
            return None;
        }
        self.regs.get(s.root.as_str()).copied()
    }
    fn binary(&mut self, op: Op, mut a: Id, mut b: Id) -> Option<Id> {
        if !matches!(
            op,
            Op::Add | Op::Subtract | Op::Multiply | Op::And | Op::Or | Op::Xor
        ) {
            return None;
        }
        // Put a literal last and the field before an argument. Do not
        // reassociate expressions or reorder distinct memory reads.
        if op != Op::Subtract
            && matches!(
                (self.nodes[a], self.nodes[b]),
                (Expr::Number(_), _) | (Expr::Param(_), Expr::Field(..) | Expr::Binary(..))
            )
        {
            std::mem::swap(&mut a, &mut b);
        }
        match (op, self.nodes[b]) {
            (Op::Add | Op::Subtract | Op::Or | Op::Xor, Expr::Number(0))
            | (Op::Multiply, Expr::Number(1))
            | (Op::And, Expr::Number(u64::MAX)) => Some(a),
            _ => self.push(Expr::Binary(op, a, b)),
        }
    }
    fn value(&mut self, v: &Value, pc: u64, depth: usize) -> Option<Id> {
        if depth > 8 {
            return None;
        }
        match v {
            Value::Constant { value, bits: 64 } => self.push(Expr::Number(*value)),
            Value::Read { location } => match location.as_ref() {
                Location::Register { slice } => self.reg(slice),
                Location::Memory {
                    address: a,
                    bits: 64,
                } => {
                    if self.regs.contains_key(self.receiver) {
                        return None;
                    }
                    let offset = u32::try_from(access::displacement(a, self.receiver)?).ok()?;
                    let f = access::slot(self.class, offset)?;
                    if f.types.as_deref() != Some(if self.signed { "q" } else { "Q" })
                        || f.name.is_empty()
                        || !f.name.bytes().enumerate().all(|(i, c)| {
                            c == b'_' || c.is_ascii_alphabetic() || (i != 0 && c.is_ascii_digit())
                        })
                    {
                        return None;
                    }
                    self.push(Expr::Field(&f.name, offset, pc))
                }
                _ => None,
            },
            Value::Binary {
                left,
                right,
                op,
                bits: 64,
            } => {
                let a = self.value(left, pc, depth + 1)?;
                let b = self.value(right, pc, depth + 1)?;
                self.binary(*op, a, b)
            }
            Value::Address {
                address: a,
                bits: 64,
            } if self.intel
                && a.address_bits == 64
                && a.segment.is_none()
                && a.absolute.is_none()
                && a.linear_bits.is_none_or(|b| b == 64)
                && !a.index_signed =>
            {
                let mut base = self.reg(a.base.as_ref()?)?;
                if let Some(idx) = a.index.as_ref() {
                    let index = self.reg(idx)?;
                    if !matches!(a.scale, 1 | 2 | 4 | 8) {
                        return None;
                    }
                    let scale = self.push(Expr::Number(u64::from(a.scale)))?;
                    let scaled = self.binary(Op::Multiply, index, scale)?;
                    base = self.binary(Op::Add, base, scaled)?;
                }
                let disp = self.push(Expr::Number(a.displacement.unsigned_abs()))?;
                self.binary(
                    if a.displacement < 0 {
                        Op::Subtract
                    } else {
                        Op::Add
                    },
                    base,
                    disp,
                )
            }
            Value::Select {
                condition,
                when_true,
                when_false,
                bits: 64,
            } => {
                let (left, right) = self.comparison?;
                let yes = self.value(when_true, pc, depth + 1)?;
                let no = self.value(when_false, pc, depth + 1)?;
                let op = match condition {
                    SelectCondition::X86 { code } if self.intel => {
                        Relation::x86(code, self.signed)?
                    }
                    SelectCondition::Aarch64 { code } if !self.intel => {
                        Relation::arm(*code, self.signed)?
                    }
                    _ => return None,
                };
                let less = op.less()?;
                let min = if (yes, no) == (left, right) {
                    less
                } else if (yes, no) == (right, left) {
                    !less
                } else {
                    return None;
                };
                self.push(Expr::Bound { min, left, right })
            }
            _ => None,
        }
    }
    fn render(
        &self,
        id: Id,
        parent: u8,
        seen: &mut [bool],
        budget: &mut u8,
        accesses: &mut Vec<Json>,
    ) -> Option<String> {
        *budget = budget.checked_sub(1)?;
        match self.nodes[id] {
            Expr::Number(n) => Some(if self.signed {
                (n as i64).to_string()
            } else {
                n.to_string()
            }),
            Expr::Param(i) => Some(format!("arg{i}")),
            Expr::Field(field, offset, pc) => {
                if seen[id] {
                    return None;
                }
                seen[id] = true;
                accesses.push(json!({"operation":"read","field":field,"offset":offset,"size":8,"instruction":hex(pc)}));
                Some(format!("self->{field}"))
            }
            Expr::Bound { min, left, right } => {
                let name = if min { "min" } else { "max" };
                let a = self.render(left, 0, seen, budget, accesses)?;
                let b = self.render(right, 0, seen, budget, accesses)?;
                Some(format!("{name}({a}, {b})"))
            }
            Expr::Conditional {
                op,
                left,
                right,
                yes,
                no,
            } => {
                if seen[id] {
                    return None;
                }
                seen[id] = true;
                let a = self.render(left, 4, seen, budget, accesses)?;
                let b = self.render(right, 4, seen, budget, accesses)?;
                let y = self.render(yes, 0, seen, budget, accesses)?;
                let n = self.render(no, 0, seen, budget, accesses)?;
                let text = format!("{a} {} {b} ? {y} : {n}", op.symbol());
                Some(if parent == 0 {
                    text
                } else {
                    format!("({text})")
                })
            }
            Expr::Binary(op, left, right) => {
                let (symbol, precedence) = match op {
                    Op::Multiply => ("*", 5),
                    Op::Add => ("+", 4),
                    Op::Subtract => ("-", 4),
                    Op::And => ("&", 3),
                    Op::Xor => ("^", 2),
                    Op::Or => ("|", 1),
                    _ => return None,
                };
                let a = self.render(left, precedence, seen, budget, accesses)?;
                let b = self.render(right, precedence + 1, seen, budget, accesses)?;
                let expr = format!("{a} {symbol} {b}");
                Some(if precedence < parent {
                    format!("({expr})")
                } else {
                    expr
                })
            }
        }
    }
}

pub(super) fn infer(
    ir: &FunctionIr,
    intel: bool,
    class: &ObjcClass,
    m: &ObjcMethod,
) -> Option<Expression> {
    if ir.status != AnalysisStatus::Complete
        || ir.opaque_count != 0
        || ir.partial_count != 0
        || class.status != crate::macho_meta::MetaStatus::Complete
        || m.property.is_some()
    {
        return None;
    }
    let types = crate::objc_types::method_types(m.types.as_deref()?)?;
    let [result, receiver, selector, args @ ..] = types.as_slice() else {
        return None;
    };
    if receiver != "id"
        || selector != "SEL"
        || args.iter().any(|ty| ty != result)
        || args.len() != m.selector.matches(':').count()
    {
        return None;
    }
    let signed = match result.as_str() {
        "long long" => true,
        "unsigned long long" => false,
        _ => return None,
    };
    let arg_regs: &[&str] = if intel {
        &["rdx", "rcx", "r8", "r9"]
    } else {
        &["x2", "x3", "x4", "x5", "x6", "x7"]
    };
    let mut b = Builder {
        class,
        signed,
        intel,
        receiver: if intel { "rdi" } else { "x0" },
        regs: BTreeMap::new(),
        comparison: None,
        nodes: Vec::new(),
    };
    for (i, reg) in arg_regs.get(..args.len())?.iter().enumerate() {
        let id = b.push(Expr::Param(i + 1))?;
        b.regs.insert(reg.to_string(), id);
    }
    let (root, branch) = match ir.blocks.len() {
        1 => {
            evaluate(&mut b, access::leaf(ir, intel)?)?;
            (*b.regs.get(b.result())?, None)
        }
        3 | 4 => {
            let (root, evidence) = branch::conditional(&mut b, ir)?;
            (root, Some(evidence))
        }
        _ => return None,
    };
    if !matches!(
        b.nodes[root],
        Expr::Binary(..) | Expr::Bound { .. } | Expr::Conditional { .. }
    ) {
        return None;
    }
    let loads = b
        .nodes
        .iter()
        .filter(|n| matches!(n, Expr::Field(..)))
        .count();
    if !(1..=8).contains(&loads) {
        return None;
    }
    let mut seen = vec![false; b.nodes.len()];
    let mut reads = Vec::new();
    let text = b.render(root, 0, &mut seen, &mut 48, &mut reads)?;
    // A branch view must account for the choice exactly once. Dropping the
    // choice or rendering several independent tests obscures the control flow.
    if branch.is_some()
        && b.nodes
            .iter()
            .zip(&seen)
            .filter(|(node, used)| **used && matches!(node, Expr::Conditional { .. }))
            .count()
            != 1
    {
        return None;
    }
    (reads.len() == loads).then_some(Expression {
        statement: format!("return {text};"),
        reads,
        branch,
    })
}

fn evaluate(b: &mut Builder<'_>, body: &[crate::ir::InstructionIr]) -> Option<()> {
    let intel = b.intel;
    if body.len() > 24 {
        return None;
    }
    for ins in body {
        let mut writes = BTreeMap::new();
        if ins.effects.is_empty() {
            return None;
        }
        for effect in &ins.effects {
            match effect {
                Effect::Write {
                    destination: Location::Register { slice },
                    value,
                    zero_extend_upper: false,
                } if slice.low_bit == 0 && slice.bits == 64 => {
                    let dest = slice.root.as_str();
                    let volatile = if intel {
                        matches!(
                            dest,
                            "rax" | "rcx" | "rdx" | "rsi" | "rdi" | "r8" | "r9" | "r10" | "r11"
                        )
                    } else {
                        dest.strip_prefix('x')?.parse::<u8>().ok()? < 18
                    };
                    if !volatile
                        || writes
                            .insert(dest.to_owned(), b.value(value, ins.address, 0)?)
                            .is_some()
                    {
                        return None;
                    }
                }
                Effect::Flags {
                    op: Op::Subtract,
                    rule,
                    left,
                    right,
                    bits: 64,
                } if ins.effects.len() == 1
                    && matches!(
                        (intel, rule),
                        (true, FlagRule::X86Subtract) | (false, FlagRule::Aarch64Subtract)
                    ) =>
                {
                    let a = b.value(left, ins.address, 0)?;
                    let c = b.value(right, ins.address, 0)?;
                    b.comparison = Some((a, c));
                }
                Effect::Flags { .. } if !writes.is_empty() && access::mirrored_flags(ins) => {
                    b.comparison = None
                }
                Effect::Nop if ins.effects.len() == 1 => (),
                _ => return None,
            }
        }
        b.regs.extend(writes);
    }
    Some(())
}
