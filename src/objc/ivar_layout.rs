//! Partial storage facts for Darwin ivars with incomplete source types.
//! Keep these separate from `decoded_type`: knowing how bytes move does not
//! identify a source typedef, vector element type or callback prototype.
use super::{ObjcIvar, ObjcMetadata};
use crate::macho_meta::MachoMeta;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Storage {
    OpaquePointer,
    AnonymousRecord { members: Vec<Member> },
    VectorRegister { getter: u64, register: &'static str },
}

#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub spelling: &'static str,
}

// Only flat, named, naturally aligned members. Reject unsupported or
// ambiguous encodings and require the aggregate to match the runtime size.
fn record(raw: &str, size: u32, alignment: u32) -> Option<Storage> {
    let mut rest = raw.strip_prefix("{?=")?.strip_suffix('}')?;
    let mut members = Vec::<Member>::new();
    let (mut cursor, mut align) = (0u32, 1u32);
    while !rest.is_empty() {
        let (name, tail) = rest.strip_prefix('"')?.split_once('"')?;
        if members.len() >= 64
            || name.is_empty()
            || !name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
            || members.iter().any(|m| m.name == name)
        {
            return None;
        }
        let (len, width, spelling) = match tail.as_bytes() {
            [b'^', b'?', ..] => (2, 8, "opaque_pointer"),
            [b'^', b'v', ..] => (2, 8, "void *"),
            [b'q', ..] => (1, 8, "int64_t"),
            [b'Q', ..] => (1, 8, "uint64_t"),
            [b'd', ..] => (1, 8, "double"),
            [b'i', ..] => (1, 4, "int32_t"),
            [b'I', ..] => (1, 4, "uint32_t"),
            [b'f', ..] => (1, 4, "float"),
            [b'c', ..] => (1, 1, "char"),
            [b'C', ..] => (1, 1, "unsigned char"),
            _ => return None,
        };
        rest = &tail[len..];
        cursor = cursor.checked_next_multiple_of(width)?;
        align = align.max(width);
        members.push(Member {
            name: name.to_owned(),
            offset: cursor,
            size: width,
            spelling,
        });
        cursor += width;
    }
    (members.len() > 0 && align == alignment && cursor.checked_next_multiple_of(align)? == size)
        .then_some(Storage::AnonymousRecord { members })
}

pub(super) fn encoded(raw: &str, size: u32, alignment: u32) -> Option<Storage> {
    match raw {
        "^?" if size == 8 && alignment == 8 => Some(Storage::OpaquePointer),
        _ => record(raw, size, alignment),
    }
}

fn getter_load(intel: bool, bytes: &[u8]) -> Option<(u32, &'static str)> {
    if intel {
        use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
        let framed = bytes.starts_with(&[0x55, 0x48, 0x89, 0xe5]);
        let mut decoder = Decoder::new(
            64,
            if framed { &bytes[4..] } else { bytes },
            DecoderOptions::NONE,
        );
        let mov = decoder.decode();
        if !matches!(
            mov.mnemonic(),
            Mnemonic::Movaps | Mnemonic::Movups | Mnemonic::Movdqa | Mnemonic::Movdqu
        ) || mov.op0_register() != Register::XMM0
            || mov.op1_kind() != OpKind::Memory
            || mov.memory_base() != Register::RDI
            || mov.memory_index() != Register::None
            || mov.segment_prefix() != Register::None
        {
            return None;
        }
        let end = if framed {
            &[0x5d, 0xc3][..]
        } else {
            &[0xc3][..]
        };
        let at = decoder.position() + if framed { 4 } else { 0 };
        bytes
            .get(at..)?
            .starts_with(end)
            .then_some((mov.memory_displacement64().try_into().ok()?, "xmm0"))
    } else {
        // LDR Q0, [X0, #imm] followed directly by RET.
        let load = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
        (load & 0xffc0_03ff == 0x3dc0_0000 && bytes.get(4..8)? == [0xc0, 0x03, 0x5f, 0xd6])
            .then_some((((load >> 10) & 4095) * 16, "q0"))
    }
}

fn vector_candidate(ivar: &ObjcIvar) -> bool {
    ivar.size == 16
        && ivar.alignment == 16
        && ivar.offset.is_some()
        && ivar.types.as_deref() == Some("")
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
        if class.swift || !class.ivars.iter().any(vector_candidate) {
            continue;
        }
        let mut methods = std::collections::BTreeMap::new();
        for m in &class.methods.instance {
            methods
                .entry(m.selector.as_str())
                .and_modify(|v| *v = None)
                .or_insert(m.imp);
        }
        for ivar in class.ivars.iter_mut().filter(|i| vector_candidate(i)) {
            if budget == 0 {
                return;
            }
            budget -= 1;
            let name = ivar.name.strip_prefix('_').unwrap_or(&ivar.name);
            let Some(&Some(pc)) = methods.get(name) else {
                continue;
            };
            let Some(section) = meta.sections.iter().find(|s| {
                s.name == "__text"
                    && s.flags & 0x8000_0400 != 0
                    && pc >= s.address
                    && pc - s.address < s.size
            }) else {
                continue;
            };
            let remaining = section.size - (pc - section.address);
            let n = remaining.min(if meta.is_x86_64() { 16 } else { 8 }) as usize;
            if let Some((offset, register)) =
                read(pc, n).and_then(|b| getter_load(meta.is_x86_64(), &b))
                && Some(offset) == ivar.offset
                && offset
                    .checked_add(16)
                    .is_some_and(|end| end <= class.instance_size)
            {
                ivar.storage = Some(Storage::VectorRegister {
                    getter: pc,
                    register,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anonymous_members_require_consistent_storage() {
        let raw = r#"{?="mode"i"info"^v"callback"^?}"#;
        let Some(Storage::AnonymousRecord { members }) = encoded(raw, 24, 8) else {
            panic!()
        };
        assert_eq!(
            members.iter().map(|m| m.offset).collect::<Vec<_>>(),
            [0, 8, 16]
        );
        assert!(encoded(raw, 20, 8).is_none());
        assert!(encoded(raw, 24, 4).is_none());
        assert!(encoded("^?", 4, 4).is_none());
        assert!(encoded(r#"{?="a"q"a"q}"#, 16, 8).is_none());
    }
    #[test]
    fn vector_getter_must_return_the_loaded_value() {
        assert_eq!(
            getter_load(true, &[0x0f, 0x28, 0x47, 0x20, 0xc3]),
            Some((32, "xmm0"))
        );
        assert_eq!(getter_load(true, &[0x0f, 0x28, 0x4f, 0x20, 0xc3]), None);
        assert_eq!(
            getter_load(false, &[0, 8, 0xc0, 0x3d, 0xc0, 3, 0x5f, 0xd6]),
            Some((32, "q0"))
        );
        assert_eq!(
            getter_load(false, &[0, 8, 0x80, 0x3d, 0xc0, 3, 0x5f, 0xd6]),
            None
        );
    }
}
