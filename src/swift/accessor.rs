//! Recover the type selected by Swift's noncopyable-runtime availability
//! thunk without running it. Unsupported instructions or binds give no fact.
use crate::dyld_code::{StubKind, add_imm, adrp, branch, decode_stub, ldr_imm};
use crate::macho_meta::{CPU_TYPE_ARM64, CPU_TYPE_X86_64, MachoMeta, PointerSource, PtrRead};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct AccessorType {
    pub function: u64,
    pub record: u64,
    pub type_ref: u64,
    pub length: usize,
    /// A direct deployment-target accessor can use an imported standard type
    /// metadata symbol instead of a local `__swift5_typeref` record. Keep the
    /// spelling private because it is an internal demangler input.
    #[serde(skip)]
    pub(crate) spelling: Option<Vec<u8>>,
}

struct Thunk {
    guard: u64,
    cache: u64,
    record: u64,
    helper: u64,
    fallback: u64,
}

struct Direct {
    guard: u64,
    fallback: u64,
    helper: u64,
    cache: Option<u64>,
    secondary_cache: Option<u64>,
    record: Option<u64>,
}

// cmp [availability],0 / je fallback / lea cache,rdi / lea record,rsi /
// tail-call instantiate / fallback: load empty-tuple metadata and return.
fn intel(pc: u64, bytes: &[u8]) -> Option<Thunk> {
    let b: &[u8; 47] = bytes.get(..47)?.try_into().ok()?;
    if b[..7] != [0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0x3d]
        || b[11..17] != [0, 0x74, 0x14, 0x48, 0x8d, 0x3d]
        || b[21..24] != [0x48, 0x8d, 0x35]
        || b[28..30] != [0x5d, 0xe9]
        || b[34..37] != [0x48, 0x8b, 0x05]
        || b[41..47] != [0x48, 0x83, 0xc0, 8, 0x5d, 0xc3]
    {
        return None;
    }
    let rel = |at: usize, end: u64| {
        let off = i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?);
        pc.checked_add(end)?.checked_add_signed(i64::from(off))
    };
    Some(Thunk {
        guard: rel(7, 12)?,
        cache: rel(17, 21)?,
        record: rel(24, 28)?,
        helper: rel(30, 34)?,
        fallback: rel(37, 41)?,
    })
}

fn arm(pc: u64, bytes: &[u8]) -> Option<Thunk> {
    if pc & 3 != 0 {
        return None;
    }
    let word = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    let pair = |i: usize, reg, load| {
        let (page_reg, page) = adrp(word(i)?, pc.checked_add(i as u64)?)?;
        let (dest, base, offset) = if load {
            let (dest, base, offset, 8) = ldr_imm(word(i + 4)?)? else {
                return None;
            };
            (dest, base, offset)
        } else {
            add_imm(word(i + 4)?)?
        };
        if page_reg != base || dest != reg || base != reg {
            return None;
        }
        page.checked_add(offset)
    };
    // cbz x8, fallback / ... / b instantiate / ... / add x0,x8,#8 / ret
    let (helper, false) = branch(word(28)?, pc.checked_add(28)?)? else {
        return None;
    };
    if word(8)? != 0xb400_00c8 || add_imm(word(40)?)? != (0, 8, 8) || word(44)? != 0xd65f_03c0 {
        return None;
    }
    Some(Thunk {
        guard: pair(0, 8, true)?,
        cache: pair(12, 0, false)?,
        record: pair(20, 1, false)?,
        helper,
        fallback: pair(32, 8, true)?,
    })
}

fn signed(value: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((value << shift) as i64) >> shift
}

fn cbz_target(insn: u32, pc: u64) -> Option<u64> {
    (insn & 0xff00_001f == 0xb400_0008)
        .then(|| pc.checked_add_signed(signed(u64::from((insn >> 5) & 0x7ffff), 19) * 4))
        .flatten()
}

fn intel_rip(pc: u64, bytes: &[u8], at: usize, opcode: [u8; 3]) -> Option<u64> {
    if bytes.get(at..at + 3)? != opcode {
        return None;
    }
    let offset = i32::from_le_bytes(bytes.get(at + 3..at + 7)?.try_into().ok()?);
    pc.checked_add((at + 7) as u64)?
        .checked_add_signed(i64::from(offset))
}

/// Decode the deployment-target-13 direct accessor. Its modern counterpart
/// passes a record to a shared helper. The older shape either passes the same
/// record through three LEAs, or loads `Swift.Bool` directly from its imported
/// metadata accessor symbol.
fn direct_intel(pc: u64, bytes: &[u8]) -> Option<Direct> {
    if bytes.get(..3)? != [0x48, 0x83, 0x3d] || bytes[8] != 0x74 {
        return None;
    }
    let guard = intel_rip(pc, bytes, 0, [0x48, 0x83, 0x3d])?;
    let fallback = pc
        .checked_add(10)?
        .checked_add_signed(i64::from(i8::from_ne_bytes([bytes[9]])))?;
    if bytes.get(10)? != &0x55 || bytes.get(11..14)? != [0x48, 0x89, 0xe5] {
        return None;
    }
    if bytes.get(14..16)? == [0x31, 0xff] && bytes.get(16)? == &0xe8 {
        let offset = i32::from_le_bytes(bytes.get(17..21)?.try_into().ok()?);
        return Some(Direct {
            guard,
            fallback,
            helper: pc.checked_add(21)?.checked_add_signed(i64::from(offset))?,
            cache: None,
            secondary_cache: None,
            record: None,
        });
    }
    if bytes.get(14..21)? != [0x48, 0x8d, 0x35, bytes[17], bytes[18], bytes[19], bytes[20]]
        || bytes.get(21..28)? != [0x48, 0x8d, 0x15, bytes[24], bytes[25], bytes[26], bytes[27]]
        || bytes.get(28..35)? != [0x48, 0x8d, 0x0d, bytes[31], bytes[32], bytes[33], bytes[34]]
        || bytes.get(35..37)? != [0x31, 0xff]
        || bytes.get(37)? != &0xe8
        || bytes.get(42..44)? != [0x5d, 0xc3]
    {
        return None;
    }
    let call_offset = i32::from_le_bytes(bytes.get(38..42)?.try_into().ok()?);
    Some(Direct {
        guard,
        fallback,
        helper: pc
            .checked_add(42)?
            .checked_add_signed(i64::from(call_offset))?,
        cache: Some(intel_rip(pc, bytes, 14, [0x48, 0x8d, 0x35])?),
        secondary_cache: Some(intel_rip(pc, bytes, 21, [0x48, 0x8d, 0x15])?),
        record: Some(intel_rip(pc, bytes, 28, [0x48, 0x8d, 0x0d])?),
    })
}

fn arm_pair(pc: u64, bytes: &[u8], at: usize, reg: u32) -> Option<u64> {
    let page_pc = pc.checked_add(at as u64)?;
    let (page_reg, page) = adrp(
        u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?),
        page_pc,
    )?;
    let (dest, base, offset) = add_imm(u32::from_le_bytes(
        bytes.get(at + 4..at + 8)?.try_into().ok()?,
    ))?;
    (page_reg == reg && dest == reg && base == reg)
        .then(|| page.checked_add(offset))
        .flatten()
}

fn direct_arm(pc: u64, bytes: &[u8]) -> Option<Direct> {
    if pc & 3 != 0 {
        return None;
    }
    let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let guard = {
        let (page_reg, page) = adrp(word(0)?, pc)?;
        let (dest, base, offset, 8) = ldr_imm(word(4)?)? else {
            return None;
        };
        (page_reg == 8 && dest == 8 && base == 8)
            .then(|| page.checked_add(offset))
            .flatten()?
    };
    let fallback = cbz_target(word(8)?, pc.checked_add(8)?)?;
    if word(3 * 4)? != 0xa9bf_7bfd || word(4 * 4)? != 0x9100_03fd {
        return None;
    }
    if word(5 * 4)? == 0xd280_0000 {
        let (helper, true) = branch(word(6 * 4)?, pc.checked_add(24)?)? else {
            return None;
        };
        if word(7 * 4)? != 0xa8c1_7bfd || word(8 * 4)? != 0xd65f_03c0 {
            return None;
        }
        return Some(Direct {
            guard,
            fallback,
            helper,
            cache: None,
            secondary_cache: None,
            record: None,
        });
    }
    if word(11 * 4)? != 0xd280_0000 || word(13 * 4)? != 0xa8c1_7bfd || word(14 * 4)? != 0xd65f_03c0
    {
        return None;
    }
    let (helper, true) = branch(word(12 * 4)?, pc.checked_add(48)?)? else {
        return None;
    };
    Some(Direct {
        guard,
        fallback,
        helper,
        cache: Some(arm_pair(pc, bytes, 20, 1)?),
        secondary_cache: Some(arm_pair(pc, bytes, 28, 2)?),
        record: Some(arm_pair(pc, bytes, 36, 3)?),
    })
}

fn bound(pointers: &dyn PointerSource, slot: u64, expected: &str) -> bool {
    matches!(
        pointers.read_ptr(slot),
        PtrRead::Bind { symbol: Some(symbol), addend: 0, .. } if symbol == expected
    )
}

fn code(meta: &MachoMeta, at: u64, length: u64) -> bool {
    meta.sections.iter().any(|section| {
        section.name == "__text"
            && section.flags & 0x8000_0400 != 0
            && at >= section.address
            && (at - section.address)
                .checked_add(length)
                .is_some_and(|end| end <= section.size)
    })
}

fn fallback_slot(
    meta: &MachoMeta,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    fallback: u64,
) -> Option<u64> {
    let bytes = read(fallback, 16)?;
    if meta.cputype == CPU_TYPE_X86_64 {
        if bytes.get(7..12)? != [0x48, 0x83, 0xc0, 8, 0xc3] {
            return None;
        }
        return intel_rip(fallback, &bytes, 0, [0x48, 0x8b, 0x05]);
    }
    let (page_reg, page) = adrp(
        u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?),
        fallback,
    )?;
    let Some((dest, base, offset, width)) =
        ldr_imm(u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?))
    else {
        return None;
    };
    if width != 8 {
        return None;
    }
    if page_reg != 8
        || dest != 8
        || base != 8
        || add_imm(u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?))? != (0, 8, 8)
        || u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) != 0xd65f_03c0
    {
        return None;
    }
    page.checked_add(offset)
}

fn type_from_record(meta: &MachoMeta, pc: u64, record: u64) -> Option<AccessorType> {
    if !meta.in_section(record, "__const") {
        return None;
    }
    meta.bytes(record, 8)?;
    let type_ref = meta.relative_nonnull(record)??;
    let length = meta.u32(record + 4)? as usize;
    if !(1..4096).contains(&length) || !meta.in_section(type_ref, "__swift5_typeref") {
        return None;
    }
    let name = meta.bytes(type_ref, length + 1)?;
    if crate::demangle_swift::mangled_name_length(name)? != length || name[0] == 0x09 {
        return None;
    }
    Some(AccessorType {
        function: pc,
        record,
        type_ref,
        length,
        spelling: None,
    })
}

fn mutex_call(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    helper: u64,
    arm64: bool,
) -> Option<bool> {
    let bytes = read(helper, 64)?;
    if arm64 {
        for at in (0..bytes.len().saturating_sub(3)).step_by(4) {
            let insn = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
            let (target, true) = branch(insn, helper.checked_add(at as u64)?)? else {
                continue;
            };
            if !code(meta, target, 12) {
                continue;
            }
            let stub = read(target, 16)?;
            if let Some(StubKind::GotLoad { slot } | StubKind::AuthGotLoad { slot }) =
                decode_stub(true, target, &stub)
            {
                if bound(pointers, slot, "_$s15Synchronization5MutexVMa") {
                    return Some(true);
                }
            }
        }
    } else {
        for at in 0..bytes.len().saturating_sub(4) {
            if bytes[at] != 0xe8 {
                continue;
            }
            let offset = i32::from_le_bytes(bytes.get(at + 1..at + 5)?.try_into().ok()?);
            let target = helper
                .checked_add((at + 5) as u64)?
                .checked_add_signed(i64::from(offset))?;
            if !code(meta, target, 6) {
                continue;
            }
            let stub = read(target, 16)?;
            if let Some(StubKind::GotLoad { slot } | StubKind::AuthGotLoad { slot }) =
                decode_stub(false, target, &stub)
            {
                if bound(pointers, slot, "_$s15Synchronization5MutexVMa") {
                    return Some(true);
                }
            }
        }
    }
    Some(false)
}

fn imported_standard_type(
    pointers: &dyn PointerSource,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    helper: u64,
    arm64: bool,
) -> Option<(u64, Vec<u8>)> {
    let bytes = read(helper, 64)?;
    let mut slots = Vec::new();
    if arm64 {
        for at in (0..bytes.len().saturating_sub(7)).step_by(4) {
            let first = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
            let second = u32::from_le_bytes(bytes.get(at + 4..at + 8)?.try_into().ok()?);
            let (page_reg, page) = match adrp(first, helper.checked_add(at as u64)?) {
                Some(value) => value,
                None => continue,
            };
            let (dest, base, offset, width) = match ldr_imm(second) {
                Some(value) => value,
                None => continue,
            };
            if width != 8 {
                continue;
            }
            if page_reg == base && dest == 1 {
                slots.push(page.checked_add(offset)?);
            }
        }
    } else {
        for at in 0..bytes.len().saturating_sub(6) {
            if bytes.get(at..at + 3)? != [0x48, 0x8b, 0x35] {
                continue;
            }
            slots.push(intel_rip(helper, &bytes, at, [0x48, 0x8b, 0x35])?);
        }
    }
    slots.into_iter().find_map(|slot| {
        let PtrRead::Bind {
            symbol: Some(symbol),
            addend: 0,
            ..
        } = pointers.read_ptr(slot)
        else {
            return None;
        };
        let symbol = symbol.strip_prefix('_').unwrap_or(&symbol);
        let payload = symbol.strip_prefix("$s")?.strip_suffix('N')?;
        let spelling = payload.as_bytes().to_vec();
        (crate::demangle_swift::demangle_type(&spelling, slot, None).state() == "swift")
            .then_some((slot, spelling))
    })
}

fn resolve_direct(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    pc: u64,
    direct: Direct,
) -> Option<AccessorType> {
    if !bound(
        pointers,
        direct.guard,
        "_swift_runtimeSupportsNoncopyableTypes",
    ) || !code(meta, direct.fallback, 12)
        || !code(meta, direct.helper, 1)
        || direct.helper == pc
    {
        return None;
    }
    let fallback = fallback_slot(meta, read, direct.fallback)?;
    if !bound(pointers, fallback, "_$sytN") {
        return None;
    }
    if let Some(record) = direct.record {
        if direct
            .cache
            .is_none_or(|slot| slot % 8 != 0 || !meta.in_section(slot, "__data"))
            || direct
                .secondary_cache
                .is_none_or(|slot| slot % 8 != 0 || !meta.in_section(slot, "__data"))
            || mutex_call(
                meta,
                pointers,
                read,
                direct.helper,
                meta.cputype == CPU_TYPE_ARM64,
            ) != Some(true)
        {
            return None;
        }
        return type_from_record(meta, pc, record);
    }
    if mutex_call(
        meta,
        pointers,
        read,
        direct.helper,
        meta.cputype == CPU_TYPE_ARM64,
    ) != Some(true)
    {
        return None;
    }
    let (type_ref, spelling) = imported_standard_type(
        pointers,
        read,
        direct.helper,
        meta.cputype == CPU_TYPE_ARM64,
    )?;
    Some(AccessorType {
        function: pc,
        record: 0,
        type_ref,
        length: spelling.len(),
        spelling: Some(spelling),
    })
}

pub(super) fn resolve(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    pc: u64,
) -> Option<AccessorType> {
    if !code(meta, pc, 64) {
        return None;
    }
    let bytes = read(pc, 64)?;
    let (decoder, length): (fn(u64, &[u8]) -> Option<Thunk>, usize) = match meta.cputype {
        CPU_TYPE_X86_64 => (intel, 47),
        CPU_TYPE_ARM64 => (arm, 48),
        _ => return None,
    };
    if let Some(thunk) = decoder(pc, &bytes[..length]) {
        let bound = |slot, expected| bound(pointers, slot, expected);
        if !bound(thunk.guard, "_swift_runtimeSupportsNoncopyableTypes")
            || !bound(thunk.fallback, "_$sytN")
            || !code(meta, thunk.helper, 1)
            || thunk.helper == pc
            || thunk.cache % 8 != 0
            || !meta.in_section(thunk.cache, "__data")
            || !meta.in_section(thunk.record, "__const")
        {
            return None;
        }
        return type_from_record(meta, pc, thunk.record);
    }
    let direct = match meta.cputype {
        CPU_TYPE_X86_64 => direct_intel(pc, &bytes),
        CPU_TYPE_ARM64 => direct_arm(pc, &bytes),
        _ => None,
    }?;
    resolve_direct(meta, pointers, read, pc, direct)
}
