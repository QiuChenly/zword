//! The floats-and-saves layer (`PassSet::FLOATS_AND_SAVES`,
//! docs/pseudocode-semantics.md "Floating-point calls and frame saves").
//!
//! - System V AMD64 floating-point arguments. The convention numbers its
//!   XMM argument registers by value class, not by argument position, so
//!   the recovery before the layer showed no XMM argument at a call and the
//!   function stayed partial for it. Under the layer the builder lists the
//!   XMM registers that hold a value the text does not show otherwise at a
//!   call (`xmm_results::Sites`), and call recovery shows them after the
//!   integer arguments where the callee's evidence says it takes them: a
//!   declared prototype, or the callee's own reads of XMM0-XMM7
//!   (`CalleeSource::float_argument_reads`). See
//!   `calls::sysv_float_arguments`.
//! - Alignment pushes. An x86-64 compiler realigns the stack with a push of
//!   a register it does not save (`push rax`), and drops the slot again by
//!   a pop into a dead register or by `add rsp, 8`. The push stored the
//!   register's entry value to a slot nothing reads, which printed as
//!   `local_18 = rax;`. A push of a register the convention does not
//!   preserve, in the entry block, whose slot nothing printed reads, whose
//!   address the function does not let go of and whose value no call takes
//!   as a stack argument, is hidden as a save is
//!   (`emit::hide_saves`), and the text says so. Where the pop that drops
//!   the slot is into the integer return register (`pop rax` before a
//!   `ret`), the return observes the register's own entry value, which is
//!   no result ([`restore_popped_returns`]).
//! - Microsoft x64 saves of XMM6-XMM15. The convention preserves the low
//!   128 bits of these registers; a prologue stores their entry values to
//!   the frame and the epilogue loads them back. Such a store, in the entry
//!   block, of the whole register, to a slot nothing printed reads and
//!   whose address does not escape, is hidden as the saves of the integer
//!   preserved registers are, when the function's x64 unwind codes say the
//!   register is saved (`UWOP_SAVE_XMM128`, `CalleeSource::
//!   saved_vector_registers`) or the function has no unwind entry and loads
//!   the slot back whole.

use super::hir::{Function, Op, RetLoc, Terminator, ValueId};
use super::origin::InsnIx;
use crate::ir::{CallConvention, FunctionIr};
use crate::ssa::Variable;

/// The 64-bit general register a one-byte `push r64` (`50+r`, with
/// `41 50+r` for R8-R15) stores, from the instruction's bytes.
fn pushed_register(bytes: &str) -> Option<&'static str> {
    const LOW: [&str; 8] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi"];
    const HIGH: [&str; 8] = ["r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
    let byte = |at: usize| u8::from_str_radix(bytes.get(at..at + 2)?, 16).ok();
    match bytes.len() {
        2 => {
            let opcode = byte(0)?;
            (0x50..=0x57)
                .contains(&opcode)
                .then(|| LOW[usize::from(opcode - 0x50)])
        }
        4 if byte(0)? == 0x41 => {
            let opcode = byte(2)?;
            (0x50..=0x57)
                .contains(&opcode)
                .then(|| HIGH[usize::from(opcode - 0x50)])
        }
        _ => None,
    }
}

/// The instructions of `function` (by index) that push a 64-bit general
/// register, with the register: the stores the layer may take for
/// alignment pushes. Only x86-64 code has them.
pub(crate) fn pushes(ir: &FunctionIr, function: &Function) -> Vec<(InsnIx, &'static str)> {
    let mut found = Vec::new();
    for (index, insn) in function.insns.iter().enumerate() {
        // `push r64` is one byte, or two with a REX prefix.
        if insn.size > 2 {
            continue;
        }
        let Some(instruction) = ir
            .blocks
            .get(insn.ir_block as usize)
            .and_then(|block| block.instructions.get(insn.ir_index as usize))
        else {
            continue;
        };
        if instruction.address != insn.address {
            continue;
        }
        if let Some(register) = pushed_register(instruction.bytes.as_str()) {
            found.push((index as InsnIx, register));
        }
    }
    found
}

/// Whether `id` is the store of an alignment push: a push (one of
/// `pushes`) of a register the convention does not preserve, of that
/// register's entry value, in the entry block. What reads its slot is the
/// caller's to check.
pub(crate) fn alignment_push(
    function: &Function,
    id: ValueId,
    convention: CallConvention,
    pushes: &[(InsnIx, &'static str)],
) -> Option<String> {
    let Op::Store { v, .. } = function.value(id).op else {
        return None;
    };
    let Op::LiveIn(var) = function.value(v).op else {
        return None;
    };
    let Some(Variable::Register { root }) =
        function.vars.get(usize::from(var)).map(|var| &var.variable)
    else {
        return None;
    };
    if function.value(v).bits != 64
        || convention.preserves_register(root)
        || !function.blocks.first()?.body.contains(&id)
    {
        return None;
    }
    let instruction = *function
        .origins
        .members(function.value(id).origin)
        .first()?;
    pushes
        .iter()
        .any(|&(at, register)| at == instruction && register == root)
        .then(|| root.clone())
}

/// The floats-and-saves layer: a return that observes, in the integer
/// return register, what a pop loaded from the slot of an alignment push
/// of that same register ([`alignment_push`]) observes the register's
/// entry value, which `summary::returned_value` takes for no result. The
/// slot must be written by that push alone and its address must not
/// escape; as for a hidden save, no access through another pointer is
/// assumed to reach it. Returns how many observations were changed.
pub(crate) fn restore_popped_returns(
    ir: &FunctionIr,
    function: &mut Function,
    convention: CallConvention,
) -> usize {
    if !matches!(
        convention,
        CallConvention::SysvAmd64 | CallConvention::MicrosoftX64
    ) {
        return 0;
    }
    let Some(sp) = function
        .vars
        .iter()
        .position(|var| matches!(&var.variable, Variable::Register { root } if root == "rsp"))
    else {
        return 0;
    };
    let sp = sp as super::hir::VarId;
    // Only a return that observes, in the integer return register, a
    // 64-bit load of a frame slot below the entry stack pointer asks for
    // the pushes.
    let observed: Vec<(usize, usize, ValueId)> = function
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(block, value)| match &value.term {
            Terminator::Return { values, .. } => values
                .iter()
                .enumerate()
                .filter_map(|(position, &(loc, value))| match loc {
                    RetLoc::Integer(var) if function.var_is(var, "rax") => {
                        let loaded = function.value(value);
                        let Op::Load { addr, .. } = loaded.op else {
                            return None;
                        };
                        (loaded.bits == 64
                            && super::calls::entry_stack_offset(function, addr, sp)
                                .is_some_and(|offset| offset < 0))
                        .then_some((block, position, value))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    if observed.is_empty() {
        return 0;
    }
    let pushes = pushes(ir, function);
    let frame = super::calls::Frame::new(function, sp);
    // The offsets every store of the function writes, by store.
    let stores: Vec<(ValueId, i64, i64)> = function
        .values
        .iter()
        .enumerate()
        .filter_map(|(id, value)| match value.op {
            Op::Store { addr, v, .. } => Some((
                id as ValueId,
                super::calls::entry_stack_offset(function, addr, sp)?,
                i64::from(function.value(v).bits.div_ceil(8)),
            )),
            _ => None,
        })
        .collect();
    let mut changed = 0;
    for (block, position, load) in observed {
        let Op::Load { addr, .. } = function.value(load).op else {
            continue;
        };
        let Some(offset) = super::calls::entry_stack_offset(function, addr, sp) else {
            continue;
        };
        if function.value(load).bits != 64 || frame.escapes(offset) {
            continue;
        }
        let writers: Vec<&(ValueId, i64, i64)> = stores
            .iter()
            .filter(|&&(_, at, bytes)| at < offset + 8 && offset < at + bytes)
            .collect();
        let &[&(store, at, 8)] = writers.as_slice() else {
            continue;
        };
        if at != offset {
            continue;
        }
        let Some(root) = alignment_push(function, store, convention, &pushes) else {
            continue;
        };
        if root != "rax" {
            continue;
        }
        let Op::Store { v, .. } = function.value(store).op else {
            continue;
        };
        if let Terminator::Return { values, .. } = &mut function.blocks[block].term {
            values[position].1 = v;
            changed += 1;
        }
    }
    changed
}

/// Whether the entry block of `function` stores the entry value of one of
/// XMM6-XMM15 whole: only then is the callee source asked what the unwind
/// codes save (`CalleeSource::saved_vector_registers`).
pub(crate) fn saves_vector_registers(function: &Function) -> bool {
    let Some(entry) = function.blocks.first() else {
        return false;
    };
    entry.body.iter().any(|&id| {
        let Op::Store { v, .. } = function.value(id).op else {
            return false;
        };
        let Op::LiveIn(var) = function.value(v).op else {
            return false;
        };
        function.value(v).bits == 128
            && matches!(
                function.vars.get(usize::from(var)).map(|var| &var.variable),
                Some(Variable::Register { root }) if root
                    .strip_prefix("xmm")
                    .and_then(|number| number.parse::<u8>().ok())
                    .is_some_and(|number| (6..16).contains(&number))
            )
    })
}

/// The floats-and-saves layer's places for System V AMD64 (`xmm_results::
/// sites_from` of `entries`): the XMM registers listed at a call or a jump
/// out of the function only where an instruction of the function wrote one
/// of them for it (`xmm_results::WRITTEN`). An entry value or an earlier
/// call's result alone is as often scratch the call hands on, and call
/// recovery asks the callee about a call only when the caller wrote one of
/// its XMM registers (`calls::sysv_float_arguments`): listing the others
/// would only make the builder keep values no text shows.
pub(crate) fn written_sites(entries: &[super::xmm_results::Hidden]) -> super::xmm_results::Sites {
    let mut sites = super::xmm_results::sites_from(entries);
    let written: std::collections::BTreeSet<u64> = entries
        .iter()
        .filter(|entry| {
            entry.kind == super::hir::IssueKind::FloatCallArgumentNotRendered
                && entry.origins & super::xmm_results::WRITTEN != 0
        })
        .map(|entry| entry.site)
        .collect();
    sites.arguments.retain(|site, _| written.contains(site));
    sites.spare.retain(|site, _| written.contains(site));
    sites
}

/// [`written_sites`] for the Objective-C source layer (System V AMD64
/// and AAPCS64): the places also keep an argument register whose value the
/// text does not show when it is a load into the register (`WRITTEN`) or a
/// call result (`RESULT`) of a selector call whose declared return is a
/// point, size or rect (`source_call_results`). The call recovery of the
/// source layer limits the float bank to the receiving selector's declared
/// parameters (and skips registers an instruction read), so a returned
/// aggregate half is shown only where it is passed as an argument.
pub(crate) fn source_written_sites(
    entries: &[super::xmm_results::Hidden],
) -> super::xmm_results::Sites {
    let mut sites = super::xmm_results::sites_from(entries);
    let observed: std::collections::BTreeSet<u64> = entries
        .iter()
        .filter(|entry| {
            entry.kind == super::hir::IssueKind::FloatCallArgumentNotRendered
                && entry.origins & (super::xmm_results::WRITTEN | super::xmm_results::RESULT) != 0
        })
        .map(|entry| entry.site)
        .collect();
    sites.arguments.retain(|site, _| observed.contains(site));
    sites.spare.retain(|site, _| observed.contains(site));
    sites
}

/// The floating-point result registers of the selector calls of `ir`,
/// by call instruction address (`Sites::call_results`): the Objective-C
/// source layer's declared return types `NSPoint`/`CGPoint`/`NSSize`/
/// `CGSize` (two `double`s).
///
/// Only a direct System V AMD64 `objc_msgSend` message send lists the two
/// XMM result registers of a 16-byte aggregate. The selector comes from
/// `CalleeSource::objc_selector` at the selector register (`rsi`) value
/// loaded in the same block (`source_selector_slot`). The return type is
/// the built-in SDK declaration (`objc_api::all_methods`) for that
/// selector, required to agree across every declared class; a 32-byte
/// aggregate (`NSRect`/`CGRect`) returns in memory and lists nothing.
///
/// On AAPCS64 the HFA result of a selector call (`V0-V1` for a point or
/// size, `V0-V3` for a rect) is listed for both selector stubs and direct
/// sends: the Source layer's ARM64 float bank is limited to the registers
/// the receiving selector's declared parameters consume and skips values
/// an instruction already read, so the aggregate halves reach only the
/// call that takes them as arguments (the Swift source layer groups them
/// into the declared struct initializer). System V selector-stub results
/// stay unlisted: on x64 the compiler reaches the direct `objc_msgSend`
/// entry instead. Every other call and every earlier profile keeps an
/// empty map.
pub(crate) fn source_call_results(
    ir: &FunctionIr,
    convention: super::xmm_results::FloatConvention,
    callees: &dyn super::calls::CalleeSource,
) -> std::collections::BTreeMap<u64, u8> {
    use super::xmm_results::FloatConvention;
    let mut results = std::collections::BTreeMap::new();
    for block in &ir.blocks {
        for (position, instruction) in block.instructions.iter().enumerate() {
            let address = instruction.effects.iter().find_map(|effect| {
                let target = match effect {
                    crate::ir::Effect::Call { target }
                    | crate::ir::Effect::AbiCall { target, .. } => target,
                    _ => return None,
                };
                match target {
                    crate::ir::ControlTarget::Direct { address } => Some(*address),
                    crate::ir::ControlTarget::Indirect { .. } => None,
                }
            });
            let Some(address) = address else {
                continue;
            };
            let (selector, direct_send) = match callees.objc_selector(address) {
                Some(selector) => (selector, false),
                None => match message_send_selector(
                    &block.instructions[..position],
                    convention,
                    callees,
                    address,
                ) {
                    Some(selector) => (selector, true),
                    None => continue,
                },
            };
            let mut members: Option<usize> = None;
            let mut conflict = false;
            for method in super::objc_api::all_methods()
                .iter()
                .filter(|method| method.selector == selector.as_str())
            {
                let count = match method.returns {
                    "NSPoint" | "CGPoint" | "NSSize" | "CGSize" => 2,
                    "NSRect" | "CGRect" => 4,
                    _ => 0,
                };
                match members {
                    Some(previous) if previous != count => {
                        conflict = true;
                        break;
                    }
                    _ => members = Some(count),
                }
            }
            if conflict {
                continue;
            }
            let mask = match (convention, members) {
                (FloatConvention::SysVAmd64, Some(2)) if direct_send => 0b11,
                (FloatConvention::Aapcs64, Some(2)) => 0b11,
                (FloatConvention::Aapcs64, Some(4)) => 0b1111,
                _ => 0,
            };
            if mask != 0 {
                results.insert(instruction.address, mask);
            }
        }
    }
    results
}

/// The selector a direct `objc_msgSend` message send at `address` passes in
/// the convention's selector register (`rsi` on System V AMD64, `x1` on
/// AAPCS64), loaded earlier in the same block from a selector reference
/// slot (`CalleeSource::objc_selector`). `None` for other callees or when
/// the selector register's value is not a slot the callee source names.
fn message_send_selector(
    before: &[crate::ir::InstructionIr],
    convention: super::xmm_results::FloatConvention,
    callees: &dyn super::calls::CalleeSource,
    address: u64,
) -> Option<String> {
    use super::xmm_results::FloatConvention;
    let name = callees.name(address)?;
    let name = name.strip_prefix('_').unwrap_or(name.as_str());
    // `_stret` returns its aggregate in memory and takes its selector in a
    // different register; the plain sends take it second.
    if !matches!(
        name,
        "objc_msgSend" | "objc_msgSendSuper" | "objc_msgSendSuper2" | "objc_msgSend_fpret"
    ) {
        return None;
    }
    let register = match convention {
        FloatConvention::SysVAmd64 => "rsi",
        FloatConvention::Aapcs64 => "x1",
        _ => return None,
    };
    let slot = source_selector_slot(before, register)?;
    callees.objc_selector(slot)
}

/// The selector-reference slot last loaded into `register` by the
/// instructions before a call: a memory read at an absolute address
/// (x86-64 `mov rsi, [rip+disp]`) or through a base register whose page a
/// preceding constant write set (AArch64 `adrp xN, page; ldr x1, [xN,
/// #off]`). A later write that is not such a load ends the answer.
fn source_selector_slot(instructions: &[crate::ir::InstructionIr], register: &str) -> Option<u64> {
    use crate::ir::{Effect, Location, Value};
    let mut constants: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    let mut slot: Option<u64> = None;
    for instruction in instructions {
        for effect in &instruction.effects {
            if matches!(
                effect,
                Effect::Call { .. } | Effect::AbiCall { .. } | Effect::Opaque { .. }
            ) {
                // A call or an unmodeled instruction ends what the registers
                // held before it.
                slot = None;
                constants.clear();
                continue;
            }
            let Effect::Write {
                destination, value, ..
            } = effect
            else {
                continue;
            };
            let Location::Register { slice } = destination else {
                continue;
            };
            if slice.root.as_str() == register {
                slot = if slice.low_bit == 0 && slice.bits == 64 {
                    slot_load(value, &constants)
                } else {
                    None
                };
            }
            let constant = match value {
                Value::Constant { value, bits: 64 } => Some(*value),
                _ => None,
            };
            match constant {
                Some(constant) => {
                    constants.insert(slice.root.as_str().to_owned(), constant);
                }
                None => {
                    constants.remove(slice.root.as_str());
                }
            }
        }
    }
    slot
}

/// The memory slot `value` reads, from its absolute address or from a
/// constant base register recorded in `constants` plus the displacement.
fn slot_load(
    value: &crate::ir::Value,
    constants: &std::collections::BTreeMap<String, u64>,
) -> Option<u64> {
    use crate::ir::{Location, Value};
    let Value::Read { location } = value else {
        return None;
    };
    let Location::Memory { address, .. } = location.as_ref() else {
        return None;
    };
    if let Some(absolute) = address.absolute {
        return Some(absolute);
    }
    if address.index.is_some() {
        return None;
    }
    let base = address.base.as_ref()?;
    let page = *constants.get(base.root.as_str())?;
    Some(page.wrapping_add_signed(address.displacement))
}
