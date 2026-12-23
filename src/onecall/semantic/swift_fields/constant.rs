//! A method may write a constant without using any arguments. This proves a
//! statement only. Unused arguments and the result type are unknown.
use super::super::access;
use super::{Abi, FieldAccess, Immediate, Method, Proof, SelfAt, transfer};
use crate::{
    ir::{Effect, FunctionIr, Location},
    macho_meta_query::ImageMetadata,
    objc::ObjcClass,
    swift::{NominalLayout, SwiftType},
};

#[cfg(test)]
mod tests;

pub(super) fn infer(
    ir: &FunctionIr,
    arm: bool,
    begin_access: impl Fn(u64) -> bool,
) -> Option<(Proof, u64)> {
    let [block] = ir.blocks.as_slice() else {
        return None;
    };
    // The caller checked graph completeness before lifting. The ABI call
    // makes the lifted IR partial and must be verified individually below.
    if block.start != ir.entry
        || block.instructions.len() > 64
        || ir.opaque_count != 0
        || ir.partial_count > 1
    {
        return None;
    }
    let abi = Abi::new(arm);
    access::checked_end_with(block, |ins| abi.direct_call(ins).is_some())?;
    let body = access::returning(block, !arm)?;
    let entry = abi.entry();
    let mut state = entry.clone();
    let mut proof = Proof {
        write: true,
        ..Default::default()
    };
    let mut constant = None;
    for ins in body {
        // The lifter also emits Value::Constant for ADR/ADRP. An image
        // address can slide at load time, so it cannot prove an integer.
        if arm {
            let word = u32::from_str_radix(ins.bytes.as_str(), 16)
                .ok()?
                .swap_bytes();
            if ins.size != 4 || word & 0x1f00_0000 == 0x1000_0000 {
                return None;
            }
        }
        if let Some(target) = abi.direct_call(ins) {
            if !proof.calls.is_empty() || !begin_access(target) {
                return None;
            }
            proof.call(&mut state, &abi, "_swift_beginAccess", ins.address, None)?;
        } else if let [
            Effect::Write {
                destination: Location::Memory { address, bits: 64 },
                value,
                zero_extend_upper: false,
            },
        ] = ins.effects.as_slice()
            && let Some(SelfAt(offset)) = state.addr(address)
        {
            // Keep this separate from setter stores, which require Input(0).
            // No input registers are seeded on this path.
            if offset != proof.offset? || constant.is_some() {
                return None;
            }
            let Immediate(bits) = state.value(value, &mut proof, ins.address)? else {
                return None;
            };
            constant = Some(bits);
            proof.stores.push(offset);
            proof.record(ins.address);
        } else {
            transfer(&abi, &mut state, &mut proof, ins)?;
        }
    }
    // beginAccess kills volatile registers. An explicit result after that
    // call could mean a second operation that the statement would omit.
    if entry.regs.iter().any(|(r, v)| state.get(r) != Some(*v))
        || abi.result.iter().any(|r| state.get(r).is_some())
    {
        return None;
    }
    proof.returned(&abi, &state)?;
    Some((proof, constant?))
}

pub(super) fn link(
    proof: Proof,
    value: u64,
    md: &ImageMetadata,
    class: &ObjcClass,
    ty: &SwiftType,
) -> Option<FieldAccess> {
    let mut hit = super::link(proof, md, class, ty)?;
    // Check the Swift field ordinal against the independent class metadata
    // vector. A resilient superclass makes this offset runtime-relative.
    let NominalLayout::Stored {
        stored_fields,
        field_offset_vector_words: start,
    } = ty.layout(&md.meta)?
    else {
        return None;
    };
    let positive_words = md.meta.u32(ty.address.checked_add(28)?)?;
    if ty.flags & (1 << 29) != 0
        || start < 10 // 64-bit Darwin class metadata header
        || start.checked_add(stored_fields)? > positive_words
        || stored_fields as usize != ty.fields.len()
        || class.ivars.iter().any(|v| v.offset.is_none())
    {
        return None;
    }
    let index = ty.fields.iter().position(|f| f.name == hit.field)?;
    let slot = class
        .address
        .checked_add((u64::from(start) + index as u64) * 8)?;
    if md.meta.u64(slot)? != u64::from(hit.offset) {
        return None;
    }
    let spelling = &ty.fields[index].type_name.as_ref()?.mangled;
    let ivar = class.ivars.iter().find(|f| f.name == hit.field)?;
    hit.method = Some(typed(
        value,
        &hit.field_type,
        spelling,
        ivar.types.as_deref(),
    )?);
    Some(hit)
}

fn typed(value: u64, field_type: &str, mangled: &str, encoding: Option<&str>) -> Option<Method> {
    let signed = match (field_type, mangled) {
        ("Swift.Int", "Si") | ("Swift.Int64", "s5Int64V") => true,
        ("Swift.UInt", "Su") | ("Swift.UInt64", "s6UInt64V") => false,
        _ => return None,
    };
    if let Some(enc) = encoding.filter(|s| !s.is_empty())
        && enc != if signed { "q" } else { "Q" }
    {
        return None;
    }
    // Decimal text preserves every bit, including UInt64.max in JS clients.
    let literal = if signed {
        (value as i64).to_string()
    } else {
        value.to_string()
    };
    Some(Method::ConstantStore { literal, signed })
}
