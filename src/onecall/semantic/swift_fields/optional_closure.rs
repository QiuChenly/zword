//! A Swift optional thick function carries a code pointer and a context.
//! Observe the nil return and the non-nil tail call before assigning an ARC
//! effect to a local helper. Direct calls to retain/release do not prove it.
use super::{FixupTable, Image, ImageMetadata, runtime};

#[derive(Debug, Clone, Copy)]
pub(in crate::onecall::semantic) struct Helper {
    pub entry: u64,
    pub nil_return: u64,
    pub tail: u64,
    pub target: u64,
}

fn decode(pc: u64, arm: bool, bytes: &[u8]) -> Option<Helper> {
    let (nil_return, tail, target) = if arm {
        // cbz x0, ret / mov x0, x1 / b runtime / ret x30
        let words: &[u8; 16] = bytes.try_into().ok()?;
        if pc % 4 != 0
            || words[..4] != 0xb4000060u32.to_le_bytes()
            || words[4..8] != 0xaa0103e0u32.to_le_bytes()
            || words[12..] != 0xd65f03c0u32.to_le_bytes()
        {
            return None;
        }
        let tail = pc.checked_add(8)?;
        let (target, false) =
            crate::dyld_code::branch(u32::from_le_bytes(words[8..12].try_into().ok()?), tail)?
        else {
            return None;
        };
        (pc.checked_add(12)?, tail, target)
    } else {
        // push rbp / mov rbp,rsp / test rdi,rdi / je pop-and-ret /
        // mov rdi,rsi / pop rbp / jmp runtime / pop rbp / ret
        let [
            0x55,
            0x48,
            0x89,
            0xe5,
            0x48,
            0x85,
            0xff,
            0x74,
            9,
            0x48,
            0x89,
            0xf7,
            0x5d,
            0xe9,
            rel @ ..,
            0x5d,
            0xc3,
        ] = bytes
        else {
            return None;
        };
        let end = pc.checked_add(18)?;
        let disp = i32::from_le_bytes(rel.try_into().ok()?);
        (
            pc.checked_add(19)?,
            pc.checked_add(13)?,
            end.checked_add_signed(disp.into())?,
        )
    };
    Some(Helper {
        entry: pc,
        nil_return,
        tail,
        target,
    })
}

pub(super) fn resolve<'a>(
    image: &Image,
    md: &ImageMetadata,
    table: &'a FixupTable,
    pc: u64,
) -> Option<(&'a str, Helper)> {
    let arm = md.meta.is_arm64();
    let len = if arm { 16 } else { 20 };
    // MachoMeta copies metadata, not the contents of __text. Validate the
    // section descriptor and read only this bounded range from the image.
    let end = pc.checked_add(len)?;
    if !table.is_exhaustive()
        || !image.is_executable_address(pc)
        || !md.meta.sections.iter().any(|section| {
            section.name == "__text"
                && section.flags & 0x8000_0400 != 0
                && pc >= section.address
                && end - section.address <= section.size
        })
    {
        return None;
    }
    let bytes = image.read_mapped_bytes(pc, len as usize).ok()?;
    let helper = decode(pc, arm, &bytes.bytes)?;
    let name = runtime(image, md, table, helper.target)?;
    matches!(name, "_swift_retain" | "_swift_release").then_some((name, helper))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_exits_and_the_context_transfer_are_required() {
        let arm: Vec<u8> = [0xb4000060u32, 0xaa0103e0, 0x14000010, 0xd65f03c0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let intel = b"\x55\x48\x89\xe5\x48\x85\xff\x74\x09\x48\x89\xf7\x5d\xe9\x40\0\0\0\x5d\xc3";
        assert_eq!(decode(0x2000, true, &arm).unwrap().target, 0x2048);
        assert_eq!(decode(0x2000, false, intel).unwrap().target, 0x2052);
        for (is_arm, bytes, positions) in [
            (true, arm.as_slice(), [0, 6, 11, 12]),
            (false, intel.as_slice(), [8, 11, 13, 18]),
        ] {
            for index in positions {
                let mut bad = bytes.to_vec();
                bad[index] ^= if is_arm && index == 11 { 0x80 } else { 1 };
                assert!(decode(0x2000, is_arm, &bad).is_none());
            }
            assert!(decode(u64::MAX - 3, is_arm, bytes).is_none());
            assert!(decode(0x2000, is_arm, &bytes[1..]).is_none());
        }
    }

    #[test]
    fn ownership_requires_the_original_code_and_context_in_order() {
        use super::super::{Abi, Field, Frame, Input, Proof, State};
        let abi = Abi::new(true);
        let helper = Helper {
            entry: 0x2000,
            nil_return: 0x200c,
            tail: 0x2008,
            target: 0x3000,
        };
        for write in [false, true] {
            let (good, wrong) = if write {
                ("_swift_release", "_swift_retain")
            } else {
                ("_swift_retain", "_swift_release")
            };
            let check = |first, second, symbol, via_helper| {
                let mut proof = Proof {
                    write,
                    offset: Some(32),
                    loads: vec![32, 40],
                    stores: if write { vec![32, 40] } else { vec![] },
                    calls: vec![(0x1000, "_swift_beginAccess".to_owned())],
                    ..Default::default()
                };
                let mut state = State::default();
                state
                    .regs
                    .extend([("sp", Frame(-64)), ("x0", first), ("x1", second)]);
                proof.call(&mut state, &abi, symbol, 0x1010, via_helper)
            };
            assert!(check(Field(32), Field(40), good, Some(helper)).is_some());
            assert!(check(Field(32), Field(40), good, None).is_none());
            assert!(check(Field(32), Field(40), wrong, Some(helper)).is_none());
            assert!(check(Field(40), Field(32), good, Some(helper)).is_none());
            assert!(check(Field(32), Input(1), good, Some(helper)).is_none());
        }
    }

    #[test]
    fn function_type_must_be_the_immediate_optional_argument() {
        use crate::demangle_swift::{demangle_type, optional_native_function};
        for (spelling, expected) in [
            ("yycSg", true),
            ("yyYbScMYccSg", true),
            ("yyXBSg", false),
            ("yyXCSg", false),
            ("yyXESg", false),
            ("yycSgSg", false),
            ("yyc", false),
            ("yxcSg", false),
            ("SayyycGSg", false),
            ("SSSg", false),
        ] {
            let ty = demangle_type(spelling.as_bytes(), 0, None);
            assert_eq!(
                optional_native_function(spelling, ty.text().unwrap_or("")),
                expected,
                "{spelling}"
            );
        }
        assert!(!optional_native_function(
            "yycSg",
            "Swift.Optional<Swift.Int>"
        ));
    }
}
