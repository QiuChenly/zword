//! Mach-O x86_64 moc dispatch. The two selectors are QMetaObject::Call (ESI)
//! and the class-local method ID (EDX). Only Call == 0 invokes a method.
use super::{Dispatch, FunctionIndex, forward, indexed_target, invoke_evidence};
use crate::image::Image;
use iced_x86::{
    Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic,
    OpAccess, OpKind, Register,
};
use std::collections::BTreeSet;

struct Switch {
    table: u64,
    count: usize,
    default: u64,
    after_jump: u64,
}

fn cmp_value(ins: &Instruction, selector: Register) -> Option<usize> {
    (matches!(ins.code(), Code::Cmp_rm32_imm8 | Code::Cmp_rm32_imm32)
        && ins.op0_kind() == OpKind::Register
        && ins.op0_register() == selector)
        .then(|| ins.immediate(1) as usize)
}

// Require the complete signed relative table calculation. A nearby RIP load
// alone cannot identify either the index register or the destination base.
fn switch(rows: &[Instruction], selector: Register) -> Option<Switch> {
    let [cmp, guard, copy, lea, load, add, jump, ..] = rows else {
        return None;
    };
    let count = cmp_value(cmp, selector)?.checked_add(1)?;
    let index = copy.op0_register().full_register();
    let base = lea.op0_register();
    let delta = load.op0_register();
    if count > 4096
        || guard.mnemonic() != Mnemonic::Ja
        || !matches!(copy.code(), Code::Mov_rm32_r32 | Code::Mov_r32_rm32)
        || copy.op0_kind() != OpKind::Register
        || copy.op1_kind() != OpKind::Register
        || copy.op1_register() != selector
        || lea.code() != Code::Lea_r64_m
        || lea.memory_base() != Register::RIP
        || base == index
        || base == delta
        || load.code() != Code::Movsxd_r64_rm32
        || load.op1_kind() != OpKind::Memory
        || load.segment_prefix() != Register::None
        || load.memory_base() != base
        || load.memory_index() != index
        || load.memory_index_scale() != 4
        || load.memory_displacement64() != 0
        || !matches!(add.code(), Code::Add_r64_rm64 | Code::Add_rm64_r64)
        || add.op0_kind() != OpKind::Register
        || add.op1_kind() != OpKind::Register
        || add.op0_register() != delta
        || add.op1_register() != base
        || jump.code() != Code::Jmp_rm64
        || jump.op0_kind() != OpKind::Register
        || jump.op0_register() != delta
        || [index, base, delta]
            .iter()
            .any(|r| matches!(r, Register::RDI | Register::RCX | Register::RSP))
        || (selector == Register::ESI && [index, base, delta].contains(&Register::RDX))
    {
        return None;
    }
    Some(Switch {
        table: lea.ip_rel_memory_address(),
        count,
        default: guard.near_branch_target(),
        after_jump: jump.next_ip(),
    })
}

fn instructions(start: u64, bytes: &[u8]) -> Option<Vec<Instruction>> {
    // LC_FUNCTION_STARTS can include trailing jump tables in the extent.
    // Stop at the first proven table, never decode its offsets as opcodes.
    let mut end = start.checked_add(bytes.len() as u64)?;
    let mut decoder = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE);
    let mut rows = Vec::new();
    while decoder.can_decode() && decoder.ip() < end {
        let ins = decoder.decode();
        if ins.is_invalid() || ins.next_ip() > end {
            return None;
        }
        rows.push(ins);
        if ins.code() == Code::Jmp_rm64 && rows.len() >= 7 {
            let seq = &rows[rows.len() - 7..];
            if let Some(s) = switch(seq, Register::ESI).or_else(|| switch(seq, Register::EDX))
                && s.table >= start
                && s.table < end
            {
                if s.table < s.after_jump {
                    return None;
                }
                end = s.table;
            }
        }
    }
    Some(rows)
}

fn position(rows: &[Instruction], pc: u64) -> Option<usize> {
    rows.binary_search_by_key(&pc, Instruction::ip).ok()
}

impl Switch {
    fn targets(
        &self,
        rows: &[Instruction],
        read: &impl Fn(u64, usize) -> Option<Vec<u8>>,
    ) -> Option<Vec<usize>> {
        let len = self.count.checked_mul(4)?;
        position(rows, self.default)?;
        let data = read(self.table, len)?;
        if data.len() != len {
            return None;
        }
        data.chunks_exact(4)
            .map(|chunk| {
                let offset = i32::from_le_bytes(chunk.try_into().ok()?);
                let pc = self.table.checked_add_signed(i64::from(offset))?;
                // No dispatch into the setup, the middle of an instruction or data.
                if pc < self.after_jump {
                    return None;
                }
                position(rows, pc)
            })
            .collect()
    }
}

struct Cases {
    starts: Vec<usize>,
    // Include other Call arms and default blocks as well as method entries.
    boundaries: BTreeSet<usize>,
}

fn cases(
    rows: &[Instruction],
    methods: usize,
    read: impl Fn(u64, usize) -> Option<Vec<u8>>,
) -> Option<Cases> {
    let mut info = InstructionInfoFactory::new();
    let mut boundaries = BTreeSet::new();
    let mut i = 0;
    // Follow the entry path for InvokeMetaMethod. In particular, never select
    // a property switch just because its upper bound matches the method count.
    let invoke = loop {
        let ins = rows.get(i)?;
        if let Some(outer) = switch(&rows[i..], Register::ESI) {
            let targets = outer.targets(rows, &read)?;
            boundaries.insert(position(rows, outer.default)?);
            boundaries.extend(targets[1..].iter().copied());
            break targets[0];
        }
        let test_zero = ins.mnemonic() == Mnemonic::Test
            && ins.op0_register() == Register::ESI
            && ins.op1_register() == Register::ESI;
        let value = cmp_value(ins, Register::ESI);
        if test_zero || value.is_some() {
            let branch = rows.get(i + 1)?;
            let target = position(rows, branch.near_branch_target())?;
            match (value.unwrap_or(0), branch.mnemonic()) {
                (0, Mnemonic::Jne) => {
                    boundaries.insert(target);
                    break i + 2;
                }
                (0, Mnemonic::Je) => {
                    boundaries.insert(i + 2);
                    break target;
                }
                (_, Mnemonic::Je) => {
                    boundaries.insert(target);
                    i += 2;
                    continue;
                }
                _ => return None,
            }
        }
        if ins.flow_control() != FlowControl::Next
            || info.info(ins).used_registers().iter().any(|r| {
                matches!(
                    r.register().full_register(),
                    Register::RSI | Register::RDX | Register::RDI | Register::RCX
                ) && !matches!(r.access(), OpAccess::Read | OpAccess::CondRead)
            })
        {
            return None;
        }
        i += 1;
    };
    let local = switch(rows.get(invoke..)?, Register::EDX)?;
    if local.count != methods {
        return None;
    }
    let starts = local.targets(rows, &read)?;
    boundaries.insert(position(rows, local.default)?);
    // Shared property/default entries and duplicated IDs do not establish
    // a distinct local method block. Do not attribute their calls to a row.
    if boundaries
        .range(invoke..position(rows, local.after_jump)?)
        .next()
        .is_some()
        || starts.iter().any(|&start| !boundaries.insert(start))
    {
        return None;
    }
    Some(Cases { starts, boundaries })
}

fn direct_edge(
    rows: &[Instruction],
    start: usize,
    entries: &BTreeSet<usize>,
    indexed: &impl Fn(u64) -> bool,
    stack_failure: &impl Fn(u64) -> bool,
) -> Option<(u64, u64, &'static str)> {
    for (i, ins) in rows.iter().enumerate().skip(start).take(128) {
        if i != start && entries.contains(&i) {
            return None;
        }
        match ins.flow_control() {
            FlowControl::Next => continue,
            FlowControl::ConditionalBranch if ins.mnemonic() == Mnemonic::Jne => {
                // Only follow the fallthrough past a verified stack protector.
                let failure = position(rows, ins.near_branch_target())?;
                let call = &rows[failure];
                if i == start
                    || rows[i - 1].mnemonic() != Mnemonic::Cmp
                    || failure == i + 1
                    || entries.contains(&failure)
                    || call.code() != Code::Call_rel32_64
                    || !stack_failure(call.near_branch_target())
                {
                    return None;
                }
            }
            FlowControl::Call | FlowControl::UnconditionalBranch
                if ins.op0_kind() == OpKind::NearBranch64 =>
            {
                let target = ins.near_branch_target();
                let relation = if ins.flow_control() == FlowControl::Call {
                    "direct_call"
                } else {
                    "tail_jump"
                };
                return (indexed(target) && !stack_failure(target)).then_some((
                    ins.ip(),
                    target,
                    relation,
                ));
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn invocations(
    image: &Image,
    index: &FunctionIndex,
    dispatcher: u64,
    methods: usize,
) -> Option<Vec<Dispatch>> {
    let function = index.at_entry(dispatcher)?;
    let length = usize::try_from(function.end.checked_sub(dispatcher)?).ok()?;
    if methods == 0 || length == 0 || length > 65_536 {
        return None;
    }
    let bytes = image.read_code(dispatcher, length).ok()?;
    let rows = instructions(dispatcher, &bytes)?;
    let Cases { starts, boundaries } =
        cases(&rows, methods, |addr, len| image.read_code(addr, len).ok())?;
    let indexed = |target| !function.contains(target) && indexed_target(index, dispatcher, target);
    let stack_failure = |target| super::stack_failure_stub(image, target);
    Some(
        starts
            .into_iter()
            .map(|i| {
                let mut evidence = vec![
                    "invoke_meta_method",
                    "case_branch",
                    "function_starts",
                    "relative_jump_table",
                ];
                let (call, target, relation) =
                    match direct_edge(&rows, i, &boundaries, &indexed, &stack_failure) {
                        Some((call, target, relation)) => {
                            evidence.push("direct_call_target");
                            (Some(call), Some(target), relation)
                        }
                        None => (None, None, "branch_only"),
                    };
                let forwarding = call.and_then(|pc| {
                    forward::intel(
                        &rows,
                        i,
                        position(&rows, pc)?,
                        |slot| super::system_binding(image, slot, "___stack_chk_guard"),
                        stack_failure,
                    )
                });
                Dispatch {
                    invoke: invoke_evidence(rows[i].ip(), call, target, relation, evidence),
                    target,
                    forwarding,
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two local IDs. The signed table follows the last ret and contains
    // bytes which are invalid x86 instructions. All addresses are synthetic.
    fn fixture() -> Vec<u8> {
        let mut bytes = vec![
            0x85, 0xf6, 0x75, 0x22, // test esi,esi; jne default
            0x83, 0xfa, 1, 0x77, 0x1d, // cmp edx,1; ja default
            0x89, 0xd0, // mov eax,edx
            0x48, 0x8d, 0x15, 21, 0, 0, 0, // lea rdx,[rip+table]
            0x48, 0x63, 0x04, 0x82, // movsxd rax,[rdx+rax*4]
            0x48, 0x01, 0xd0, 0xff, 0xe0, // add rax,rdx; jmp rax
            0xe8, 0x20, 0, 0, 0, 0xc3, // case 0: call; ret
            0xe9, 0x30, 0, 0, 0,    // case 1: jmp
            0xc3, // default
        ];
        bytes.extend((-12i32).to_le_bytes());
        bytes.extend((-6i32).to_le_bytes());
        bytes
    }

    fn decode(bytes: &[u8]) -> Option<Vec<u64>> {
        let rows = instructions(0, bytes)?;
        let Cases { starts, .. } = cases(&rows, 2, |base, len| {
            Some(
                bytes
                    .get(base as usize..)?
                    .iter()
                    .take(len)
                    .copied()
                    .collect(),
            )
        })?;
        Some(starts.into_iter().map(|i| rows[i].ip()).collect())
    }

    #[test]
    fn embedded_table_preserves_call_and_tail_jump() {
        let bytes = fixture();
        assert_eq!(decode(&bytes), Some(vec![27, 33]));
        let rows = instructions(0, &bytes).unwrap();
        assert_eq!(rows.last().unwrap().next_ip(), 39);
        let entries = [position(&rows, 27).unwrap(), position(&rows, 33).unwrap()]
            .into_iter()
            .collect();
        let edge = |pc| {
            direct_edge(
                &rows,
                position(&rows, pc).unwrap(),
                &entries,
                &|_| true,
                &|_| false,
            )
        };
        assert_eq!(edge(27), Some((27, 64, "direct_call")));
        assert_eq!(edge(33), Some((33, 86, "tail_jump")));
    }

    #[test]
    fn nested_tables_bind_only_the_invoke_row_and_preserve_edx() {
        // Both tables have two rows. Only the first outer row enters the
        // method switch. The second goes to the default return.
        let mut bytes = vec![
            0x83, 0xfe, 1, 0x77, 52, // cmp esi,1; ja default
            0x89, 0xf0, // mov eax,esi
            0x48, 0x8d, 0x35, 52, 0, 0, 0, // lea rsi,[rip+outer table]
            0x48, 0x63, 0x04, 0x86, // movsxd rax,[rsi+rax*4]
            0x48, 0x01, 0xf0, 0xff, 0xe0, // add rax,rsi; jmp rax
        ];
        bytes.extend_from_slice(&fixture()[4..]);
        bytes.extend((-43i32).to_le_bytes());
        bytes.extend((-9i32).to_le_bytes());
        assert_eq!(decode(&bytes), Some(vec![46, 52]));
        for other in [23, 46, 52] {
            let mut shared = bytes.clone();
            shared[70..].copy_from_slice(&(other - 66_i32).to_le_bytes());
            assert_eq!(decode(&shared), None, "other Call arm at {other}");
        }
        let mut swapped = bytes.clone();
        swapped[66..].rotate_left(4);
        assert_eq!(decode(&swapped), None);
        bytes[6] = 0xf2; // mov edx,esi
        bytes[17] = 0x96; // movsxd rax,[rsi+rdx*4]
        assert_eq!(decode(&bytes), None);
    }

    #[test]
    fn reject_unbound_selectors_and_partial_tables() {
        for (at, value) in [
            (2, 0x74),  // InvokeMetaMethod bypasses this switch
            (3, 0),     // both Call paths reach the ID switch
            (3, 23),    // non-invoke Call aliases case 0
            (5, 0xfe),  // cmp esi instead of edx
            (6, 2),     // wrong method count
            (7, 0x75),  // jne instead of unsigned above
            (10, 0xc8), // copy ecx
            (21, 0x8a), // wrong scaled index
            (24, 0xc0), // add the delta to itself
            (26, 0xe1), // jmp rcx
            (39, 0xfa), // same table target for both IDs
            (39, 0xf5), // middle of call
            (39, 0xff), // default block
        ] {
            let mut bad = fixture();
            bad[at] = value;
            assert_eq!(decode(&bad), None, "byte {at}");
        }
        let mut bad = fixture();
        bad.pop();
        assert_eq!(decode(&bad), None);
        for reg in [0xd2, 0xf6] {
            let mut clobbered = vec![0x31, reg]; // xor edx,edx or xor esi,esi
            clobbered.extend(fixture());
            assert_eq!(decode(&clobbered), None);
        }
    }

    #[test]
    fn fallthrough_to_another_call_arm_keeps_only_the_branch() {
        let mut bytes = fixture();
        bytes[3] = 24; // non-invoke arm starts at the call after case 0's nop
        bytes[27..33].copy_from_slice(&[0x90, 0xe8, 0x20, 0, 0, 0]);
        let rows = instructions(0, &bytes).unwrap();
        let Cases { starts, boundaries } = cases(&rows, 2, |base, len| {
            bytes
                .get(base as usize..base as usize + len)
                .map(<[u8]>::to_vec)
        })
        .unwrap();
        assert_eq!(rows[starts[0]].ip(), 27);
        assert_eq!(
            direct_edge(&rows, starts[0], &boundaries, &|_| true, &|_| false),
            None
        );
        assert_eq!(
            direct_edge(&rows, starts[1], &boundaries, &|_| true, &|_| false),
            Some((33, 86, "tail_jump"))
        );
    }

    #[test]
    fn calls_do_not_leak_between_cases_or_across_unknown_control_flow() {
        let rows = instructions(
            0,
            &[
                0x39, 0xc8, 0x75, 5, 0xe9, 0x10, 0, 0, 0, 0xe8, 0x10, 0, 0, 0,
            ],
        )
        .unwrap();
        let edge = |entries, known, failure| {
            direct_edge(&rows, 0, &entries, &|_| known, &|target| {
                failure && target == 30
            })
        };
        assert_eq!(
            edge(BTreeSet::new(), true, true),
            Some((4, 25, "tail_jump"))
        );
        for start in [1, 3] {
            // unproved condition, or the failure call itself
            assert_eq!(
                direct_edge(&rows, start, &BTreeSet::new(), &|_| true, &|t| t == 30),
                None
            );
        }
        assert_eq!(edge(BTreeSet::new(), true, false), None);
        assert_eq!(edge(BTreeSet::new(), false, true), None);
        assert_eq!(edge(BTreeSet::from([2]), true, true), None);
        let indirect = instructions(0, &[0xff, 0xd0, 0xe8, 0x10, 0, 0, 0]).unwrap();
        assert_eq!(
            direct_edge(&indirect, 0, &BTreeSet::new(), &|_| true, &|_| false),
            None
        );
    }
}
