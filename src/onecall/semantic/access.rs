//! Separate a proven receiver-relative access from the stronger claim that it
//! describes the entire getter or setter. Only a complete value flow can emit
//! an expression. A prefix read followed by a call remains useful evidence.
use crate::{
    ir::{
        BinaryOp, Effect, EffectiveAddress, FunctionIr, InstructionIr, LiftStatus, Location, Value,
    },
    objc::{ObjcClass, ObjcIvar, ObjcMethod},
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Access<'a> {
    pub field: &'a str,
    pub offset: u32,
    pub size: u32,
    pub instruction: String,
    pub operation: &'static str,
    pub agrees_with_storage: Option<bool>,
    pub expression: Option<String>,
}

fn register(loc: &Location, name: &str) -> bool {
    matches!(loc, Location::Register { slice } if slice.root == name && slice.low_bit == 0 && slice.bits == 64)
}
pub(super) fn reads(v: &Value, name: &str) -> bool {
    matches!(v, Value::Read {location} if register(location, name))
}
pub(super) fn displacement(addr: &EffectiveAddress, name: &str) -> Option<i64> {
    let r = addr.base.as_ref()?;
    (r.root == name
        && r.low_bit == 0
        && r.bits == 64
        && addr.address_bits == 64
        && addr.segment.is_none()
        && addr.index.is_none()
        && addr.absolute.is_none()
        && addr.linear_bits.is_none_or(|bits| bits == 64))
    .then_some(addr.displacement)
}
fn memory(loc: &Location, name: &str) -> Option<i64> {
    let Location::Memory { address, bits: 64 } = loc else {
        return None;
    };
    displacement(address, name)
}
// A flag update paired with a write may repeat the same memory operand in
// the IR. Only that exact pair describes one observation of the operand.
pub(super) fn mirrored_flags(i: &InstructionIr) -> bool {
    matches!(i.effects.as_slice(), [
        Effect::Write {value: Value::Binary {op, left, right, bits}, ..},
        Effect::Flags {op: rule_op, left: a, right: b, bits: width, ..}
    ] if op == rule_op && left.as_ref() == a && right.as_ref() == b && bits == width)
}

fn delta(effect: &Effect, op: BinaryOp) -> bool {
    matches!(effect, Effect::Write {destination, value: Value::Binary {left,right,op:actual,bits:64}, ..}
        if register(destination, "rsp") && *actual == op && reads(left, "rsp")
            && matches!(right.as_ref(), Value::Constant {value:8,bits:64}))
}
pub(super) fn saved_frame(push: &InstructionIr, mov: &InstructionIr, pop: &InstructionIr) -> bool {
    matches!(push.effects.as_slice(), [Effect::Write{destination,value,..}, adjust]
        if memory(destination,"rsp") == Some(-8) && reads(value,"rbp") && delta(adjust,BinaryOp::Subtract))
        && matches!(mov.effects.as_slice(), [Effect::Write{destination,value,..}]
        if register(destination,"rbp") && reads(value,"rsp"))
        && matches!(pop.effects.as_slice(), [adjust, Effect::Write{destination,value:Value::Read{location},..}]
        if delta(adjust,BinaryOp::Add) && register(destination,"rbp") && memory(location,"rsp")==Some(0))
}

pub(super) fn checked_end(block: &crate::ir::IrBlock) -> Option<u64> {
    checked_end_with(block, |_| false)
}

pub(super) fn checked_end_with(
    block: &crate::ir::IrBlock,
    modeled: impl Fn(&InstructionIr) -> bool,
) -> Option<u64> {
    let mut next = block.start;
    for i in &block.instructions {
        if i.address != next
            || i.size == 0
            || i.effects.is_empty()
            || !(i.status == LiftStatus::Exact || (i.status == LiftStatus::Partial && modeled(i)))
        {
            return None;
        }
        next = next.checked_add(u64::from(i.size))?;
    }
    Some(next)
}

/// Verify the two outgoing edges and the full instruction ranges, including
/// an optional shared return block. A cold arm may follow the shared return.
pub(super) struct Fork<'a> {
    pub taken: &'a crate::ir::IrBlock,
    pub fall: &'a crate::ir::IrBlock,
    pub merge: Option<&'a crate::ir::IrBlock>,
}

pub(super) fn fork(
    ir: &FunctionIr,
    target: u64,
    modeled: impl Fn(&InstructionIr) -> bool,
) -> Option<Fork<'_>> {
    if !matches!(ir.blocks.len(), 3 | 4) {
        return None;
    }
    let mut ordered: Vec<_> = ir.blocks.iter().collect();
    ordered.sort_unstable_by_key(|block| block.start);
    let entry = ordered[0];
    if entry.start != ir.entry {
        return None;
    }
    let next = checked_end(entry)?;
    let mut end = next;
    for block in &ordered[1..] {
        if block.start < end || block.instructions.is_empty() {
            return None;
        }
        end = checked_end_with(block, &modeled)?;
    }
    let fall = ordered[1];
    if fall.start != next
        || target <= next
        || entry.successors.len() != 2
        || !entry.successors.contains(&target)
        || !entry.successors.contains(&next)
    {
        return None;
    }
    let taken = ordered.into_iter().find(|block| block.start == target)?;
    let merge = match (
        ir.blocks.len(),
        taken.successors.as_slice(),
        fall.successors.as_slice(),
    ) {
        (3, [], []) => None,
        (4, [a], [b]) if a == b && ![ir.entry, target, next].contains(a) => Some(
            ir.blocks
                .iter()
                .find(|block| block.start == *a && block.successors.is_empty())?,
        ),
        _ => return None,
    };
    Some(Fork { taken, fall, merge })
}

pub(super) fn incoming_body(block: &crate::ir::IrBlock, merge: u64) -> Option<&[InstructionIr]> {
    let (last, body) = block.instructions.split_last()?;
    match last.effects.as_slice() {
        [
            Effect::Branch {
                target: crate::ir::ControlTarget::Direct { address },
                condition: None,
            },
        ] if *address == merge => Some(body),
        _ if last.address.checked_add(u64::from(last.size))? == merge => Some(&block.instructions),
        _ => None,
    }
}

pub(super) fn returning(block: &crate::ir::IrBlock, intel: bool) -> Option<&[InstructionIr]> {
    if !block.successors.is_empty() {
        return None;
    }
    let (ret, body) = block.instructions.split_last()?;
    match ret.effects.as_slice() {
        [Effect::Return { stack_pop_bytes: 0 }] if intel => (),
        [Effect::RegisterReturn { target }] if !intel && reads(target, "x30") => (),
        _ => return None,
    }
    Some(body)
}

pub(super) fn leaf(ir: &FunctionIr, intel: bool) -> Option<&[InstructionIr]> {
    let [block] = ir.blocks.as_slice() else {
        return None;
    };
    if block.start != ir.entry
        || ir.opaque_count != 0
        || ir.status != crate::analysis::AnalysisStatus::Complete
    {
        return None;
    }
    checked_end(block)?;
    let body = returning(block, intel)?;
    match body {
        [push, mov, inner @ .., pop] if intel && saved_frame(push, mov, pop) => Some(inner),
        _ => Some(body),
    }
}

fn sole_transfer(ir: &FunctionIr, intel: bool, pc: u64) -> bool {
    matches!(leaf(ir,intel), Some([transfer]) if transfer.address == pc)
}

pub(super) fn slot(class: &ObjcClass, offset: u32) -> Option<&ObjcIvar> {
    let end = offset.checked_add(8)?;
    if offset < class.instance_start || end > class.instance_size || offset % 8 != 0 {
        return None;
    }
    let mut overlaps = class.ivars.iter().filter(|f| {
        f.offset
            .is_some_and(|n| n < end && n.saturating_add(f.size) > offset)
    });
    let field = overlaps.next()?;
    (overlaps.next().is_none()
        && field.offset == Some(offset)
        && field.size == 8
        && field.alignment == 8
        && class.ivars.iter().filter(|f| f.name == field.name).count() == 1)
        .then_some(field)
}

pub(super) fn infer<'a>(
    ir: &FunctionIr,
    intel: bool,
    class: &'a ObjcClass,
    method: &ObjcMethod,
) -> Option<Access<'a>> {
    let (receiver, arg, ret) = if intel {
        ("rdi", "rdx", "rax")
    } else {
        ("x0", "x2", "x0")
    };
    let block = ir.blocks.iter().find(|b| b.start == ir.entry)?;
    // Until the first call or overwrite the incoming receiver and argument
    // are known. Never attribute an access via a different object to self.
    let mut next = ir.entry;
    for ins in block.instructions.iter().take(16) {
        if ins.address != next
            || ins.size == 0
            || ins.status != LiftStatus::Exact
            || ins.effects.is_empty()
        {
            return None;
        }
        next = next.checked_add(u64::from(ins.size))?;
        if let [
            Effect::Write {
                destination,
                value: Value::Read { location },
                ..
            },
        ] = ins.effects.as_slice()
        {
            let read = memory(location, receiver);
            let write = memory(destination, receiver);
            if let Some(n) = read.or(write) {
                let offset = u32::try_from(n).ok()?;
                let field = slot(class, offset)?;
                let agrees = method
                    .backing_ivar
                    .as_deref()
                    .map(|name| name == field.name);
                let is_store = write.is_some();
                let ty = field.types.as_deref()?;
                let methods = crate::objc_types::method_types(method.types.as_deref()?)?;
                let scalar = matches!(ty, "q" | "Q");
                let abi = if scalar {
                    field.decoded_type.as_deref()?
                } else {
                    "id"
                };
                let compatible = if is_store {
                    scalar && register(location, arg) && methods == ["void", "id", "SEL", abi]
                } else {
                    (scalar || ty.starts_with("@\""))
                        && register(destination, ret)
                        && methods == [abi, "id", "SEL"]
                };
                let identifier = !field.name.is_empty()
                    && field.name.bytes().enumerate().all(|(i, b)| {
                        b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit())
                    });
                let expression = (compatible
                    && identifier
                    && agrees != Some(false)
                    && sole_transfer(ir, intel, ins.address))
                .then(|| {
                    if is_store {
                        format!("self->{} = arg1;", field.name)
                    } else {
                        format!("return self->{};", field.name)
                    }
                });
                return Some(Access {
                    field: &field.name,
                    offset,
                    size: field.size,
                    instruction: super::hex(ins.address),
                    operation: if is_store { "write" } else { "read" },
                    agrees_with_storage: agrees,
                    expression,
                });
            }
        }
        for effect in &ins.effects {
            match effect {
                Effect::Write {
                    destination: Location::Register { slice },
                    ..
                } if slice.root != receiver && slice.root != arg => (),
                Effect::Write {
                    destination: Location::Memory { .. },
                    ..
                }
                | Effect::StorePair { .. }
                | Effect::Flags { .. }
                | Effect::Nop => (),
                _ => return None,
            }
        }
    }
    None
}
