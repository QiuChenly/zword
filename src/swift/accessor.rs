//! Recover the type selected by Swift's noncopyable-runtime availability
//! thunk without running it. Unsupported instructions or binds give no fact.
use crate::dyld_code::{add_imm, adrp, branch, ldr_imm};
use crate::macho_meta::{CPU_TYPE_ARM64, CPU_TYPE_X86_64, MachoMeta, PointerSource, PtrRead};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct AccessorType {
    pub function: u64,
    pub record: u64,
    pub type_ref: u64,
    pub length: usize,
}

struct Thunk {
    guard: u64,
    cache: u64,
    record: u64,
    helper: u64,
    fallback: u64,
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

pub(super) fn resolve(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    pc: u64,
) -> Option<AccessorType> {
    let (decoder, length): (fn(u64, &[u8]) -> Option<Thunk>, usize) = match meta.cputype {
        CPU_TYPE_X86_64 => (intel, 47),
        CPU_TYPE_ARM64 => (arm, 48),
        _ => return None,
    };
    let code = |at: u64, n: u64| {
        meta.sections.iter().any(|s| {
            s.name == "__text"
                && s.flags & 0x8000_0400 != 0
                && at >= s.address
                && (at - s.address)
                    .checked_add(n)
                    .is_some_and(|end| end <= s.size)
        })
    };
    if !code(pc, length as u64) {
        return None;
    }
    let thunk = decoder(pc, &read(pc, length)?)?;
    let bound = |slot, expected| matches!(pointers.read_ptr(slot), PtrRead::Bind { symbol: Some(s), addend: 0, .. } if s == expected);
    if !bound(thunk.guard, "_swift_runtimeSupportsNoncopyableTypes")
        || !bound(thunk.fallback, "_$sytN")
        || !code(thunk.helper, 1)
        || thunk.helper == pc
        || thunk.cache % 8 != 0
        || !meta.in_section(thunk.cache, "__data")
        || !meta.in_section(thunk.record, "__const")
    {
        return None;
    }
    meta.bytes(thunk.record, 8)?;
    let type_ref = meta.relative_nonnull(thunk.record)??;
    let length = meta.u32(thunk.record + 4)? as usize;
    if !(1..4096).contains(&length) || !meta.in_section(type_ref, "__swift5_typeref") {
        return None;
    }
    let name = meta.bytes(type_ref, length + 1)?;
    if crate::demangle_swift::mangled_name_length(name)? != length || name[0] == 0x09 {
        return None;
    }
    Some(AccessorType {
        function: pc,
        record: thunk.record,
        type_ref,
        length,
    })
}
