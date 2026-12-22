//! Statically instantiated Swift value metadata on 64-bit Darwin.
//! A descriptor alone contains no byte size. Use the local value witness
//! table only when the metadata names this exact non-generic descriptor.
use crate::macho_meta::{MachoMeta, PointerSource};
use crate::swift::{NominalLayout, SwiftType};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Storage {
    pub size: u64,
    pub stride: u64,
    pub alignment: u64,
    pub offsets: Vec<u32>,
    pub metadata: u64,
    pub witness_table: u64,
}

fn storage(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    at: u64,
    ty: &SwiftType,
) -> Option<Storage> {
    let table = pointers.read_ptr(at.checked_sub(8)?).target()?;
    if table % 8 != 0 {
        return None;
    }
    // The absolute-pointer ABI has eight witnesses, followed by size,
    // stride, flags and the extra-inhabitant count. Avoid treating an
    // imported, relative or uninitialized witness table as a local one.
    let header = meta.bytes(table, 88)?;
    let word = |n: usize| u64::from_le_bytes(header[n..n + 8].try_into().unwrap());
    let size = word(64);
    let stride = word(72);
    let flags = word(80) as u32;
    let alignment = 1 + u64::from(flags & 0xff);
    if flags & 0x0040_0000 != 0
        || !alignment.is_power_of_two()
        || stride > u64::from(u32::MAX)
        || (size.checked_add(alignment - 1)? & !(alignment - 1)).max(1) != stride
    {
        return None;
    }
    let mut offsets = Vec::new();
    if let NominalLayout::Stored {
        stored_fields,
        field_offset_vector_words,
    } = ty.layout(meta)?
        && stored_fields != 0
    {
        if field_offset_vector_words < 2
            || stored_fields > crate::swift::MAX_MEMBERS
            || stored_fields as usize != ty.fields.len()
        {
            return None;
        }
        let begin = at.checked_add(u64::from(field_offset_vector_words) * 8)?;
        let bytes = meta.bytes(begin, stored_fields as usize * 4)?;
        for word in bytes.chunks_exact(4) {
            let offset = u32::from_le_bytes(word.try_into().ok()?);
            if u64::from(offset) > size || offsets.last().is_some_and(|last| offset < *last) {
                return None;
            }
            offsets.push(offset);
        }
    }
    Some(Storage {
        size,
        stride,
        alignment,
        offsets,
        metadata: at,
        witness_table: table,
    })
}

pub(super) fn values(
    meta: &MachoMeta,
    pointers: &dyn PointerSource,
    types: &[(String, &SwiftType)],
) -> BTreeMap<u64, Storage> {
    let wanted: BTreeMap<_, _> = types
        .iter()
        .filter(|(_, t)| !t.generic && matches!(t.kind, "struct" | "enum"))
        .map(|(_, t)| (t.address, *t))
        .collect();
    let mut results = BTreeMap::new();
    if wanted.is_empty() {
        return results;
    }
    let mut ambiguous = BTreeSet::new();
    let mut remaining = 262_144usize;
    for section in &meta.sections {
        if !matches!(section.name.as_str(), "__const" | "__data")
            || !matches!(
                section.segment.as_str(),
                "__DATA_CONST" | "__AUTH_CONST" | "__DATA" | "__AUTH"
            )
        {
            continue;
        }
        let Some(bytes) = &section.data else { continue };
        let skip = (8 - section.address % 8) % 8;
        let Some(bytes) = bytes.get(skip as usize..) else {
            continue;
        };
        for (index, b) in bytes.chunks_exact(8).enumerate().skip(1) {
            let kind = match b {
                [0, 2, 0, 0, 0, 0, 0, 0] => "struct",
                [1, 2, 0, 0, 0, 0, 0, 0] => "enum",
                _ => continue,
            };
            if remaining == 0 {
                return results;
            }
            remaining -= 1;
            let Some(at) = section.address.checked_add(skip + index as u64 * 8) else {
                continue;
            };
            let Some(slot) = at.checked_add(8) else {
                continue;
            };
            if index + 1 >= bytes.len() / 8 {
                continue;
            }
            let Some(desc) = pointers.read_ptr(slot).target() else {
                continue;
            };
            let Some(ty) = wanted.get(&desc) else {
                continue;
            };
            if ty.kind != kind || ambiguous.contains(&desc) {
                continue;
            }
            if let Some(value) = storage(meta, pointers, at, ty) {
                if results
                    .get(&desc)
                    .is_some_and(|v: &Storage| v.metadata != at)
                {
                    results.remove(&desc);
                    ambiguous.insert(desc);
                } else {
                    results.insert(desc, value);
                }
            }
        }
    }
    results
}

/// Fall back to the short class name only for a complete legacy spelling.
/// The Swift standard-library module uses `s` instead of a length prefix.
pub(super) fn runtime_class(raw: &str) -> Option<&str> {
    fn identifier(input: &str) -> Option<(&str, &str)> {
        let n = input.bytes().take_while(u8::is_ascii_digit).count();
        let len = input.get(..n)?.parse::<usize>().ok()?;
        let (name, rest) = input.get(n..)?.split_at_checked(len)?;
        (len > 0 && name.chars().all(|c| c == '_' || c.is_alphanumeric())).then_some((name, rest))
    }
    let rest = raw.strip_prefix("_TtC")?;
    let class = match rest.strip_prefix('s') {
        Some(class) => class,
        None => identifier(rest)?.1,
    };
    let (name, tail) = identifier(class)?;
    tail.is_empty().then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runtime_names_consume_the_whole_identifier() {
        assert_eq!(runtime_class("_TtC9TrailBook8Timeline"), Some("Timeline"));
        assert_eq!(runtime_class("_TtCs12_SwiftObject"), Some("_SwiftObject"));
        for name in [
            "_TtC9TrailBook8TimelineX",
            "_TtCs12_SwiftObjectX",
            "_TtCs0",
            "_TtC1a2b",
            "_TtC1a3b.c",
            "_TtC999999999999999999999x",
            "TBPresenter",
        ] {
            assert_eq!(runtime_class(name), None);
        }
    }
}
