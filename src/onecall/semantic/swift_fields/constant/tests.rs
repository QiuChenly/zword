use super::*;
use crate::ir::{CallConvention, LiftStatus};
use crate::onecall::semantic::test_support::lift;

// Build one complete frame and supply the operations after beginAccess.
// Use a different offset from the fixture and an alternate x86 stack layout.
fn sample(arm: bool, writes: &[&str]) -> FunctionIr {
    let (mut code, tail): (Vec<_>, &[_]) = if arm {
        (
            vec![
                "ffc300d1", "fd7b02a9", "fd830091", // save fp/lr
                "80420091", "e1230091", "22008052", "030080d2", "40000094", // self + 16
            ],
            &["fd7b42a9", "ffc30091", "c0035fd6"],
        )
    } else {
        (
            vec![
                "4883ec18",
                "498d7d40",
                "4889e6",
                "ba01000000",
                "31c9",
                "e800010000", // self + 64
            ],
            &["4883c418", "c3"],
        )
    };
    code.extend_from_slice(writes);
    code.extend_from_slice(tail);
    lift(!arm, &code)
}

const ARM_ZERO: &str = "9f0a00f9"; // str xzr, [x20, #16]
const X86_ZERO: &str = "49c7454000000000"; // mov qword ptr [r13+64], 0

#[test]
fn whole_word_constants_are_methods_only() {
    let cases: &[(bool, &[&str], u64)] = &[
        (true, &[ARM_ZERO], 0),
        (true, &["e8008052", "880a00f9"], 7), // mov w8, #7, str x8
        (true, &["08008092", "880a00f9"], u64::MAX), // movn x8, #0
        (
            true,
            &["280080d2", "0804e0f2", "880a00f9"],
            (1_u64 << 53) + 1,
        ),
        (
            true,
            &["08008092", "0800a0f2", "0804e0f2", "880a00f9"],
            0x0020_ffff_0000_ffff,
        ),
        (false, &[X86_ZERO], 0),
        (false, &["49c745402a000000"], 42),
        (false, &["49c74540ffffffff"], u64::MAX), // sign-extended imm32
    ];
    for &(arm, writes, expected) in cases {
        let ir = sample(arm, writes);
        let (proof, bits) = infer(&ir, arm, |_| true)
            .unwrap_or_else(|| panic!("{writes:?}: {:?}", ir.blocks[0].instructions));
        let body = &ir.blocks[0].instructions;
        let call = if arm { 7 } else { 5 };
        assert_eq!(bits, expected);
        assert_eq!(proof.stores, [if arm { 16 } else { 64 }]);
        assert_eq!(proof.instructions, [body[call + writes.len()].address]);
        assert_eq!(
            proof.calls,
            [(body[call].address, "_swift_beginAccess".to_owned())]
        );
        assert!(infer(&ir, arm, |_| false).is_none());
        for setter in [false, true] {
            assert!(
                super::super::prove(&ir, arm, setter, |_| { Some(("_swift_beginAccess", None)) })
                    .is_none()
            );
        }
    }
}

#[test]
fn preserve_signedness_without_losing_precision() {
    for (ty, mangled, signed, literal) in [
        ("Swift.Int", "Si", true, "-1"),
        ("Swift.Int64", "s5Int64V", true, "-1"),
        ("Swift.UInt", "Su", false, "18446744073709551615"),
        ("Swift.UInt64", "s6UInt64V", false, "18446744073709551615"),
    ] {
        let name = crate::demangle_swift::demangle_type(mangled.as_bytes(), 0, None);
        assert_eq!(name.text(), Some(ty));
        assert!(typed(0, ty, mangled, Some(if signed { "Q" } else { "q" }), None).is_none());
        assert!(typed(0, ty, "Sd", None, None).is_none());
        let Some(Method::ConstantStore {
            literal: text,
            signed: sign,
            descriptor: None,
        }) = typed(u64::MAX, ty, mangled, Some(""), None)
        else {
            panic!("{ty}");
        };
        assert_eq!(text, literal);
        assert_eq!(sign, signed);
    }
    for ty in [
        "Swift.Bool",
        "Swift.Int32",
        "Swift.Double",
        "Swift.String",
        "Other.Int",
    ] {
        assert!(typed(0, ty, "Si", None, None).is_none(), "{ty}");
    }
}

#[test]
fn signedness_requires_a_matching_nominal_descriptor_slot_and_provider() {
    let check = |ty, reference, symbol: &str, provider: &str| {
        typed(
            u64::MAX,
            ty,
            reference,
            None,
            Some(super::super::DescriptorImport {
                slot: 0x8800,
                symbol: symbol.to_owned(),
                provider: provider.to_owned(),
            }),
        )
    };
    let core = "/usr/lib/swift/libswiftCore.dylib";
    let reference = "\\x02{0x8800}";
    let signed = "_$ss5Int64VMn";
    let unsigned = "_$ss6UInt64VMn";
    for (ty, symbol, other, expected) in [
        ("Swift.Int64", signed, unsigned, "-1"),
        ("Swift.UInt64", unsigned, signed, "18446744073709551615"),
    ] {
        assert!(
            matches!(check(ty, reference, symbol, core), Some(Method::ConstantStore { literal, .. }) if literal == expected)
        );
        assert!(check(ty, reference, other, core).is_none());
        assert!(check(ty, reference, symbol, "Other.dylib").is_none());
        assert!(check(ty, reference, "_$ss5Int64VMa", core).is_none());
        for raw in ["\\x01{0x8800}", "\\x02{0x8808}", "\\x02{0x8800}Sg"] {
            assert!(check(ty, raw, symbol, core).is_none());
        }
    }
}

#[test]
fn reject_other_results_memory_effects_and_unproven_values() {
    let cases: &[(bool, &[&str])] = &[
        (true, &[]),
        (true, &["9f0e00f9"]),                         // different word
        (true, &["9f1200b9"]),                         // str wzr, [x20, #16]
        (true, &["7f0a00f9"]),                         // different receiver
        (true, &["800a00f9"]),                         // volatile x0 clobbered by the call
        (true, &["e8000010", "880a00f9"]),             // ADR, not an integer
        (true, &["08000090", "880a00f9"]),             // ADRP
        (true, &["880a40f9", ARM_ZERO]),               // read the old word
        (true, &["0804e0f2", "880a00f9"]),             // unknown bits before MOVK
        (true, &["290080d2", "0804e0f2", "880a00f9"]), // initialized a different register
        (true, &["280080d2", "0800a072", "880a00f9"]), // unsupported 32-bit replacement
        (true, &[ARM_ZERO, ARM_ZERO]),
        (true, &[ARM_ZERO, "40000094"]),
        (true, &[ARM_ZERO, "000080d2"]), // explicit x0 result
        (true, &[ARM_ZERO, "f30314aa"]), // clobber preserved x19
        (false, &["49c7454800000000"]),  // different word
        (false, &["41c7454000000000"]),  // dword only
        (false, &["49c7464000000000"]),  // different receiver
        (false, &["49897d40"]),          // volatile rdi clobbered by the call
        (false, &["498b7d40", X86_ZERO]),
        (false, &[X86_ZERO, X86_ZERO]),
        (false, &[X86_ZERO, "e800010000"]),
        (false, &[X86_ZERO, "31c0"]),     // explicit rax result
        (false, &[X86_ZERO, "4c892c24"]), // overwrite exclusivity scratch with self
        (false, &[X86_ZERO, "4883c408"]), // unbalanced stack
    ];
    for &(arm, writes) in cases {
        assert!(
            infer(&sample(arm, writes), arm, |_| true).is_none(),
            "{writes:?}"
        );
    }
}

#[test]
fn require_a_complete_linear_body_and_a_verified_modify_call() {
    for (arm, zero, call) in [(true, ARM_ZERO, 7), (false, X86_ZERO, 5)] {
        let ir = sample(arm, &[zero]);
        let reject = |ir: &FunctionIr| assert!(infer(ir, arm, |_| true).is_none());
        let mut bad = ir.clone();
        bad.blocks[0].instructions[call].status = LiftStatus::Opaque;
        reject(&bad);
        let mut bad = ir.clone();
        bad.blocks[0].successors.push(ir.entry);
        reject(&bad);
        let mut bad = ir.clone();
        bad.blocks[0].instructions[call + 1].address += 1;
        reject(&bad);
        let mut bad = ir.clone();
        bad.blocks[0].instructions[call + 1].status = LiftStatus::Partial;
        reject(&bad);
        let mut bad = ir.clone();
        let Effect::AbiCall { convention, .. } = &mut bad.blocks[0].instructions[call].effects[0]
        else {
            panic!();
        };
        *convention = if arm {
            CallConvention::SysvAmd64
        } else {
            CallConvention::Aapcs64
        };
        reject(&bad);
        let mut bad = ir.clone();
        let Effect::Write { value, .. } = &mut bad.blocks[0].instructions[call - 2].effects[0]
        else {
            panic!();
        };
        *value = crate::ir::Value::Constant { value: 0, bits: 32 }; // read mode
        reject(&bad);
    }
}
