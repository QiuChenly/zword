//! Prove NSString bridges from both Swift String words, the receiver's offset
//! slot and the ownership calls. Append also requires a separate inout copy.
use super::super::{access, hex};
use super::{
    Abi, Appended, BridgedResult, Converted, Field, Frame, Immediate, Input, IvarOffset,
    ObjcReceiver, Proof, Saved, State, identifier, link, transfer, unique,
};
use crate::{
    image::Image,
    ir::{ControlTarget, Effect, FunctionIr, InstructionIr, Location, Value},
    macho_meta::{MetaStatus, pointer_source},
    macho_meta_query::ImageMetadata,
    objc::{ObjcClass, ObjcMethod},
};
use serde_json::{Value as Json, json};

const FOUNDATION: &str = "/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation";
const CORE: &str = "/usr/lib/swift/libswiftCore.dylib";
const FROM: &str = "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ";
const TO: &str = "_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF";
const APPEND: &str = "_$sSS6appendyySSF";
const BEGIN: &str = "_swift_beginAccess";
const RETAIN: &str = "_swift_bridgeObjectRetain";
const RELEASE: &str = "_swift_bridgeObjectRelease";
const RETURN: &str = "_objc_autoreleaseReturnValue";

fn provider(symbol: &str) -> Option<&'static str> {
    match symbol {
        FROM | TO => Some(FOUNDATION),
        APPEND | BEGIN | RETAIN | RELEASE => Some(CORE),
        RETURN => Some("/usr/lib/libobjc.A.dylib"),
        _ => None,
    }
}

// Accept a PC-relative load or a page register plus immediate. This is the
// sole place an address can turn into a field offset. The observer verifies
// that the referenced slot belongs to this receiver and reads its value.
fn slot_load<'a>(state: &State<'_>, ins: &'a InstructionIr, abi: &Abi) -> Option<(&'a str, u64)> {
    let [
        Effect::Write {
            destination: Location::Register { slice },
            zero_extend_upper: false,
            value: Value::Read { location },
        },
    ] = ins.effects.as_slice()
    else {
        return None;
    };
    let Location::Memory {
        address: a,
        bits: 64,
    } = location.as_ref()
    else {
        return None;
    };
    if slice.low_bit != 0
        || slice.bits != 64
        || !abi.writable(slice.root.as_str())
        || slice.root == abi.sp
        || a.segment.is_some()
        || a.index.is_some()
        || a.linear_bits.is_some()
        || a.address_bits != 64
    {
        return None;
    }
    let slot = match (abi.arm, &a.base, a.absolute) {
        (false, None, Some(address)) if a.displacement == 0 => address,
        (true, Some(base), None) => {
            let Immediate(address) = state.reg(base)? else {
                return None;
            };
            address.checked_add_signed(a.displacement)?
        }
        _ => return None,
    };
    Some((slice.root.as_str(), slot))
}

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Append,
    Get,
    Set,
}

struct Bridge {
    field: Proof,
    slot: u64,
    slot_instruction: u64,
    calls: Vec<Json>,
}

fn return_stub(ir: &FunctionIr, block: &crate::ir::IrBlock, arm: bool) -> Option<u64> {
    let last = block.instructions.last()?;
    let [
        Effect::Branch {
            target: ControlTarget::Direct { address: tail },
            condition: None,
        },
    ] = last.effects.as_slice()
    else {
        return None;
    };
    if block.successors.as_slice() != [*tail] || *tail == ir.entry {
        return None;
    }
    // Reachable disassembly can include the import stub as a second block.
    // Only that exact terminal block is accounted for by the independent
    // argument-preserving stub and fixup verification at resolve(tail).
    if ir.blocks.len() != 1 {
        let stub = ir.blocks.iter().find(|b| b.start == *tail)?;
        if ir.blocks.len() != 2
            || !stub.successors.is_empty()
            || stub.instructions.len() != if arm { 3 } else { 1 }
            || stub.instructions.iter().enumerate().any(|(i, ins)| {
                let size = if arm { 4 } else { 6 };
                stub.start.checked_add(i as u64 * size) != Some(ins.address)
                    || u64::from(ins.size) != size
            })
        {
            return None;
        }
    }
    Some(*tail)
}

fn prove<'a>(
    ir: &FunctionIr,
    arm: bool,
    operation: Operation,
    lookup: impl Fn(u64) -> Option<i64>,
    resolve: impl Fn(u64) -> Option<(&'a str, &'a str)>,
) -> Option<Bridge> {
    use Operation::*;
    let block = ir.blocks.iter().find(|b| b.start == ir.entry)?;
    let abi = Abi::new(arm);
    if block.instructions.len() > 64 || ir.opaque_count != 0 {
        return None;
    }
    access::checked_end_with(block, |ins| abi.direct_call(ins).is_some())?;
    let (last, body) = block.instructions.split_last()?;
    let tail = if operation == Set {
        if ir.blocks.len() != 1 {
            return None;
        }
        access::returning(block, !arm)?;
        None
    } else {
        Some(return_stub(ir, block, arm)?)
    };
    let mut original = abi.entry();
    // The bridge receives self in the ObjC ABI. Its Swift context register
    // is just a preserved register until it becomes the inout String address.
    original.regs.insert(abi.receiver, Saved(abi.receiver));
    let mut state = original.clone();
    state.regs.insert(abi.args[0], ObjcReceiver);
    if operation != Get {
        state.regs.insert(abi.args[2], super::ObjcArgument);
    }
    let mut field = Proof {
        write: operation == Set,
        ..Default::default()
    };
    let mut slot = None;
    let mut calls = Vec::new();
    for ins in body {
        if let Some((reg, addr)) = slot_load(&state, ins, &abi) {
            if slot.is_some() || calls.len() != usize::from(operation != Get) {
                return None;
            }
            let offset = lookup(addr)?;
            state.regs.insert(reg, IvarOffset(offset));
            slot = Some((addr, ins.address, offset));
            continue;
        }
        let Some(target) = abi.direct_call(ins) else {
            transfer(&abi, &mut state, &mut field, ins)?;
            continue;
        };
        let (symbol, library) = resolve(target)?;
        if library != provider(symbol)? || state.sp(&abi)?.rem_euclid(16) != if arm { 0 } else { 8 }
        {
            return None;
        }
        let [a, b, _, _] = abi.args.map(|r| state.get(r));
        let mut result = [None, None];
        match (operation, calls.len(), symbol) {
            (Set | Append, 0, FROM) if a == Some(super::ObjcArgument) => {
                // A setter transfers the two new words into storage. Append
                // keeps its argument alive until the subsequent release.
                result = if operation == Set {
                    [Some(Input(0)), Some(Input(1))]
                } else {
                    [Some(Converted(0)), Some(Converted(1))]
                };
            }
            (Set | Append, 1, BEGIN) | (Get, 0, BEGIN) => {
                field.call(&mut state, &abi, BEGIN, ins.address, None)?;
                if field.offset? != slot?.2 {
                    return None;
                }
            }
            (Append, 2, RETAIN) | (Get, 1, RETAIN) | (Set, 2, RELEASE) => {
                field.call(&mut state, &abi, symbol, ins.address, None)?;
                if symbol == RETAIN {
                    result[0] = a;
                }
            }
            (Get, 2, TO)
                if [a, b] == [Some(Field(field.offset?)), Some(Field(field.offset? + 8))] =>
            {
                result[0] = Some(BridgedResult)
            }
            (Get, 3, RELEASE) if a == Some(Field(field.offset? + 8)) => (),
            (Append, 3, APPEND) if [a, b] == [Some(Converted(0)), Some(Converted(1))] => {
                let Frame(lo) = state.get(abi.receiver)? else {
                    return None;
                };
                let hi = lo.checked_add(8)?;
                let base = field.offset?;
                if lo < state.sp(&abi)?
                    || hi >= 0
                    || state.stack.get(&lo) != Some(&Field(base))
                    || state.stack.get(&hi) != Some(&Field(base + 8))
                {
                    return None;
                }
                state.stack.insert(lo, Appended(0));
                state.stack.insert(hi, Appended(1));
            }
            (Append, 4, RELEASE) if a == Some(Converted(1)) => (),
            (Append, 5, TO) if [a, b] == [Some(Appended(0)), Some(Appended(1))] => {
                result[0] = Some(BridgedResult)
            }
            (Append, 6, RELEASE) if a == Some(Appended(1)) => (),
            _ => return None,
        }
        calls.push(json!({"instruction":hex(ins.address),"symbol":symbol,"provider":library,"target":hex(target)}));
        state
            .regs
            .retain(|r, _| *r == abi.sp || abi.saved.contains(r));
        for (reg, word) in abi.result.into_iter().zip(result) {
            if let Some(word) = word {
                state.regs.insert(reg, word);
            }
        }
    }
    let count = match operation {
        Get => 4,
        Set => 3,
        Append => 7,
    };
    if calls.len() != count || original.regs.iter().any(|(r, v)| state.get(r) != Some(*v)) {
        return None;
    }
    if let Some(target) = tail {
        let (symbol, library) = resolve(target)?;
        if symbol != RETURN
            || library != provider(RETURN)?
            || state.get(abi.args[0]) != Some(BridgedResult)
        {
            return None;
        }
        calls.push(json!({"instruction":hex(last.address),"symbol":symbol,"provider":library,"target":hex(target),"tail":true}));
    }
    let (slot, slot_instruction, _) = slot?;
    Some(Bridge {
        field,
        slot,
        slot_instruction,
        calls,
    })
}

// Objective-C's typed backing_ivar link is for pointer-sized storage. For
// a two-word Swift String, the raw V attribute can still contradict the code.
fn string_storage(attributes: &str) -> Option<Option<&str>> {
    let mut attrs = attributes.split(',');
    if attrs.next()? != "T@\"NSString\"" {
        return None;
    }
    let mut backing = None;
    for attr in attrs {
        if let Some(name) = attr.strip_prefix('V')
            && (name.is_empty() || backing.replace(name).is_some())
        {
            return None;
        }
    }
    Some(backing)
}

pub(in crate::onecall::semantic) fn string_bridge(
    image: &Image,
    md: &ImageMetadata,
    ir: &FunctionIr,
    class: &ObjcClass,
    method: &ObjcMethod,
) -> Option<Json> {
    use Operation::*;
    if !class.swift || class.status != MetaStatus::Complete {
        return None;
    }
    let types = crate::objc_types::method_types(method.types.as_deref()?)?;
    let (operation, label, declared) = if let Some(name) = method.property.as_deref() {
        let prop = unique(class.properties.iter().filter(|p| p.name == name))?;
        let declared = string_storage(&prop.attributes)?;
        if types == ["id", "id", "SEL"] {
            (Get, name, declared)
        } else if types == ["void", "id", "SEL", "id"] {
            (Set, name, declared)
        } else {
            return None;
        }
    } else if types == ["id", "id", "SEL", "id"] {
        (Append, method.selector.strip_suffix(':')?, None)
    } else {
        return None;
    };
    if !identifier(label) {
        return None;
    }
    let table = image.macho_fixups()?;
    let bridge = prove(
        ir,
        md.meta.is_arm64(),
        operation,
        |slot| {
            let f = unique(class.ivars.iter().filter(|f| f.offset_slot == Some(slot)))?;
            let n = f.offset?;
            (slot % 8 == 0 && f.size == 16 && md.meta.u64(slot)? == u64::from(n))
                .then_some(i64::from(n))
        },
        |target| crate::swift::verified_import(image, &md.meta, &table, target),
    )?;
    let pointers = pointer_source(&md.meta, Some(&table));
    let descriptor = pointers.read_ptr(class.address.checked_add(64)?).target()?;
    let ty = unique(md.swift.types.iter().filter(|t| t.address == descriptor))?;
    if ty.kind != "class" || ty.generic || ty.status != MetaStatus::Complete {
        return None;
    }
    let swift_owner =
        crate::onecall::import_view::line(ty.qualified_name.as_deref().or(ty.name.as_deref())?)?;
    let hit = link(bridge.field, md, class, ty)?;
    if hit.field_type != "Swift.String"
        || declared.is_some_and(|name| name != hit.field)
        || method
            .backing_ivar
            .as_ref()
            .is_some_and(|v| v != &hit.field)
    {
        return None;
    }
    let expression = match operation {
        Append => format!(
            "func {label}(_ arg1: String) -> String {{\n    return self.{} + arg1\n}}",
            hit.field
        ),
        Get => format!("get {{ return self.{} }}", hit.field),
        Set => format!("set {{ self.{} = newValue }}", hit.field),
    };
    let instructions: Vec<_> = hit.instructions.into_iter().map(hex).collect();
    Some(
        json!({"kind":"swift_method", "language":"swift", "basis":"swift_string_bridge_ir", "expression":expression,
        "swift_descriptor":hex(descriptor), "swift_owner":swift_owner,
        "field":hit.field,"field_type":hit.field_type,"offset":hit.offset,"size":hit.size,"signature_inferred":true,
        "bridge_operation": match operation { Get => "getter", Set => "setter", Append => "append" },
        "field_access":{"field":hit.field,"operation":hit.access,"size":hit.size,"offset":hit.offset,"instruction":instructions.first()},
        "instructions":instructions,"calls":bridge.calls,"offset_slot":hex(bridge.slot),"offset_instruction":hex(bridge.slot_instruction)}),
    )
}
