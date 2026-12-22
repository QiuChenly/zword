//! Recover the type selected by Swift's noncopyable-runtime availability
//! thunk without running it. Unsupported instructions or binds give no fact.
mod direct;
#[cfg(test)]
mod tests;

use crate::demangle_swift::{Demangled, SymbolicResolver, demangle_type};
use crate::dyld_code::{add_imm, adrp, branch, ldr_imm};
use crate::macho_meta::{CPU_TYPE_ARM64, CPU_TYPE_X86_64, MachoMeta, PointerSource, PtrRead};
use serde::Serialize;

const CORE: &str = "/usr/lib/swift/libswiftCore.dylib";
const SYNC: &str = "/usr/lib/swift/libswiftSynchronization.dylib";

struct Context<'a> {
    meta: &'a MachoMeta,
    pointers: &'a dyn PointerSource,
    read: &'a super::CodeReader<'a>,
    arm: bool,
}

/// Value accessors and metadata helpers require the same argument-preserving
/// stub. A value accessor additionally requires a non-weak Swift runtime bind.
pub(crate) fn runtime_symbol<'a>(
    image: &crate::image::Image,
    meta: &MachoMeta,
    table: &'a crate::macho_fixups::FixupTable,
    pc: u64,
) -> Option<&'a str> {
    let pointers = crate::macho_meta::FixupPointers { meta, table };
    let ctx = Context {
        meta,
        pointers: &pointers,
        read: &|address, size| Some(image.read_mapped_bytes(address, size).ok()?.bytes),
        arm: meta.is_arm64(),
    };
    let slot = ctx.stub_slot(pc)?;
    let (_, CORE | "@rpath/libswiftCore.dylib") = ctx.import(slot)? else {
        return None;
    };
    let crate::macho_fixups::FixupTarget::Bind { import, .. } = table.at(slot)?.target else {
        return None;
    };
    let row = table.import(import)?;
    if row.weak {
        return None;
    }
    row.name.as_deref()
}

#[derive(Clone, Debug, Serialize)]
pub struct AccessorType {
    pub function: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<u64>,
    /// For a specialized helper the type reference denotes its argument.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constructor: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub helper: Option<u64>,
    pub type_ref: u64,
    pub length: usize,
    /// A direct deployment-target accessor can use an imported standard type
    /// metadata symbol instead of a local `__swift5_typeref` record. Keep the
    /// spelling private because it is an internal demangler input.
    #[serde(skip)]
    spelling: Option<Vec<u8>>,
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

impl Context<'_> {
    fn instructions(&self, pc: u64, n: usize, section: &str) -> Option<Vec<u8>> {
        if self.arm && !pc.is_multiple_of(4) {
            return None;
        }
        let end = pc.checked_add(n as u64)?;
        self.meta.sections.iter().find(|s| {
            s.name == section
                && s.flags & 0x8000_0400 != 0
                && pc >= s.address
                && end - s.address <= s.size
                && (section == "__text"
                    || (s.flags & 0xff == 8 && (pc - s.address).is_multiple_of(n as u64)))
        })?;
        (self.read)(pc, n).filter(|bytes| bytes.len() == n)
    }

    fn import(&self, slot: u64) -> Option<(&str, &str)> {
        let end = slot.checked_add(8)?;
        if !slot.is_multiple_of(8)
            || !self.meta.sections.iter().any(|s| {
                matches!(s.name.as_str(), "__got" | "__auth_got")
                    && slot >= s.address
                    && end - s.address <= s.size
            })
        {
            return None;
        }
        self.pointers.import_at(slot)
    }

    fn availability(&self, guard: u64, fallback: u64) -> Option<()> {
        (self.import(guard)? == ("_swift_runtimeSupportsNoncopyableTypes", CORE)
            && self.import(fallback)? == ("_$sytN", CORE))
            .then_some(())
    }

    fn cache(&self, slot: u64) -> Option<()> {
        (slot.is_multiple_of(8)
            && self.meta.section_at(slot)?.name == "__data"
            && self.meta.u64(slot)? == 0
            && matches!(self.pointers.read_ptr(slot), PtrRead::Null))
        .then_some(())
    }
}

fn type_from_record(meta: &MachoMeta, pc: u64, record: u64) -> Option<AccessorType> {
    if meta.section_at(record)?.name != "__const" {
        return None;
    }
    meta.bytes(record, 8)?;
    let type_ref = meta.relative_nonnull(record)??;
    let length = meta.u32(record.checked_add(4)?)? as usize;
    if !(1..4096).contains(&length) || meta.section_at(type_ref)?.name != "__swift5_typeref" {
        return None;
    }
    type_ref.checked_add(length as u64)?;
    let name = meta.bytes(type_ref, length + 1)?;
    if crate::demangle_swift::mangled_name_length(name)? != length || name[0] == 0x09 {
        return None;
    }
    Some(AccessorType {
        function: pc,
        record: Some(record),
        constructor: None,
        helper: None,
        type_ref,
        length,
        spelling: None,
    })
}

// These runtime lookups pass no generic environment. The demangler can
// legitimately render open parameters (A, B, ...) and bare generic bases
// for other callers. For accessors accept only qualified nominal types and
// check the arities of known standard substitutions, including nested ones.
fn nominal(text: &str, depth: usize, imported: bool) -> Option<&str> {
    if depth > 64 {
        return None;
    }
    let end = text.find(['<', '>', ',']).unwrap_or(text.len());
    let (name, mut rest) = text.split_at(end);
    if !name.contains('.')
        || name
            .split('.')
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_alphanumeric() || c == '_'))
    {
        return None;
    }
    let mut count = 0;
    if let Some(args) = rest.strip_prefix('<') {
        rest = args;
        loop {
            rest = nominal(rest, depth + 1, imported)?;
            count += 1;
            if let Some(tail) = rest.strip_prefix('>') {
                rest = tail;
                break;
            }
            rest = rest.strip_prefix(", ")?;
        }
    }
    let expected = match name {
        "Swift.Dictionary" | "Swift.Result" => 2,
        "Synchronization.Mutex" if !imported => 1,
        "Swift.Array"
        | "Swift.Set"
        | "Swift.Optional"
        | "Swift.Range"
        | "Swift.ClosedRange"
        | "Swift.DefaultIndices"
        | "Swift.UnsafePointer"
        | "Swift.UnsafeMutablePointer"
        | "Swift.UnsafeBufferPointer"
        | "Swift.UnsafeMutableBufferPointer"
        | "Swift.AutoreleasingUnsafeMutablePointer" => 1,
        "Swift.Bool"
        | "Swift.Int"
        | "Swift.Int8"
        | "Swift.Int16"
        | "Swift.Int32"
        | "Swift.Int64"
        | "Swift.UInt"
        | "Swift.UInt8"
        | "Swift.UInt16"
        | "Swift.UInt32"
        | "Swift.UInt64"
        | "Swift.Float"
        | "Swift.Double"
        | "Swift.Character"
        | "Swift.String"
        | "Swift.Substring"
        | "Swift.ObjectIdentifier"
        | "Swift.UnsafeRawPointer"
        | "Swift.UnsafeMutableRawPointer"
        | "Swift.UnsafeRawBufferPointer"
        | "Swift.UnsafeMutableRawBufferPointer" => 0,
        // A libswiftCore metadata import must be a known concrete standard
        // type. A reflection record can also name a user-defined nominal.
        _ if imported => return None,
        _ => count,
    };
    (count == expected).then_some(rest)
}

pub(super) fn resolve(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    read: &super::CodeReader<'_>,
    pc: u64,
    resolver: SymbolicResolver<'_>,
) -> Option<(AccessorType, String)> {
    let (decoder, length): (fn(u64, &[u8]) -> Option<Thunk>, usize) = match meta.cputype {
        CPU_TYPE_X86_64 => (intel, 47),
        CPU_TYPE_ARM64 => (arm, 48),
        _ => return None,
    };
    let ctx = Context {
        meta,
        pointers,
        read,
        arm: meta.is_arm64(),
    };
    let proof = if let Some(bytes) = ctx.instructions(pc, length, "__text")
        && let Some(thunk) = decoder(pc, &bytes)
    {
        ctx.availability(thunk.guard, thunk.fallback)?;
        ctx.cache(thunk.cache)?;
        ctx.shared_helper(thunk.helper)?;
        let mut result = type_from_record(meta, pc, thunk.record)?;
        result.helper = Some(thunk.helper);
        result
    } else {
        direct::resolve(&ctx, pc)?
    };
    let spelling = proof
        .spelling
        .as_deref()
        .or_else(|| meta.bytes(proof.type_ref, proof.length))?;
    let descriptor = |kind, target| {
        let name = resolver(kind, target)?;
        if kind == 0x02 && matches!(pointers.read_ptr(target), PtrRead::Bind { .. }) {
            let (_, provider) = ctx.import(target)?;
            match name.split_once('.')?.0 {
                "Swift" if provider != CORE => return None,
                "Synchronization" if provider != SYNC => return None,
                _ => {}
            }
        }
        Some(name)
    };
    let Demangled::Full(inner) = demangle_type(spelling, proof.type_ref, Some(&descriptor)) else {
        return None;
    };
    if !nominal(&inner, 0, proof.spelling.is_some())?.is_empty() {
        return None;
    }
    let name = match proof.constructor {
        Some(outer) => format!("{outer}<{inner}>"),
        None => inner,
    };
    Some((proof, name))
}
