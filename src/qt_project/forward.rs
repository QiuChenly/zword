//! A separate target is an inference from a whole moc forwarding path. The
//! dispatcher has already checked the selector, receiver, argv and first edge.
use super::{MetaObject, Method, arm_branch, arm_cond_target, hex};
use crate::function_index::{FunctionIndex, evidence};
use iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Methods = BTreeMap<(u64, u32), (u64, Proof)>;

#[derive(Debug, Serialize)]
pub(super) struct Proof {
    arguments: Vec<Argument>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result_store: Option<String>,
}

#[derive(Debug, Serialize)]
struct Argument {
    slot: usize,
    transfer: &'static str,
    instruction: String,
}

pub(super) fn candidate(
    class: &MetaObject,
    method: &Method,
    proof: Option<Proof>,
) -> Option<Proof> {
    let proof = proof?;
    if method.kind == "signal"
        || method.flags & 0x20 != 0
        || proof.arguments.len() != method.arguments.len()
        || !matches!(
            (method.result.as_str(), proof.result_store.is_some()),
            ("void", false) | ("int" | "uint", true)
        )
    {
        return None;
    }
    for (load, arg) in proof.arguments.iter().zip(&method.arguments) {
        match (load.transfer, arg.ty.as_str()) {
            ("value32", "int" | "uint") | ("indirect", "QString") => (),
            ("value32", ty) if class.enums.iter().filter(|e| e.name == ty).count() == 1 => (),
            _ => return None,
        }
    }
    Some(proof)
}

// Include unproven edges in conflict detection, even for a focused export.
#[derive(Default)]
pub(super) struct Claims {
    seen: BTreeSet<u64>,
    unique: Methods,
    shared: BTreeSet<u64>,
}
impl Claims {
    pub(super) fn observe(&mut self, target: u64, owner: u64, id: u32, proof: Option<Proof>) {
        if !self.seen.insert(target) {
            self.shared.insert(target);
        } else if let Some(proof) = proof {
            self.unique.insert((owner, id), (target, proof));
        }
    }
    pub(super) fn resolve(mut self, index: &FunctionIndex, classes: &[MetaObject]) -> Methods {
        let dispatchers: BTreeSet<_> = classes.iter().filter_map(|c| c.dispatcher).collect();
        self.unique.retain(|_, (pc, _)| {
            !self.shared.contains(pc)
                && !dispatchers.contains(pc)
                && index.at_entry(*pc).is_some_and(|f| {
                    f.has_evidence(evidence::FUNCTION_STARTS)
                        && !f.has_evidence(
                            evidence::IMPORT_THUNK
                                | evidence::HELPER_SIGNATURE
                                | evidence::PLT_PATTERN
                                | evidence::SYMBOL
                                | evidence::EXPORT,
                        )
                        && index.function_name(&f).is_none()
                })
        });
        self.unique
    }
}

// A value load consumes the exact pointer obtained from argv[slot]. Track
// the two maps independently so pair loads can precede either dereference.
#[derive(Default)]
struct Loads {
    pointers: BTreeMap<u32, (usize, u64)>,
    values: BTreeMap<u32, (usize, u64)>,
    count: usize,
}
impl Loads {
    fn pointer(&mut self, dst: u32, offset: u64, pc: u64) -> Option<()> {
        if self.count >= 2
            || !matches!(offset, 8 | 16)
            || self.pointers.contains_key(&dst)
            || self.values.contains_key(&dst)
        {
            return None;
        }
        self.pointers.insert(dst, ((offset / 8) as usize, pc));
        self.count += 1;
        Some(())
    }
    fn value(&mut self, dst: u32, base: u32, pc: u64) -> Option<()> {
        let (slot, _) = self.pointers.remove(&base)?;
        if self.pointers.contains_key(&dst) || self.values.insert(dst, (slot, pc)).is_some() {
            return None;
        }
        Some(())
    }
    fn finish(mut self, registers: [u32; 2], store: Option<u64>) -> Option<Proof> {
        if self.count == 0 {
            return None;
        }
        let mut arguments = Vec::new();
        for (i, reg) in registers.into_iter().take(self.count).enumerate() {
            let (transfer, (slot, pc)) = if let Some(v) = self.values.remove(&reg) {
                ("value32", v)
            } else {
                ("indirect", self.pointers.remove(&reg)?)
            };
            if slot != i + 1 {
                return None;
            }
            arguments.push(Argument {
                slot,
                transfer,
                instruction: hex(pc),
            });
        }
        Some(Proof {
            arguments,
            result_store: store.map(hex),
        })
    }
}

fn memory(i: &Instruction, base: Register, offset: u64) -> bool {
    i.memory_base() == base
        && i.memory_displacement64() == offset
        && i.memory_index() == Register::None
        && i.segment_prefix() == Register::None
}

fn intel_result(after: &[Instruction]) -> Option<(u64, u64)> {
    use Register::{EAX, RBX, RCX, RDI, RDX, RSI};
    let [load, test, skip, store, join, ..] = after else {
        return None;
    };
    let ptr = load.op0_register();
    if load.code() != Code::Mov_r64_rm64
        || load.op1_kind() != OpKind::Memory
        || !memory(load, RBX, 0)
        || !matches!(ptr, RCX | RDX | RSI | RDI)
        || test.code() != Code::Test_rm64_r64
        || test.op0_register() != ptr
        || test.op1_register() != ptr
        || skip.mnemonic() != Mnemonic::Je
        || store.code() != Code::Mov_rm32_r32
        || store.op0_kind() != OpKind::Memory
        || !memory(store, ptr, 0)
        || store.op1_register() != EAX
    {
        return None;
    }
    let dest = skip.near_branch_target();
    (dest == join.ip()
        || (matches!(join.code(), Code::Jmp_rel8_64 | Code::Jmp_rel32_64)
            && join.near_branch_target() == dest))
        .then_some((store.ip(), dest))
}

pub(super) fn intel(
    rows: &[Instruction],
    start: usize,
    site: usize,
    guard: impl Fn(u64) -> bool,
    fail: impl Fn(u64) -> bool,
) -> Option<Proof> {
    use Register::{R8, R9, R10, R11, RAX, RBP, RBX, RCX, RDX, RIP, RSI, RSP};
    let mut body = rows.get(start..site)?;
    let mut loads = Loads::default();
    while let Some((ins, rest)) = body.split_first() {
        let dst = ins.op0_register().full_register();
        if ins.op1_kind() != OpKind::Memory || !matches!(dst, RAX | RSI | RDX | R8 | R9 | R10 | R11)
        {
            break;
        }
        let offset = ins.memory_displacement64();
        if ins.code() == Code::Mov_r64_rm64 && memory(ins, RCX, offset) {
            loads.pointer(dst as u32, offset, ins.ip())?;
        } else if ins.code() == Code::Mov_r32_rm32 && memory(ins, ins.memory_base(), 0) {
            loads.value(dst as u32, ins.memory_base() as u32, ins.ip())?;
        } else {
            break;
        }
        body = rest;
    }
    let at = |pc| rows.binary_search_by_key(&pc, Instruction::ip).ok();
    let (result, exit) = match rows.get(site)?.code() {
        Code::Call_rel32_64 => {
            let [save] = body else {
                return None;
            };
            // argv must survive the call in a callee-saved register.
            if save.mnemonic() != Mnemonic::Mov
                || save.op0_register() != RBX
                || save.op1_register() != RCX
            {
                return None;
            }
            let (store, dest) = intel_result(rows.get(site + 1..)?)?;
            let join = at(dest)?;
            if rows.get(join + 7)?.code() != Code::Retnq {
                return None;
            }
            (Some(store), rows.get(join..join + 7)?)
        }
        Code::Jmp_rel32_64 | Code::Jmp_rel8_64 => (None, body),
        _ => return None,
    };
    let [slot, load, cmp, branch, adjust, pop, frame] = exit else {
        return None;
    };
    if slot.code() != Code::Mov_r64_rm64
        || slot.op0_register() != RAX
        || slot.memory_base() != RIP
        || slot.segment_prefix() != Register::None
        || !guard(slot.ip_rel_memory_address())
        || load.code() != Code::Mov_r64_rm64
        || load.op0_register() != RAX
        || !memory(load, RAX, 0)
        || cmp.code() != Code::Cmp_r64_rm64
        || cmp.op0_register() != RAX
        || cmp.memory_base() != RBP
        || cmp.memory_index() != Register::None
        || cmp.segment_prefix() != Register::None
        || branch.mnemonic() != Mnemonic::Jne
        || adjust.mnemonic() != Mnemonic::Add
        || adjust.op0_register() != RSP
        || !matches!(
            adjust.op1_kind(),
            OpKind::Immediate8to64 | OpKind::Immediate32to64
        )
        || pop.mnemonic() != Mnemonic::Pop
        || pop.op0_register() != RBX
        || frame.mnemonic() != Mnemonic::Pop
        || frame.op0_register() != RBP
    {
        return None;
    }
    let failure = rows.get(at(branch.near_branch_target())?)?;
    if failure.code() != Code::Call_rel32_64 || !fail(failure.near_branch_target()) {
        return None;
    }
    loads.finish([RSI as u32, RDX as u32], result)
}

fn arm_result(words: &BTreeMap<u64, u32>, pc: u64) -> Option<(u64, u64)> {
    let load = *words.get(&pc)?;
    let ptr = load & 31;
    let test = *words.get(&pc.checked_add(4)?)?;
    let store = pc.checked_add(8)?;
    let join = pc.checked_add(12)?;
    // Load argv[0] from saved X19, skip the W0 store when it is null.
    if load & !31 != 0xf940_0260
        || !(8..=17).contains(&ptr)
        || test & 0xff00_001f != 0xb400_0000 | ptr
        || *words.get(&store)? != 0xb900_0000 | (ptr << 5)
    {
        return None;
    }
    let dest = arm_cond_target(test, pc + 4)?;
    (dest == join || arm_branch(*words.get(&join)?, join) == Some((dest, false)))
        .then_some((store, dest))
}

pub(super) fn arm(
    words: &BTreeMap<u64, u32>,
    start: u64,
    site: u64,
    guard: impl Fn(u64) -> bool,
    fail: impl Fn(u64) -> bool,
) -> Option<Proof> {
    let mut pc = start;
    let mut loads = Loads::default();
    while pc < site {
        let ins = *words.get(&pc)?;
        let dst = ins & 31;
        if !matches!(dst, 1 | 2 | 8..=17) {
            break;
        }
        if ins & 0xffc0_03e0 == 0xf940_0060 {
            // LDR Xt, [X3, #slot]
            loads.pointer(dst, u64::from((ins >> 10) & 4095) * 8, pc)?;
        } else if ins & 0xffff_83e0 == 0xa940_8060 {
            // LDP Xt, Xt2, [X3, #8]
            let second = (ins >> 10) & 31;
            if !matches!(second, 1 | 2 | 8..=17) {
                return None;
            }
            loads.pointer(dst, 8, pc)?;
            loads.pointer(second, 16, pc)?;
        } else if ins & 0xffff_fc00 == 0xb940_0000 {
            // LDR Wt, [Xn]
            loads.value(dst, (ins >> 5) & 31, pc)?;
        } else {
            break;
        }
        pc = pc.checked_add(4)?;
    }
    let (_, call) = arm_branch(*words.get(&site)?, site)?;
    let result = if call {
        // mov x19, x3 must precede the call, before X3 becomes volatile.
        if pc.checked_add(4)? != site || *words.get(&pc)? != 0xaa03_03f3 {
            return None;
        }
        let (store, join) = arm_result(words, site.checked_add(4)?)?;
        if *words.get(&join.checked_add(36)?)? != 0xd65f_03c0 {
            return None;
        }
        pc = join;
        Some(store)
    } else {
        if let Some((dest, false)) = arm_branch(*words.get(&pc)?, pc) {
            if dest <= pc || dest >= site {
                return None;
            }
            pc = dest;
        }
        if site.checked_sub(pc)? != 36 {
            return None;
        }
        None
    };
    // Guard, compare, failure edge, restore pairs and stack adjustment.
    let w = |i: u64| words.get(&(pc + i * 4)).copied();
    let page = w(1)?;
    let load = w(2)?;
    if w(0)? & 0xffc0_03ff != 0xf940_03e8
        || page & 0x9f00_001f != 0x9000_0009
        || load & 0xffc0_03ff != 0xf940_0129
        || w(3)? != 0xf940_0129
        || w(4)? != 0xeb08_013f
        || w(5)? & 0xff00_001f != 0x5400_0001
        || w(6)? & 0xffc0_7fff != 0xa940_7bfd
        || w(7)? & 0xffc0_7fff != 0xa940_4ff4
        || w(8)? & 0xffc0_03ff != 0x9100_03ff
    {
        return None;
    }
    let imm = ((page >> 29) & 3) | (((page >> 5) & 0x7ffff) << 2);
    let base =
        ((pc + 4) & !4095).checked_add_signed(super::signed_branch_offset(imm, 21) * 4096)?;
    let failure = arm_cond_target(w(5)?, pc + 20)?;
    let (target, true) = arm_branch(*words.get(&failure)?, failure)? else {
        return None;
    };
    if !guard(base.checked_add(u64::from((load >> 10) & 4095) * 8)?) || !fail(target) {
        return None;
    }
    loads.finish([1, 2], result)
}

#[cfg(test)]
#[path = "forward/tests.rs"]
mod tests;
