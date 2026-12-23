use super::*;
use iced_x86::{Decoder, DecoderOptions};

#[test]
fn intel_forwards_only_the_loaded_argument_and_complete_guarded_return() {
    let bytes = [
        0x48, 0x8b, 0x41, 0x08, 0x8b, 0x30, 0x48, 0x89, 0xcb, // load slot, int and save argv
        0xe8, 0x00, 0x01, 0, 0, 0x48, 0x8b, 0x0b, 0x48, 0x85, 0xc9, 0x74, 0x02, 0x89, 0x01, 0x48,
        0x8b, 0x05, 0, 0x02, 0, 0, 0x48, 0x8b, 0, 0x48, 0x3b, 0x45, 0xf0, 0x75, 0x07, 0x48, 0x83,
        0xc4, 0x28, 0x5b, 0x5d, 0xc3, 0xe8, 0, 0x03, 0, 0,
    ];
    let run = |bytes: &[u8], guard: bool, fail: bool| {
        let rows: Vec<_> = Decoder::new(64, bytes, DecoderOptions::NONE)
            .into_iter()
            .collect();
        intel(&rows, 0, 3, |_| guard, |_| fail)
    };
    let proof = run(&bytes, true, true).unwrap();
    assert_eq!(proof.arguments[0].transfer, "value32");
    assert_eq!(proof.result_store.as_deref(), Some("0x16"));
    assert!(run(&bytes, false, true).is_none());
    assert!(run(&bytes, true, false).is_none());
    for (index, byte) in [
        (3, 16),
        (5, 0x38),
        (8, 0xfb),
        (16, 0x4b),
        (19, 0xd2),
        (21, 3),
        (23, 0x11),
        (45, 0x5f),
    ] {
        let mut bad = bytes;
        bad[index] = byte;
        assert!(run(&bad, true, true).is_none(), "byte {index}");
    }
}

#[test]
fn arm_tracks_both_slots_and_the_saved_argv_register() {
    let code = [
        0xa940_a468,
        0xb940_0101,
        0xb940_0122,
        0xaa03_03f3,
        0x9400_0080,
        0xf940_0268,
        0xb400_0068,
        0xb900_0100,
        0x1400_0001,
        0xf940_0fe8,
        0x9000_0009,
        0xf940_5929,
        0xf940_0129,
        0xeb08_013f,
        0x5400_00a1,
        0xa943_7bfd,
        0xa942_4ff4,
        0x9101_03ff,
        0xd65f_03c0,
        0x9400_0040,
    ];
    let run = |code: &[u32]| {
        let words = code
            .iter()
            .enumerate()
            .map(|(i, w)| (i as u64 * 4, *w))
            .collect();
        arm(&words, 0, 16, |_| true, |_| true)
    };
    let proof = run(&code).unwrap();
    assert_eq!(proof.arguments.len(), 2);
    assert_eq!(proof.arguments[1].slot, 2);
    assert_eq!(proof.result_store.as_deref(), Some("0x1c"));
    for (i, bad) in [
        (0, 0xa940_a068),
        (1, 0xb940_0121),
        (2, 0xb940_0121),
        (3, 0xaa00_03f3),
        (5, 0xf940_0288),
        (6, 0xb500_0068),
        (7, 0xb900_0101),
        (8, 0x1400_0002),
        (17, 0x9101_03e0),
        (18, 0xd503_201f),
        (19, 0xd65f_03c0),
    ] {
        let mut changed = code;
        changed[i] = bad;
        assert!(run(&changed).is_none(), "instruction {i}");
    }
}

#[test]
fn duplicate_claims_include_unproven_forwarders() {
    let mut claims = Claims::default();
    let mut args = Loads::default();
    args.pointer(1, 8, 0x120).unwrap();
    let proof = args.finish([1, 2], None).unwrap();
    assert_eq!(proof.arguments[0].transfer, "indirect");
    claims.observe(0x500, 0x100, 0, Some(proof));
    claims.observe(0x500, 0x200, 2, None);
    assert!(claims.shared.contains(&0x500));
    let mut args = Loads::default();
    args.pointer(1, 16, 0x120).unwrap();
    assert!(args.finish([1, 2], None).is_none());
}
