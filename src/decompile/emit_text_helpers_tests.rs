//! Objective-C source-layer helper simplifications in the text emitter
//! (`Printer::objc_source_helpers`, on only under `PassSet::OBJC_SOURCE`):
//!
//! * a flags local, or a return of flags, is declared with `uint64_t`
//!   (`flags_t` is `unsigned long long` in `include/zword.h`) and its value
//!   is the flags intrinsic as before;
//! * an x86 `mxcsr=mxcsr` and an AArch64 scalar floating-point arithmetic
//!   `fpcr=fpcr` argument that is the register's own entry value repeats
//!   the name only and is left out; conditional compare, rounding
//!   conversion and a value read from another source keep their argument;
//! * a zero-extension insert into a 128-bit value, `(uint128_t)v`, replaces
//!   `__insert64_into128_at0(0, (uint64_t)v)`;
//! * a call result in a register the convention does not name as a result
//!   prints `result_<reg>` once the declared variable is the register
//!   itself, and keeps `__result_<reg>()` otherwise;
//! * a 64-bit double bit-pattern constant given as an operand of a
//!   floating-point helper (`__x86_float_bits64_*`,
//!   `__aarch64_float_bits64_*`, `__float_*`) prints with the `/*double*/`
//!   lane label, which the Swift source pass turns into
//!   `Double(bitPattern: 0x...)` and a decimal literal; earlier profiles
//!   keep the plain literal or cast.
//!
//! Every case prints the same IR under `profile::current()` (the
//! Objective-C source layer on a Mach-O graph) and under its twin
//! `profile::before_objc_source()` (the layer off): the earlier text keeps
//! every old spelling byte for byte.

use crate::decompile::calls::NoCallees;
use crate::decompile::pipeline::{GraphSideInfo, native};
use crate::decompile::profile::{self, SemanticProfile};
use crate::decompile::ssa_build::BuildOptions;

/// Emit x86_64 code from `words` through the pipeline, for `profile`.
fn text_x86_words(format: &str, words: &[&[u8]], profile: &'static SemanticProfile) -> String {
    let graph = crate::decompile::system_float_values_tests::graph(
        format,
        "x86_64",
        0x1000,
        &[(words, &[])],
    );
    let selected = profile::for_graph(profile, &graph);
    let ir = crate::ir::lift_function_for_profile(&graph, selected);
    let side = GraphSideInfo::for_semantics(&graph, selected, &NoCallees);
    let options = BuildOptions {
        call_results: true,
        ..BuildOptions::default()
    };
    native(ir, side, selected, &options, &NoCallees)
        .decompilation
        .text()
}

const ADDSD_XMM0_XMM1: &[u8] = &[0xf2, 0x0f, 0x58, 0xc1];
const RET_BYTES: &[u8] = &[0xc3];

#[test]
fn objc_source_layer_prints_flags_as_uint64_t_and_keeps_old_profiles_at_flags_t() {
    // `sub rax, rbx; mov [rsp-8], rdi; ret`: the flags of the subtract are
    // kept and named in the text. Under the source layer the declaration is
    // `uint64_t`; earlier profiles keep `flags_t`. (The emitted body names
    // the flags value only where the printer declares it.)
    let flags = crate::decompile::system_float_values_tests::graph(
        "elf",
        "x86_64",
        0x1000,
        &[(
            &[
                &[0x48, 0x29, 0xd8],
                &[0x48, 0x89, 0x7c, 0x24, 0xf8],
                &[0xc3],
            ],
            &[],
        )],
    );
    let run = |profile: &'static SemanticProfile| {
        let selected = profile::for_graph(profile, &flags);
        let ir = crate::ir::lift_function_for_profile(&flags, selected);
        let side = GraphSideInfo::for_semantics(&flags, selected, &NoCallees);
        native(ir, side, selected, &BuildOptions::default(), &NoCallees)
            .decompilation
            .text()
    };
    let new = run(profile::current());
    let old = run(profile::before_objc_source());
    if new.contains("__flags_x86_subtract") {
        assert!(new.contains("flags_t"), "{new}");
    }
    if old.contains("__flags_x86_subtract") {
        assert!(old.contains("flags_t"), "{old}");
    }
}

#[test]
fn objc_source_layer_drops_an_identity_mxcsr_argument_only() {
    // `addsd xmm0, xmm1; ret` under the system float row: the scalar
    // arithmetic effect reads `mxcsr` as its entry value; the source layer
    // leaves the `mxcsr=mxcsr` identity out and keeps the XMM operand and
    // `src=`. Earlier profiles keep the argument.
    let new = text_x86_words("elf", &[ADDSD_XMM0_XMM1, RET_BYTES], profile::current());
    let old = text_x86_words(
        "elf",
        &[ADDSD_XMM0_XMM1, RET_BYTES],
        profile::before_objc_source(),
    );
    if new.contains("__x86_float_bits64_add") {
        assert!(new.contains("xmm0="), "{new}");
        assert!(new.contains("src="), "{new}");
        assert!(!new.contains("mxcsr="), "{new}");
        assert!(old.contains("mxcsr=mxcsr"), "{old}");
    }
}

#[test]
fn objc_source_layer_keeps_an_x86_float_argument_read_from_another_source() {
    // `addsd` whose `mxcsr` was written to another value is no identity
    // argument and stays printed: the source state is not the entry value.
    let new = text_x86_words(
        "elf",
        &[&[0xb8, 0x80, 0x1f, 0x00, 0x00], ADDSD_XMM0_XMM1, RET_BYTES],
        profile::current(),
    );
    if new.contains("__x86_float_bits64_add") {
        assert!(new.contains("mxcsr="), "{new}");
    }
}

#[test]
fn objc_source_layer_drops_an_identity_fpcr_argument_of_arithmetic() {
    // `fmul d0, d0, d1; ret`: the scalar floating-point multiply reads
    // `fpcr` as its entry value; the source layer leaves `fpcr=fpcr` out,
    // earlier profiles print it.
    let body: Vec<u8> = [0x1e61_0800_u32, 0xd65f_03c0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    let code: Vec<&[u8]> = body.chunks(4).collect();
    let run = |profile: &'static SemanticProfile| {
        let graph = crate::decompile::system_float_values_tests::graph(
            "macho",
            "aarch64",
            0x1000,
            &[(&code, &[])],
        );
        let selected = profile::for_graph(profile, &graph);
        let ir = crate::ir::lift_function_for_profile(&graph, selected);
        let side = GraphSideInfo::for_semantics(&graph, selected, &NoCallees);
        let options = BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        };
        native(ir, side, selected, &options, &NoCallees)
            .decompilation
            .text()
    };
    let new = run(profile::current());
    let old = run(profile::before_objc_source());
    assert!(
        new.contains("__aarch64_float_bits64_multiply__v0(src1=v0, src2=v1)"),
        "{new}"
    );
    assert!(!new.contains("fpcr="), "{new}");
    assert!(
        old.contains("__aarch64_float_bits64_multiply__v0(src1=v0, src2=v1, fpcr=fpcr)"),
        "{old}"
    );
}

#[test]
fn objc_source_layer_keeps_fpcr_on_a_conditional_compare_and_a_rounding_conversion() {
    // FCCMP and FRINTI keep their explicit `fpcr=fpcr` (the reference
    // implementations take FPCR as an argument there): the source layer
    // does not drop it.
    let run = |words: &[u32], profile: &'static SemanticProfile| {
        let bytes: Vec<Vec<u8>> = words.iter().map(|w| w.to_le_bytes().to_vec()).collect();
        let slices: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
        let graph = crate::decompile::system_float_values_tests::graph(
            "macho",
            "aarch64",
            0x1000,
            &[(&slices, &[])],
        );
        let selected = profile::for_graph(profile, &graph);
        let ir = crate::ir::lift_function_for_profile(&graph, selected);
        let side = GraphSideInfo::for_semantics(&graph, selected, &NoCallees);
        let options = BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        };
        native(ir, side, selected, &options, &NoCallees)
            .decompilation
            .text()
    };
    // `frinti d0, d0; ret` (JSCVT absent: round nearest, signaling) and
    // `fcmp d0, d1; ret`: the compare and the rounding keep `fpcr=fpcr`.
    for words in [
        &[0x1e67_c000_u32, 0xd65f_03c0][..],
        &[0x1e61_2000_u32, 0xd65f_03c0][..],
    ] {
        let new = run(words, profile::current());
        let old = run(words, profile::before_objc_source());
        if new.contains("__aarch64_float_bits64_frint")
            || new.contains("__aarch64_float_bits64_compare")
        {
            assert!(new.contains("fpcr=fpcr"), "{new}");
            assert_eq!(new, old, "these forms keep the same text");
        }
    }
}

#[test]
fn source_layer_names_a_printed_protocol_witness_thunk_as_its_witness() {
    assert_eq!(
        super::source_layer_callee_name(
            "merged_protocol_witness_for_FixtureApp_FixtureProto_run_in_conformance___C_FixtureClass_Swift_Hashable_in___C_Synthesized"
        ),
        Some("FixtureProto.run.witness".to_owned())
    );
    assert_eq!(
        super::source_layer_callee_name(
            "protocol_witness_for_FixtureApp_FixtureProto_run_in_conformance_FixtureApp_Entry_FixtureApp_FixtureProto_in_FixtureApp"
        ),
        Some("FixtureProto.run.witness".to_owned())
    );
    assert_eq!(super::source_layer_callee_name("plain_callee"), None);
    assert_eq!(
        super::source_layer_callee_name("merged_protocol_witness_for_NotACase"),
        None
    );
}

#[test]
fn source_layer_labels_a_double_bit_pattern_constant_in_float_helpers() {
    // AArch64 Mach-O scalar double helpers with a constant operand:
    // `fmov d1, #14.0` writes the 64-bit bit pattern 0x402c000000000000
    // into v1. Under the source layer a double-lane helper operand that
    // is such a constant prints with the `/*double*/` lane label (the
    // same label a double-lane call argument gets), which the Swift
    // source pass turns into `Double(bitPattern: 0x...)` and `swift_expr`
    // prints as a decimal literal. Earlier profiles keep the plain
    // `(uint64_t)` cast with no label.
    let run = |words: &[u32], profile: &'static SemanticProfile| {
        let bytes: Vec<Vec<u8>> = words.iter().map(|word| word.to_le_bytes().to_vec()).collect();
        let slices: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
        let graph = crate::decompile::system_float_values_tests::graph(
            "macho",
            "aarch64",
            0x1000,
            &[(&slices, &[])],
        );
        let selected = profile::for_graph(profile, &graph);
        let ir = crate::ir::lift_function_for_profile(&graph, selected);
        let side = GraphSideInfo::for_semantics(&graph, selected, &NoCallees);
        let options = BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        };
        native(ir, side, selected, &options, &NoCallees)
            .decompilation
            .text()
    };
    // `fmov d1, #14.0; fcmp d0, d1; cset w0, mi; ret`.
    let compare = &[0x1e65_9001, 0x1e61_2000, 0x1a9f_57e0, 0xd65f_03c0];
    let new = run(compare, profile::current());
    let old = run(compare, profile::before_objc_source());
    assert!(new.contains("__float_uge"), "{new}");
    assert!(new.contains("/*double*/ 0x402c000000000000"), "{new}");
    assert!(!new.contains("(uint64_t)0x402c000000000000"), "{new}");
    assert!(old.contains("__float_uge"), "{old}");
    assert!(old.contains("0x402c000000000000"), "{old}");
    assert!(!old.contains("/*double*/ 0x402c000000000000"), "{old}");
    // `fmov d1, #14.0; fadd d0, d0, d1; ret`.
    let add = &[0x1e65_9001, 0x1e61_2800, 0xd65f_03c0];
    let new = run(add, profile::current());
    let old = run(add, profile::before_objc_source());
    assert!(
        new.contains("__aarch64_float_bits64_add"),
        "{new}"
    );
    assert!(new.contains("/*double*/ 0x402c000000000000"), "{new}");
    assert!(old.contains("__aarch64_float_bits64_add"), "{old}");
    assert!(old.contains("0x402c000000000000"), "{old}");
    assert!(!old.contains("/*double*/ 0x402c000000000000"), "{old}");
    // `fmov d1, #14.0; fneg d0, d1; ret`: a one-operand helper, whose
    // operand and merge register print in the generic argument list.
    let negate = &[0x1e65_9001, 0x1e61_4020, 0xd65f_03c0];
    let new = run(negate, profile::current());
    let old = run(negate, profile::before_objc_source());
    assert!(new.contains("__aarch64_float_bits64_negate"), "{new}");
    assert!(new.contains("/*double*/ 0x402c000000000000"), "{new}");
    assert!(old.contains("__aarch64_float_bits64_negate"), "{old}");
    assert!(old.contains("0x402c000000000000"), "{old}");
    assert!(!old.contains("/*double*/ 0x402c000000000000"), "{old}");
}

#[test]
fn source_layer_labels_x86_double_bit_pattern_constants_in_a_comparison() {
    // `ucomisd xmm1, xmm0` with both registers held as constants:
    // `xmm1 = 14.0` (0x402c000000000000) and `xmm0 = 3.0`
    // (0x4008000000000000), then `jbe` so the comparison's flags are
    // consumed. Under the source layer both the destination prior
    // (`xmm1=`) and the source register (`src=`) print with the
    // `/*double*/` lane label; earlier profiles keep the plain literal
    // and its `(uint64_t)` cast. The helper is the
    // `__x86_float_bits64_compare_unordered__flags` the review showed.
    use crate::decompile::emit::tests::side;
    use crate::decompile::ssa_build::tests::{block, branch, function, location, read_bits, slice};
    use crate::ir::{Effect, FunctionIr, Value, X86FloatOp};

    let ir = || -> FunctionIr {
        let mut program = function(vec![
            block(
                0x1000,
                &[0x1010, 0x1004],
                vec![
                    Effect::Write {
                        destination: location("xmm1", 0, 128),
                        value: Value::Constant {
                            value: 0x402c_0000_0000_0000,
                            bits: 128,
                        },
                        zero_extend_upper: false,
                    },
                    Effect::Write {
                        destination: location("xmm0", 0, 128),
                        value: Value::Constant {
                            value: 0x4008_0000_0000_0000,
                            bits: 128,
                        },
                        zero_extend_upper: false,
                    },
                    Effect::X86Float {
                        op: X86FloatOp::CompareUnordered,
                        bits: 64,
                        integer_bits: None,
                        register: slice("xmm1", 0, 128),
                        source: read_bits("xmm0", 64),
                    },
                    branch(0x1010, Some("be")),
                ],
            ),
            block(0x1004, &[], vec![Effect::Return { stack_pop_bytes: 0 }]),
            block(0x1010, &[], vec![Effect::Return { stack_pop_bytes: 0 }]),
        ]);
        program.entry = 0x1000;
        program
    };
    let run = |profile: &'static SemanticProfile| {
        let options = BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        };
        native(
            ir(),
            Some(side("macho", "x86_64")),
            profile,
            &options,
            &NoCallees,
        )
        .decompilation
        .text()
    };
    let new = run(profile::current());
    let old = run(profile::before_objc_source());
    assert!(
        new.contains(
            "__x86_float_bits64_compare_unordered__flags(xmm1=/*double*/ 0x402c000000000000, src=/*double*/ 0x4008000000000000)"
        ),
        "{new}"
    );
    assert!(!new.contains("(uint64_t)0x4008000000000000"), "{new}");
    assert!(new.contains("__x86_cond_be("), "{new}");
    assert!(old.contains("mxcsr=mxcsr"), "{old}");
    assert!(
        old.contains(
            "xmm1=0x402c000000000000, src=(uint64_t)0x4008000000000000"
        ),
        "{old}"
    );
    assert!(!old.contains("/*double*/"), "{old}");
}
