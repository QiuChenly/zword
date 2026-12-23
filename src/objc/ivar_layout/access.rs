//! A selector alone does not identify a slot. Match the method ABI and a
//! complete, single-transfer implementation to one disjoint ivar interval.
use super::{Member, OPAQUE, Storage};
use crate::macho_meta::MachoMeta;
use crate::objc::{ObjcClass, ObjcIvar, ObjcMetadata, ObjcMethod, ObjcProperty};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Transfer {
    VectorGet,
    VectorSet,
    PointerGet,
    PointerSet,
}
use Transfer::*;

impl Transfer {
    fn method(m: &ObjcMethod) -> Option<Self> {
        // Clang omits the vector type but retains the Darwin frame size
        // and argument offsets. An absent type string is not this evidence.
        let op = match m.types.as_deref()? {
            "16@0:8" => VectorGet,
            "v32@0:816" => VectorSet,
            "^?16@0:8" => PointerGet,
            "v24@0:8^?16" => PointerSet,
            _ => return None,
        };
        let sel = if op.store() {
            m.selector.strip_suffix(':')?
        } else {
            &m.selector
        };
        (!sel.is_empty() && !sel.contains(':')).then_some(op)
    }

    fn store(self) -> bool {
        matches!(self, VectorSet | PointerSet)
    }

    fn vector(self) -> bool {
        matches!(self, VectorGet | VectorSet)
    }

    fn width(self) -> u32 {
        if self.vector() { 16 } else { 8 }
    }

    fn accepts(self, encoding: &str) -> bool {
        // A by-value getter drops the ivar's top-level const qualifier.
        match self {
            VectorGet | VectorSet => encoding.is_empty(),
            PointerGet => matches!(encoding, "^?" | "r^?"),
            PointerSet => encoding == "^?",
        }
    }

    fn offset(self, intel: bool, bytes: &[u8]) -> Option<u32> {
        if !intel {
            // Unsigned immediate LDR/STR via X0, then RET. Match the full
            // instruction except imm12, including the transfer register.
            let opcode = match self {
                VectorGet => 0x3dc0_0000,  // Q0
                VectorSet => 0x3d80_0000,  // Q0
                PointerGet => 0xf940_0000, // X0
                PointerSet => 0xf900_0002, // X2
            };
            let ins = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
            return (ins & 0xffc0_03ff == opcode && bytes.get(4..8)? == [0xc0, 3, 0x5f, 0xd6])
                .then_some(((ins >> 10) & 4095) * self.width());
        }
        use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
        let (body, end): (&[u8], &[u8]) = match bytes.strip_prefix(&[0x55, 0x48, 0x89, 0xe5]) {
            Some(body) => (body, &[0x5d, 0xc3]),
            None => (bytes, &[0xc3]),
        };
        let mut decoder = Decoder::new(64, body, DecoderOptions::NONE);
        let mov = decoder.decode();
        let reg = match (self, mov.mnemonic()) {
            (
                VectorGet | VectorSet,
                Mnemonic::Movaps
                | Mnemonic::Movups
                | Mnemonic::Movapd
                | Mnemonic::Movupd
                | Mnemonic::Movdqa
                | Mnemonic::Movdqu,
            ) => Register::XMM0,
            (PointerGet, Mnemonic::Mov) => Register::RAX,
            (PointerSet, Mnemonic::Mov) => Register::RDX,
            _ => return None,
        };
        let (data, memory) = if self.store() { (1, 0) } else { (0, 1) };
        if mov.op_kind(data) != OpKind::Register
            || mov.op_register(data) != reg
            || mov.op_kind(memory) != OpKind::Memory
            || mov.memory_size().size() != self.width() as usize
            || mov.memory_base() != Register::RDI
            || mov.memory_index() != Register::None
            || mov.segment_prefix() != Register::None
            || !body.get(decoder.position()..)?.starts_with(end)
        {
            return None;
        }
        mov.memory_displacement64().try_into().ok()
    }
}

fn unique<K: Ord, V>(map: &mut BTreeMap<K, Option<V>>, key: K, value: V) {
    map.entry(key)
        .and_modify(|v| *v = None)
        .or_insert(Some(value));
}

// Include other properties in ambiguity checks. Only an explicit V names
// storage, and G/S replace the default accessor selectors.
#[derive(Clone, Copy)]
struct Property<'a> {
    name: &'a str,
    encoding: &'a str,
    backing: Option<&'a str>,
}

fn properties(list: &[ObjcProperty]) -> BTreeMap<String, Option<Property<'_>>> {
    let mut names = BTreeMap::new();
    for p in list {
        unique(&mut names, p.name.as_str(), ());
    }
    let mut result = BTreeMap::new();
    for p in list {
        let mut attrs = p.attributes.split(',');
        // `T` alone is Clang's vector encoding. No T, or a second T, is ambiguous.
        let encoding = attrs.next().and_then(|s| s.strip_prefix('T'));
        let default_setter = p
            .name
            .split_at_checked(1)
            .map(|(first, rest)| format!("set{}{rest}:", first.to_ascii_uppercase()));
        let (mut get, mut set, mut backing) = (None, None, None);
        let (mut readonly, mut invalid) = (false, false);
        for attr in attrs {
            invalid |= attr.is_empty() || attr.starts_with('T') || (readonly && attr == "R");
            readonly |= attr == "R";
            for (prefix, slot) in [('G', &mut get), ('S', &mut set), ('V', &mut backing)] {
                if let Some(value) = attr.strip_prefix(prefix) {
                    invalid |= value.is_empty() || slot.replace(value).is_some();
                }
            }
        }
        let valid = !invalid
            && names[p.name.as_str()].is_some()
            && !p.name.contains(':')
            && !(readonly && set.is_some())
            && get.is_none_or(|s| !s.contains(':'))
            && set.is_none_or(|s| s.len() > 1 && s.ends_with(':') && s.matches(':').count() == 1);
        if let (true, Some(encoding), Some(setter)) = (valid, encoding, &default_setter) {
            let prop = Property {
                name: &p.name,
                encoding,
                backing,
            };
            unique(&mut result, get.unwrap_or(&p.name).to_owned(), prop);
            if !readonly {
                unique(&mut result, set.unwrap_or(setter).to_owned(), prop);
            }
        } else {
            // Keep every claimed selector blocked, including a leading G/S
            // on a property missing its type. Otherwise it looks unbound.
            result.insert(p.name.clone(), None);
            if let Some(setter) = default_setter {
                result.insert(setter, None);
            }
            for attr in p.attributes.split(',') {
                if let Some(sel) = attr.strip_prefix(['G', 'S']) {
                    result.insert(sel.to_owned(), None);
                }
            }
        }
    }
    result
}

fn slots(class: &ObjcClass) -> BTreeMap<u32, usize> {
    // The preceding maximum end catches a long interval enclosing several
    // short fields. Include non-candidates when testing for overlaps.
    let mut order = Vec::new();
    let mut names = BTreeMap::new();
    for (i, f) in class.ivars.iter().enumerate() {
        unique(&mut names, f.name.as_str(), i);
        if let Some(start) = f.offset {
            order.push((start, i));
        }
    }
    order.sort_unstable();
    let mut result = BTreeMap::new();
    let mut limit = class.instance_start;
    for (pos, &(start, i)) in order.iter().enumerate() {
        let f = &class.ivars[i];
        // An unknown/zero size still claims its start. Don't let declaration
        // order decide whether another ivar at the same offset is unique.
        let end = start.checked_add(f.size.max(1));
        let next = order
            .get(pos + 1)
            .map_or(class.instance_size, |v| v.0.min(class.instance_size));
        if start >= limit
            && end.is_some_and(|v| v <= next)
            && f.alignment != 0
            && start % f.alignment == 0
            && names[f.name.as_str()].is_some()
            && candidate(f)
            && matches_encoding(f)
        {
            result.insert(start, i);
        }
        limit = limit.max(end.unwrap_or(u32::MAX));
    }
    result
}

fn candidate(f: &ObjcIvar) -> bool {
    f.decoded_type.is_none()
        && f.offset.is_some()
        && !f.name.is_empty()
        && ((f.types.as_deref() == Some("") && f.size == 16 && f.alignment == 16)
            || matches!(
                f.storage,
                Some(Storage::OpaquePointer | Storage::AnonymousRecord { .. })
            ))
}

// Check the stored layout against the current encoding once per slot, before
// attaching IMPs. A same-sized ^v or a different member order is not ^? evidence.
fn matches_encoding(f: &ObjcIvar) -> bool {
    let Some(raw) = f.types.as_deref() else {
        return false;
    };
    match &f.storage {
        None | Some(Storage::VectorRegister { .. }) => raw.is_empty(),
        Some(Storage::OpaquePointer) => matches!(
            super::encoded(raw, f.size, f.alignment),
            Some(Storage::OpaquePointer)
        ),
        Some(Storage::AnonymousRecord { members }) => {
            let Some(Storage::AnonymousRecord { members: expected }) =
                super::encoded(raw, f.size, f.alignment)
            else {
                return false;
            };
            members
                .iter()
                .map(Member::layout)
                .eq(expected.iter().map(Member::layout))
        }
    }
}

fn observe(
    methods: &[ObjcMethod],
    meta: &MachoMeta,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    budget: &mut usize,
) -> BTreeMap<(u32, Transfer), Option<usize>> {
    let mut selectors = BTreeMap::new();
    let mut entries = BTreeSet::new();
    for (i, m) in methods.iter().enumerate() {
        unique(&mut selectors, m.selector.as_str(), i);
        if let Some(pc) = m.imp {
            entries.insert(pc);
        }
    }
    let mut result = BTreeMap::new();
    let intel = meta.is_x86_64();
    for (i, m) in methods.iter().enumerate() {
        let (Some(op), Some(pc)) = (Transfer::method(m), m.imp) else {
            continue;
        };
        if !intel && pc % 4 != 0 {
            continue;
        }
        if *budget == 0 {
            // An unexamined method could be a second accessor for the slot.
            return BTreeMap::new();
        }
        *budget -= 1;
        let Some(section) = meta.sections.iter().find(|s| {
            s.name == "__text"
                && s.flags & 0x8000_0400 != 0
                && pc >= s.address
                && pc - s.address < s.size
        }) else {
            continue;
        };
        // Never complete a truncated transfer with the following IMP's RET.
        let Some(end) = section.address.checked_add(section.size) else {
            continue;
        };
        let next = entries.range((pc + 1)..).next().copied().unwrap_or(end);
        let n = (end.min(next) - pc).min(if intel { 16 } else { 8 }) as usize;
        if let Some(bytes) = read(pc, n)
            && let Some(offset) = op.offset(intel, &bytes[..bytes.len().min(n)])
        {
            // Dropping duplicate selectors before decoding would make a
            // third accessor for the same bytes appear unique.
            if selectors[m.selector.as_str()].is_none() {
                result.insert((offset, op), None);
            } else {
                unique(&mut result, (offset, op), i);
            }
        }
    }
    result
}

pub(crate) fn observe_getters(
    objc: &mut ObjcMetadata,
    meta: &MachoMeta,
    read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
) {
    if !meta.is_x86_64() && !meta.is_arm64() {
        return;
    }
    let mut budget = 4096;
    for class in &mut objc.classes {
        if budget == 0 {
            break;
        }
        if class.swift || !class.ivars.iter().any(candidate) {
            continue;
        }
        let slots = slots(class);
        if slots.is_empty() {
            continue;
        }
        let accesses = observe(&class.methods.instance, meta, read, &mut budget);
        if accesses.is_empty() {
            continue;
        }
        let props = properties(&class.properties);
        for ((offset, op), index) in accesses {
            let (Some(i), Some((&base, &slot))) = (index, slots.range(..=offset).next_back())
            else {
                continue;
            };
            let m = &mut class.methods.instance[i];
            let Some(pc) = m.imp else { continue };
            let field = &mut class.ivars[slot];
            let Some(raw) = field.types.as_deref() else {
                continue;
            };
            let prop = match props.get(&m.selector) {
                Some(Some(p)) if op.accepts(p.encoding) => Some(p),
                Some(_) => continue,
                None => None,
            };
            let backing = prop.and_then(|p| p.backing);
            if let Some(Storage::AnonymousRecord { members }) = &mut field.storage {
                if op.vector() || backing.is_some() || (op.store() && raw.starts_with('r')) {
                    continue;
                }
                let Some(member) = members.iter_mut().find(|v| {
                    v.offset == offset - base && v.size == op.width() && v.spelling == OPAQUE
                }) else {
                    continue;
                };
                if op.store() {
                    member.setter = Some(pc);
                } else {
                    member.getter = Some(pc);
                }
                continue;
            }
            if offset != base
                || field.size != op.width()
                || !op.accepts(raw)
                || backing.is_some_and(|v| v != field.name)
            {
                continue;
            }
            if op == VectorGet {
                field.storage = Some(Storage::VectorRegister {
                    getter: pc,
                    register: if meta.is_x86_64() { "xmm0" } else { "q0" },
                });
            }
            if let Some(p) = prop {
                m.property = Some(p.name.to_owned());
                m.backing_ivar = backing.map(str::to_owned);
            }
        }
    }
}

#[cfg(test)]
mod tests;
