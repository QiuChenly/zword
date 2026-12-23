//! Partial storage facts for Darwin ivars with incomplete source types.
//! Keep these separate from `decoded_type`: knowing how bytes move does not
//! identify a source typedef, vector element type or callback prototype.
use serde::Serialize;

mod access;
pub(crate) use access::observe_getters;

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
    /// IMPs of single-transfer accessors. Neither is a call through this slot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub getter: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setter: Option<u64>,
}

impl Member {
    // Accessor observations are independent of the encoding's layout.
    fn layout(&self) -> (&str, u32, u32, &str) {
        (&self.name, self.offset, self.size, self.spelling)
    }
}

const OPAQUE: &str = "opaque_pointer";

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
            || !name
                .bytes()
                .enumerate()
                .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
            || members.iter().any(|m| m.name == name)
        {
            return None;
        }
        let (len, width, spelling) = match tail.as_bytes() {
            [b'^', b'?', ..] => (2, 8, OPAQUE),
            [b'^', b'v', ..] => (2, 8, "void *"),
            [b'*', ..] => (1, 8, "char *"),
            [b'#', ..] => (1, 8, "Class"),
            [b':', ..] => (1, 8, "SEL"),
            [b'q', ..] => (1, 8, "int64_t"),
            [b'Q', ..] => (1, 8, "uint64_t"),
            [b'd', ..] => (1, 8, "double"),
            [b'i' | b'l', ..] => (1, 4, "int32_t"),
            [b'I' | b'L', ..] => (1, 4, "uint32_t"),
            [b'f', ..] => (1, 4, "float"),
            [b's', ..] => (1, 2, "int16_t"),
            [b'S', ..] => (1, 2, "uint16_t"),
            [b'B', ..] => (1, 1, "_Bool"),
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
            getter: None,
            setter: None,
        });
        cursor = cursor.checked_add(width)?;
    }
    (!members.is_empty() && align == alignment && cursor.checked_next_multiple_of(align)? == size)
        .then_some(Storage::AnonymousRecord { members })
}

pub(super) fn encoded(raw: &str, size: u32, alignment: u32) -> Option<Storage> {
    // Clang prefixes a const-qualified ivar with `r`. Keep the original
    // encoding on ObjcIvar. Const qualification adds no layout information.
    let raw = raw.strip_prefix('r').unwrap_or(raw);
    match raw {
        "^?" if size == 8 && alignment == 8 => Some(Storage::OpaquePointer),
        _ => record(raw, size, alignment),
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
    fn qualified_pointer_and_padded_record_remain_partial() {
        assert!(matches!(encoded("r^?", 8, 8), Some(Storage::OpaquePointer)));
        for raw in ["^?i", "r^?^?", "rr^?", "@?", "^^?"] {
            assert!(encoded(raw, 8, 8).is_none());
        }
        let raw = r#"{?="n"s"count"S"live"B"p"^v"f"^?}"#;
        let Some(Storage::AnonymousRecord { members }) = encoded(raw, 24, 8) else {
            panic!()
        };
        assert_eq!(
            members
                .iter()
                .map(|m| (m.offset, m.size, m.spelling))
                .collect::<Vec<_>>(),
            [
                (0, 2, "int16_t"),
                (2, 2, "uint16_t"),
                (4, 1, "_Bool"),
                (8, 8, "void *"),
                (16, 8, "opaque_pointer")
            ]
        );
        assert!(encoded(raw, 21, 1).is_none());
        assert!(encoded(r#"{?="1st"^?}"#, 8, 8).is_none());
        assert!(encoded(r#"{?="flags"b7"f"^?}"#, 16, 8).is_none());
    }
}
