//! Floating-point argument sites of selector stubs and direct message sends
//! under the Objective-C source layer (semantic row 83).
//!
//! A Mach-O AArch64 graph selects row 83 with `PassSet::OBJC_SOURCE`
//! (`profile::current()`). The builder lists the V0 to V7 argument
//! registers the function wrote for a call as candidate arguments, and
//! call recovery appends the written bank after the stub's integer
//! arguments (`calls::selector_stub_arguments`). Without the source layer
//! the profile keeps the earlier sites, which name no argument register,
//! so the stub's argument list is unchanged.

use super::*;
use crate::decompile::emit::tests::side;
use crate::decompile::ssa_build::tests::{
    absolute, based, constant, instruction, location, read, straight_line, write,
};
use crate::ir::{AARCH64_PE_GAPS_IR_SCHEMA_VERSION, ControlTarget, Value};

/// The selector stub's address, a second callee that clobbers the argument
/// registers, the direct `objc_msgSend` address with the selector
/// references its callers load into `rsi`, and the Double 14.0 bit pattern
/// an `fmov d0, #14.0` writes.
const STUB: u64 = 0x9000;
const OTHER: u64 = 0x9100;
const RESULT_CALL: u64 = 0x9200;
const SEND: u64 = 0x9300;
const BOUNDS: u64 = 0x9400;
const CONTAINS: u64 = 0x9500;
const SEL_LOCATION: u64 = 0x7300;
const SEL_CONVERT: u64 = 0x7308;
const SEL_FONT: u64 = 0x7310;
const FOURTEEN: u64 = 0x402c_0000_0000_0000;

/// A callee source naming the selector stub at `STUB`, the bounds stub at
/// `BOUNDS`, the direct `objc_msgSend` message-send entry at `SEND` with
/// its selector references, and a plain callee at `OTHER`.
struct NamedStub(&'static str);

impl CalleeSource for NamedStub {
    fn name(&self, address: u64) -> Option<String> {
        match address {
            STUB => Some(self.0.to_owned()),
            OTHER => Some("other".to_owned()),
            RESULT_CALL => Some("objc_msgSend_locationInWindow".to_owned()),
            SEND => Some("objc_msgSend".to_owned()),
            BOUNDS => Some("objc_msgSend_bounds".to_owned()),
            CONTAINS => Some("CGRectContainsPoint".to_owned()),
            _ => None,
        }
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        match slot {
            RESULT_CALL | SEL_LOCATION => Some("locationInWindow".to_owned()),
            SEL_CONVERT => Some("convertPoint:fromView:".to_owned()),
            SEL_FONT => Some("systemFontOfSize:weight:".to_owned()),
            BOUNDS => Some("bounds".to_owned()),
            _ => None,
        }
    }
}

/// One instruction per effect from 0x1000 in steps of 4, a call marked
/// partial as the lifter marks it, under IR schema 60.
fn program(effects: Vec<Effect>) -> FunctionIr {
    let mut ir = straight_line(
        effects
            .into_iter()
            .enumerate()
            .map(|(index, effect)| {
                let status = match effect {
                    Effect::AbiCall { .. } => LiftStatus::Partial,
                    _ => LiftStatus::Exact,
                };
                instruction(0x1000 + index as u64 * 4, status, vec![effect])
            })
            .collect(),
    );
    ir.schema_version = AARCH64_PE_GAPS_IR_SCHEMA_VERSION;
    ir
}

/// `fmov dN, #14.0` as the A64 scalar floating-point lifter lowers it: a
/// 128-bit write of the 64-bit constant zero-extended to the whole V
/// register.
fn fmov_double(root: &str, bits: u64) -> Effect {
    Effect::Write {
        destination: location(root, 0, 128),
        value: Value::Extend {
            value: Box::new(constant(bits)),
            bits: 128,
            signed: false,
        },
        zero_extend_upper: false,
    }
}

fn call_to_conv(address: u64, convention: CallConvention) -> Effect {
    Effect::AbiCall {
        target: ControlTarget::Direct { address },
        convention,
        link_address: None,
        go_evidence: None,
    }
}

fn call_to(address: u64) -> Effect {
    call_to_conv(address, CallConvention::Aapcs64)
}

fn call_stub() -> Effect {
    call_to(STUB)
}

fn call_other() -> Effect {
    call_to(OTHER)
}

fn register_return() -> Effect {
    Effect::RegisterReturn {
        target: read("x30"),
    }
}

fn plain_return() -> Effect {
    Effect::Return { stack_pop_bytes: 0 }
}

/// `movsd xmmN, [base+disp]` / `ldr dN, [base+disp]`: a 64-bit memory
/// load zero-extended into the whole 128-bit register.
fn load_double_into(root: &str, base: &str, displacement: i64) -> Effect {
    Effect::Write {
        destination: location(root, 0, 128),
        value: Value::Extend {
            value: Box::new(Value::Read {
                location: Box::new(crate::ir::Location::Memory {
                    address: based(base, displacement),
                    bits: 64,
                }),
            }),
            bits: 128,
            signed: false,
        },
        zero_extend_upper: false,
    }
}

/// `movsd xmmN, [absolute]`: a RIP-relative literal-pool load, the
/// 64-bit memory value zero-extended into the whole 128-bit register.
fn load_double_absolute(root: &str, address: u64) -> Effect {
    Effect::Write {
        destination: location(root, 0, 128),
        value: Value::Extend {
            value: Box::new(Value::Read {
                location: Box::new(crate::ir::Location::Memory {
                    address: absolute(address),
                    bits: 64,
                }),
            }),
            bits: 128,
            signed: false,
        },
        zero_extend_upper: false,
    }
}

/// `movsd [base+disp], xmmN`: a 64-bit store of a scalar register to memory.
fn store_double_from(root: &str, base: &str, displacement: i64) -> Effect {
    Effect::Write {
        destination: crate::ir::Location::Memory {
            address: based(base, displacement),
            bits: 64,
        },
        value: Value::Read {
            location: Box::new(location(root, 0, 64)),
        },
        zero_extend_upper: false,
    }
}

/// `movups [base+disp], xmmN`: a 128-bit vector store to memory.
fn store_vector_from(root: &str, base: &str, displacement: i64) -> Effect {
    Effect::Write {
        destination: crate::ir::Location::Memory {
            address: based(base, displacement),
            bits: 128,
        },
        value: Value::Read {
            location: Box::new(location(root, 0, 128)),
        },
        zero_extend_upper: false,
    }
}

/// A whole-register copy `mov vN.16b, vM.16b` (both 128-bit slices).
fn copy_register(destination: &str, source: &str) -> Effect {
    Effect::Write {
        destination: location(destination, 0, 128),
        value: Value::Read {
            location: Box::new(location(source, 0, 128)),
        },
        zero_extend_upper: false,
    }
}

/// `mov rsi, [slot]` on System V AMD64: a 64-bit load from an absolute
/// selector-reference slot into a register.
fn load_selector_slot(root: &str, slot: u64) -> Effect {
    write(
        root,
        Value::Read {
            location: Box::new(crate::ir::Location::Memory {
                address: absolute(slot),
                bits: 64,
            }),
        },
    )
}

/// A plain Mach-O function (`nop; ret`) whose profile selection is
/// semantic row 83 with `PassSet::OBJC_SOURCE` in `current()`.
fn selection_graph(architecture: &str) -> FunctionGraph {
    let (nop, ret): (&[u8], &[u8]) = if architecture == "x86_64" {
        (&[0x90], &[0xc3])
    } else {
        (&[0x1f, 0x20, 0x03, 0xd5], &[0xc0, 0x03, 0x5f, 0xd6])
    };
    let bytes: &[&[u8]] = &[nop, ret];
    crate::decompile::system_float_values_tests::graph(
        "macho",
        architecture,
        0x1000,
        &[(bytes, &[])],
    )
}

/// The graph-selected profiles with and without the Objective-C source
/// layer (`profile::before_objc_source()`): they differ only by that bit.
fn profiles_for(architecture: &str) -> (&'static SemanticProfile, &'static SemanticProfile) {
    let graph = selection_graph(architecture);
    let before = profile::for_graph(profile::before_objc_source(), &graph);
    let source = profile::for_graph(profile::current(), &graph);
    assert_eq!(
        profile::base_profile_id(before.id),
        profile::SYSTEM_FLOAT_VALUES_PROFILE,
        "{architecture}"
    );
    assert_eq!(
        profile::base_profile_id(source.id),
        profile::SYSTEM_FLOAT_VALUES_PROFILE,
        "{architecture}"
    );
    assert!(!before.renders_objc_source(), "{architecture}");
    assert!(source.renders_objc_source(), "{architecture}");
    assert_eq!(
        source.id,
        before.id | profile::OBJC_SOURCE_PROFILE_OFFSET,
        "{architecture}"
    );
    (before, source)
}

fn profiles() -> (&'static SemanticProfile, &'static SemanticProfile) {
    profiles_for("aarch64")
}

fn run_pipeline_on(
    ir: FunctionIr,
    architecture: &str,
    profile: &'static SemanticProfile,
    callees: &dyn CalleeSource,
) -> Output {
    native(
        ir,
        Some(side("macho", architecture)),
        profile,
        &BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        },
        callees,
    )
}

fn run_pipeline(
    ir: FunctionIr,
    profile: &'static SemanticProfile,
    callees: &dyn CalleeSource,
) -> Output {
    run_pipeline_on(ir, "aarch64", profile, callees)
}

/// The register roots of the HIR call site's candidate arguments, in
/// listing order.
fn call_site_arg_roots(function: &hir::Function) -> Vec<String> {
    let site = function
        .values
        .iter()
        .find_map(|value| match &value.op {
            Op::Call(site) => Some(site),
            _ => None,
        })
        .expect("one call site");
    site.args
        .iter()
        .filter_map(|arg| match arg.loc {
            hir::ArgLoc::Register(var) => Some(function.var_name(var)),
        })
        .collect()
}

/// The register roots of the HIR call site at instruction `address`.
fn call_site_arg_roots_at(function: &hir::Function, address: u64) -> Vec<String> {
    let site = function
        .values
        .iter()
        .find_map(|value| {
            let Op::Call(site) = &value.op else {
                return None;
            };
            let instruction = function.origins.members(value.origin).first().copied()?;
            let insn = function.insns.get(instruction as usize)?;
            (insn.address == address).then_some(site)
        })
        .unwrap_or_else(|| panic!("a call site at {address:#x}"));
    site.args
        .iter()
        .filter_map(|arg| match arg.loc {
            hir::ArgLoc::Register(var) => Some(function.var_name(var)),
        })
        .collect()
}

/// The recovered call's argument places as register roots (or stack
/// offsets).
fn recovered_places(function: &hir::Function, call: &calls::RecoveredCall) -> Vec<String> {
    call.args
        .iter()
        .map(|arg| match arg.place {
            calls::ArgPlace::Register(var) => function.var_name(var),
            calls::ArgPlace::Stack { offset } => format!("stack+{offset:#x}"),
        })
        .collect()
}

fn stub_line(printed: &str) -> String {
    printed
        .lines()
        .find(|line| line.contains("objc_msgSend_setRowSpacing("))
        .unwrap_or_else(|| panic!("no stub call line in {printed}"))
        .to_owned()
}

#[test]
fn an_aarch64_selector_stub_lists_and_prints_a_written_float_argument() {
    let callees = NamedStub("objc_msgSend_setRowSpacing");
    let (_, source) = profiles();
    let effects = || {
        vec![
            write("x0", read("x20")),
            write("x2", read("x21")),
            fmov_double("v0", FOURTEEN),
            call_stub(),
            register_return(),
        ]
    };
    // The candidate arguments of a build with no float sites: x0 to x7.
    let baseline = ssa_build::build(
        &program(effects()),
        &BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        },
    )
    .expect("SSA");
    let mut expected = call_site_arg_roots(&baseline.function);
    assert_eq!(expected, ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7"]);
    // The written v0 site adds the V register after the integer registers.
    expected.push("v0".to_owned());

    let output = run_pipeline(program(effects()), source, &callees);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    assert_eq!(call_site_arg_roots(function), expected);
    let emitted = output.emitted.as_ref().expect("emitted");
    let [call] = emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(recovered_places(function, call), ["x0", "x2", "v0"]);
    let float = call.args.last().expect("float argument");
    // Simplification folds the 128-bit zero extension of the 64-bit double
    // into a 128-bit constant, whose scalar lane is no longer recorded.
    assert_eq!(float.float, Some(calls::FloatLane::Register));
    assert!(!call.hide_arguments && !call.show_objc_receiver);
    assert!(
        function
            .issues
            .iter()
            .all(|issue| issue.kind != IssueKind::FloatCallArgumentNotRendered),
        "{:?}",
        function.issues
    );
    let printed = output.decompilation.text();
    let line = stub_line(&printed);
    assert!(
        line.contains("(x20, x21, /*v0*/ 0x402c000000000000"),
        "{printed}"
    );
}

#[test]
fn without_the_source_layer_the_aarch64_selector_stub_lists_no_float_argument() {
    let callees = NamedStub("objc_msgSend_setRowSpacing");
    let (before, source) = profiles();
    let effects = || {
        vec![
            write("x0", read("x20")),
            write("x2", read("x21")),
            fmov_double("v0", FOURTEEN),
            call_stub(),
            register_return(),
        ]
    };
    let baseline = ssa_build::build(
        &program(effects()),
        &BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        },
    )
    .expect("SSA");
    let expected = call_site_arg_roots(&baseline.function);
    assert_eq!(expected, ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7"]);

    let old = run_pipeline(program(effects()), before, &callees);
    assert!(old.fallback.is_none());
    let old_function = old.ssa.hir().expect("native HIR");
    // The old profile's candidate list is the one a build with no float
    // sites makes: adding the AAPCS64 table changes nothing where the
    // profile does not name the sites.
    assert_eq!(call_site_arg_roots(old_function), expected);
    let old_emitted = old.emitted.as_ref().expect("emitted");
    let [old_call] = old_emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(recovered_places(old_function, old_call), ["x0", "x2"]);
    assert!(old_call.args.iter().all(|arg| arg.float.is_none()));
    // The old profile still reports the floating-point value it does not
    // place as the text leaves it out.
    assert!(
        old_function
            .issues
            .iter()
            .any(|issue| issue.kind == IssueKind::FloatCallArgumentNotRendered),
        "{:?}",
        old_function.issues
    );
    let old_printed = old.decompilation.text();
    let old_line = stub_line(&old_printed);
    assert!(
        old_line.contains("x20 /* inferred receiver */"),
        "{old_printed}"
    );
    assert!(
        !old_line.contains("/*v0*/")
            && !old_line.contains("/*double*/")
            && !old_line.contains("0x402c000000000000"),
        "{old_printed}"
    );

    // The same IR under the source layer lists and prints the argument.
    let new = run_pipeline(program(effects()), source, &callees);
    let new_function = new.ssa.hir().expect("native HIR");
    let mut expected_new = expected;
    expected_new.push("v0".to_owned());
    assert_eq!(call_site_arg_roots(new_function), expected_new);
    let new_emitted = new.emitted.as_ref().expect("emitted");
    let [new_call] = new_emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(recovered_places(new_function, new_call), ["x0", "x2", "v0"]);
    let new_printed = new.decompilation.text();
    let new_line = stub_line(&new_printed);
    assert!(
        new_line.contains("(x20, x21, /*v0*/ 0x402c000000000000"),
        "{new_printed}"
    );
    assert!(!new_call.hide_arguments && !new_call.show_objc_receiver);
    assert_ne!(old_printed, new_printed);
}

#[test]
fn without_a_written_argument_float_register_the_selector_stub_lists_none() {
    let callees = NamedStub("objc_msgSend_setRowSpacing");
    let (_, source) = profiles();
    for (label, float_write) in [
        ("no float write", None),
        ("write to v8", Some(fmov_double("v8", FOURTEEN))),
    ] {
        let mut effects = vec![write("x0", read("x20"))];
        effects.extend(float_write);
        effects.push(call_stub());
        effects.push(register_return());
        let output = run_pipeline(program(effects), source, &callees);
        assert!(output.fallback.is_none(), "{label}");
        let function = output.ssa.hir().expect("native HIR");
        assert_eq!(
            call_site_arg_roots(function),
            ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7"],
            "{label}"
        );
        let emitted = output.emitted.as_ref().expect("emitted");
        let [call] = emitted.calls.calls.as_slice() else {
            panic!("one call expected");
        };
        assert_eq!(recovered_places(function, call), ["x0"], "{label}");
        assert!(call.args.iter().all(|arg| arg.float.is_none()), "{label}");
        assert!(
            function
                .issues
                .iter()
                .all(|issue| issue.kind != IssueKind::FloatCallArgumentNotRendered),
            "{label}: {:?}",
            function.issues
        );
        let printed = output.decompilation.text();
        let line = stub_line(&printed);
        assert!(
            !line.contains("/*v0*/")
                && !line.contains("/*double*/")
                && !line.contains("0x402c000000000000"),
            "{label}: {printed}"
        );
    }
}

#[test]
fn an_aarch64_float_argument_candidate_is_the_low_lane_not_the_whole_insert() {
    let callees = NamedStub("objc_msgSend_setRowSpacing");
    let (_, source) = profiles();
    // A call clobbers V0 to V7 and leaves V8's high half unknown while its
    // low half survives (`Insert { lo: 0, into: unknown_v8, .. }`). A full
    // copy `v0 = v8` and a scalar write into V0's low 64 bits build a
    // second Insert over it; simplification collapses the pair into one
    // Insert whose upper half is the V8 unknown. The selector stub's float
    // argument is the low scalar lane, never that 128-bit Insert.
    let effects = |low: Value| {
        vec![
            call_other(),
            Effect::Write {
                destination: location("v0", 0, 128),
                value: Value::Read {
                    location: Box::new(location("v8", 0, 128)),
                },
                zero_extend_upper: false,
            },
            Effect::Write {
                destination: location("v0", 0, 64),
                value: low,
                zero_extend_upper: false,
            },
            write("x0", read("x20")),
            call_stub(),
            register_return(),
        ]
    };
    for (label, low, lane, expected) in [
        (
            "constant low lane",
            constant(FOURTEEN),
            calls::FloatLane::Register,
            "/*v0*/ 0x402c000000000000",
        ),
        (
            "register low lane",
            Value::Read {
                location: Box::new(location("x21", 0, 64)),
            },
            calls::FloatLane::Double,
            "/*double*/ x21",
        ),
    ] {
        let output = run_pipeline(program(effects(low)), source, &callees);
        assert!(output.fallback.is_none(), "{label}");
        let function = output.ssa.hir().expect("native HIR");
        let site = function
            .values
            .iter()
            .find_map(|value| match &value.op {
                Op::Call(site)
                    if matches!(site.target, Target::Direct { address } if address == STUB) =>
                {
                    Some(site)
                }
                _ => None,
            })
            .expect("stub call site");
        let candidate = site
            .args
            .iter()
            .find(|arg| {
                matches!(arg.loc, hir::ArgLoc::Register(var)
                    if function.var_name(var) == "v0")
            })
            .expect("v0 candidate");
        let value = function.value(candidate.value);
        assert_eq!(value.bits, 128, "{label}: {:?}", value.op);
        let scalar = match &value.op {
            Op::Const(constant) => constant.get() == u128::from(FOURTEEN),
            Op::Ext { signed: false, v } => {
                matches!(&function.value(*v).op, Op::LiveIn(var) if function.var_name(*var) == "x21")
            }
            _ => false,
        };
        assert!(scalar, "{label}: {:?}", value.op);
        let emitted = output.emitted.as_ref().expect("emitted");
        let stub = emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_setRowSpacing"))
            })
            .expect("stub recovered");
        assert_eq!(recovered_places(function, stub), ["x0", "v0"], "{label}");
        let float = stub.args.last().expect("float argument");
        assert_eq!(float.float, Some(lane), "{label}");
        let printed = output.decompilation.text();
        let line = stub_line(&printed);
        assert!(line.contains(expected), "{label}: {printed}");
        assert!(
            !printed.contains("__insert64_into128_at0") && !printed.contains("unknown_"),
            "{label}: {printed}"
        );
    }
}

fn line_with(printed: &str, needle: &str) -> String {
    printed
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line holds `{needle}` in {printed}"))
        .to_owned()
}

#[test]
fn selector_stub_call_result_registers_are_not_float_arguments() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // A selector stub returning an NSPoint (XMM0/XMM1 or V0/V1) followed
    // by a selector stub whose declared selector takes no floating-point
    // parameter (`bounds` on AArch64): those aggregate halves must not
    // become individual scalar float arguments of the second stub. (A
    // selector that declares a two-double parameter, such as
    // `convertPoint:fromView:`, does take the aggregate; see the direct
    // send tests.)
    for (architecture, effects, target, expected) in [
        (
            "x86_64",
            vec![
                call_to_conv(RESULT_CALL, CallConvention::SysvAmd64),
                write("rdi", read("r12")),
                write("rdx", read("r13")),
                call_to_conv(STUB, CallConvention::SysvAmd64),
                plain_return(),
            ],
            "objc_msgSend_convertPoint_fromView_",
            ["rdi", "rdx"],
        ),
        (
            "aarch64",
            vec![
                call_to_conv(RESULT_CALL, CallConvention::Aapcs64),
                write("x0", read("x20")),
                write("x2", read("x21")),
                call_to_conv(BOUNDS, CallConvention::Aapcs64),
                register_return(),
            ],
            "objc_msgSend_bounds",
            ["x0", "x2"],
        ),
    ] {
        let (before, source) = profiles_for(architecture);
        let run =
            |profile| run_pipeline_on(program(effects.clone()), architecture, profile, &callees);
        for profile in [before, source] {
            let output = run(profile);
            assert!(output.fallback.is_none(), "{architecture}");
            let function = output.ssa.hir().expect("native HIR");
            let emitted = output.emitted.as_ref().expect("emitted");
            let stub = emitted
                .calls
                .calls
                .iter()
                .find(|call| {
                    call.name
                        .as_deref()
                        .is_some_and(|name| name.contains(target))
                })
                .expect("stub recovered");
            assert_eq!(recovered_places(function, stub), expected, "{architecture}");
            assert!(stub.args.iter().all(|arg| arg.float.is_none()));
            let printed = output.decompilation.text();
            let line = line_with(&printed, &format!("{target}("));
            assert!(
                !line.contains("/*xmm0*/")
                    && !line.contains("/*xmm1*/")
                    && !line.contains("/*v0*/")
                    && !line.contains("/*v1*/")
                    && !line.contains("/*double*/"),
                "{architecture}: {printed}"
            );
        }
    }
}

#[test]
fn aarch64_struct_return_results_do_not_become_scalar_float_stub_arguments() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // An NSPoint result in V0/V1 is copied to V8/V9 and then to V4/V5, as
    // a struct-return property result is; a following bounds selector stub
    // does not take those copies as float arguments, and the converter stub
    // does not take the first send's result registers as scalar floats.
    let effects = || {
        vec![
            call_to_conv(RESULT_CALL, CallConvention::Aapcs64),
            write("x0", read("x20")),
            write("x2", constant(0)),
            call_to_conv(STUB, CallConvention::Aapcs64),
            copy_register("v8", "v0"),
            copy_register("v9", "v1"),
            copy_register("v4", "v8"),
            copy_register("v5", "v9"),
            write("x0", read("x20")),
            call_to_conv(BOUNDS, CallConvention::Aapcs64),
            call_to_conv(OTHER, CallConvention::Aapcs64),
            register_return(),
        ]
    };
    let (before, source) = profiles_for("aarch64");
    let run = |profile| run_pipeline_on(program(effects()), "aarch64", profile, &callees);
    for profile in [before, source] {
        let output = run(profile);
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let emitted = output.emitted.as_ref().expect("emitted");
        let convert = emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
            })
            .expect("convert stub recovered");
        if profile.renders_objc_source() {
            // The source layer lists the NSPoint result of the first send
            // as the convertPoint stub's declared point parameter (two
            // floats); the stub's other arguments are unchanged.
            assert_eq!(
                recovered_places(function, convert),
                ["x0", "x2", "v0", "v1"]
            );
            assert_eq!(
                convert
                    .args
                    .iter()
                    .filter(|arg| arg.float.is_some())
                    .count(),
                2
            );
        } else {
            assert_eq!(recovered_places(function, convert), ["x0", "x2"]);
            assert!(convert.args.iter().all(|arg| arg.float.is_none()));
        }
        let bounds = emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_bounds"))
            })
            .expect("bounds stub recovered");
        assert_eq!(recovered_places(function, bounds), ["x0"]);
        assert!(bounds.args.iter().all(|arg| arg.float.is_none()));
        let printed = output.decompilation.text();
        let bounds_line = line_with(&printed, "objc_msgSend_bounds(");
        for placeholder in ["/*v0*/", "/*v1*/", "/*double*/", "result_v0", "result_v1"] {
            assert!(
                !bounds_line.contains(placeholder),
                "{placeholder}: {bounds_line}"
            );
        }
        assert!(
            !bounds_line.contains("bounds(/*") && !bounds_line.contains("bounds(v"),
            "{bounds_line}"
        );
    }
}

#[test]
fn selector_stub_float_arguments_include_memory_loads() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // x86_64: movsd xmm0, [rbp-0x30]; movsd xmm1, [rbp-0x28].
    {
        let (_, source) = profiles_for("x86_64");
        let output = run_pipeline_on(
            program(vec![
                write("rdi", read("r12")),
                write("rdx", read("r13")),
                load_double_into("xmm0", "rbp", -0x30),
                load_double_into("xmm1", "rbp", -0x28),
                call_to_conv(STUB, CallConvention::SysvAmd64),
                plain_return(),
            ]),
            "x86_64",
            source,
            &callees,
        );
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let emitted = output.emitted.as_ref().expect("emitted");
        let stub = emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
            })
            .expect("stub recovered");
        assert_eq!(
            recovered_places(function, stub),
            ["rdi", "rdx", "xmm0", "xmm1"]
        );
        let printed = output.decompilation.text();
        let line = line_with(&printed, "objc_msgSend_convertPoint_fromView_(");
        assert!(line.contains("/*double*/"), "{printed}");
        assert!(line.matches("/*double*/").count() >= 2, "{printed}");
    }
    // AArch64: ldr d0, [sp, #0x10]; ldr d1, [sp, #0x18].
    {
        let (before, source) = profiles();
        let ir = || {
            program(vec![
                write("x0", read("x20")),
                write("x2", read("x21")),
                load_double_into("v0", "sp", 0x10),
                load_double_into("v1", "sp", 0x18),
                call_stub(),
                register_return(),
            ])
        };
        let output = run_pipeline(ir(), source, &callees);
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let emitted = output.emitted.as_ref().expect("emitted");
        let stub = emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
            })
            .expect("stub recovered");
        assert_eq!(recovered_places(function, stub), ["x0", "x2", "v0", "v1"]);
        let printed = output.decompilation.text();
        let line = line_with(&printed, "objc_msgSend_convertPoint_fromView_(");
        assert!(line.contains("/*double*/"), "{printed}");
        assert!(line.matches("/*double*/").count() >= 2, "{printed}");

        // The earlier profile lists the same registers as no argument:
        // its AArch64 sites are cleared.
        let old = run_pipeline(ir(), before, &callees);
        let old_function = old.ssa.hir().expect("native HIR");
        let old_emitted = old.emitted.as_ref().expect("emitted");
        let old_stub = old_emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
            })
            .expect("stub recovered");
        assert_eq!(recovered_places(old_function, old_stub), ["x0", "x2"]);
        assert!(old_stub.args.iter().all(|arg| arg.float.is_none()));
    }
}

#[test]
fn a_selector_stub_without_float_definitions_lists_no_float_argument() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    let (_, source) = profiles();
    let output = run_pipeline(
        program(vec![
            write("x0", read("x20")),
            write("x2", read("x21")),
            call_stub(),
            register_return(),
        ]),
        source,
        &callees,
    );
    let function = output.ssa.hir().expect("native HIR");
    let emitted = output.emitted.as_ref().expect("emitted");
    let stub = emitted
        .calls
        .calls
        .iter()
        .find(|call| {
            call.name
                .as_deref()
                .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
        })
        .expect("stub recovered");
    assert_eq!(recovered_places(function, stub), ["x0", "x2"]);
    assert!(stub.args.iter().all(|arg| arg.float.is_none()));
    let printed = output.decompilation.text();
    let line = line_with(&printed, "objc_msgSend_convertPoint_fromView_(");
    assert!(
        !line.contains("/*v0*/") && !line.contains("/*double*/") && !line.contains("/*float*/"),
        "{printed}"
    );
}

#[test]
fn x64_objc_msg_send_selectors_give_the_next_call_its_result_registers() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    let effects = || {
        vec![
            // mov rsi, [SEL_LOCATION]; call objc_msgSend (locationInWindow)
            load_selector_slot("rsi", SEL_LOCATION),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            // mov rsi, [SEL_CONVERT]; mov rdi, r12; mov rdx, r13;
            // call objc_msgSend (convertPoint:fromView:)
            load_selector_slot("rsi", SEL_CONVERT),
            write("rdi", read("r12")),
            write("rdx", read("r13")),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            // mov rsi, r14; call objc_msgSend: no selector slot on record.
            write("rsi", read("r14")),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let map = crate::decompile::float_calls::source_call_results(
        &program(effects()),
        crate::decompile::xmm_results::FloatConvention::SysVAmd64,
        &callees,
    );
    assert_eq!(map.get(&0x1004), Some(&0b11));
    assert_eq!(map.get(&0x1014), Some(&0b11));
    assert_eq!(map.get(&0x101c), None);

    let (before, source) = profiles_for("x86_64");
    let run = |profile| run_pipeline_on(program(effects()), "x86_64", profile, &callees);
    let output = run(source);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let first = call_site_arg_roots_at(function, 0x1004);
    assert!(
        !first.iter().any(|root| root == "xmm0" || root == "xmm1"),
        "{first:?}"
    );
    let second = call_site_arg_roots_at(function, 0x1014);
    assert!(
        second.iter().any(|root| root == "xmm0") && second.iter().any(|root| root == "xmm1"),
        "{second:?}"
    );

    // The earlier profile does not follow the selector reference into the
    // message-send selector register: no call result is listed.
    let old = run(before);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_second = call_site_arg_roots_at(old_function, 0x1014);
    assert!(
        !old_second
            .iter()
            .any(|root| root == "xmm0" || root == "xmm1"),
        "{old_second:?}"
    );
}

#[test]
fn x64_selector_stub_float_arguments_include_call_results_and_memory_loads() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // A call returning NSPoint in XMM0/XMM1 stored to two stack slots
    // (movsd [rbp-0x30], xmm0; movsd [rbp-0x28], xmm1), reloaded
    // (movsd xmm0, [rbp-0x30]; movsd xmm1, [rbp-0x28]), then the selector
    // stub call takes xmm0 and xmm1 as arguments.
    let effects = || {
        vec![
            load_selector_slot("rsi", SEL_LOCATION),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            store_double_from("xmm0", "rbp", -0x30),
            store_double_from("xmm1", "rbp", -0x28),
            write("rdi", read("r12")),
            write("rdx", read("r13")),
            load_double_into("xmm0", "rbp", -0x30),
            load_double_into("xmm1", "rbp", -0x28),
            call_to_conv(STUB, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    let run = |profile| run_pipeline_on(program(effects()), "x86_64", profile, &callees);

    let output = run(source);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let stub_roots = call_site_arg_roots_at(function, 0x1020);
    assert!(
        stub_roots.iter().any(|root| root == "xmm0")
            && stub_roots.iter().any(|root| root == "xmm1"),
        "{stub_roots:?}"
    );
    let emitted = output.emitted.as_ref().expect("emitted");
    let stub = emitted
        .calls
        .calls
        .iter()
        .find(|call| {
            call.name
                .as_deref()
                .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
        })
        .expect("stub recovered");
    assert_eq!(
        recovered_places(function, stub),
        ["rdi", "rdx", "xmm0", "xmm1"]
    );
    let printed = output.decompilation.text();
    let line = line_with(&printed, "objc_msgSend_convertPoint_fromView_(");
    assert!(line.matches("/*double*/").count() >= 2, "{printed}");

    // The earlier profile keeps its written-site behaviour for the movsd
    // loads (both registers were written for the call).
    let old = run(before);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_emitted = old.emitted.as_ref().expect("emitted");
    let old_stub = old_emitted
        .calls
        .calls
        .iter()
        .find(|call| {
            call.name
                .as_deref()
                .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
        })
        .expect("stub recovered");
    assert_eq!(
        recovered_places(old_function, old_stub),
        ["rdi", "rdx", "xmm0", "xmm1"]
    );
    let old_printed = old.decompilation.text();
    let old_line = line_with(&old_printed, "objc_msgSend_convertPoint_fromView_(");
    assert!(old_line.matches("/*double*/").count() >= 2, "{old_printed}");
}

#[test]
fn an_x64_selector_stub_without_float_definitions_lists_no_float_argument() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    let (before, source) = profiles_for("x86_64");
    let ir = || {
        program(vec![
            write("rdi", read("r12")),
            write("rdx", read("r13")),
            call_to_conv(STUB, CallConvention::SysvAmd64),
            plain_return(),
        ])
    };
    for profile in [before, source] {
        let output = run_pipeline_on(ir(), "x86_64", profile, &callees);
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let roots = call_site_arg_roots_at(function, 0x1008);
        assert!(
            !roots.iter().any(|root| root == "xmm0" || root == "xmm1"),
            "{roots:?}"
        );
        let emitted = output.emitted.as_ref().expect("emitted");
        let stub = emitted
            .calls
            .calls
            .iter()
            .find(|call| {
                call.name
                    .as_deref()
                    .is_some_and(|name| name.contains("objc_msgSend_convertPoint_fromView_"))
            })
            .expect("stub recovered");
        assert_eq!(recovered_places(function, stub), ["rdi", "rdx"]);
        assert!(stub.args.iter().all(|arg| arg.float.is_none()));
        let printed = output.decompilation.text();
        let line = line_with(&printed, "objc_msgSend_convertPoint_fromView_(");
        assert!(
            !line.contains("/*xmm0*/")
                && !line.contains("/*xmm1*/")
                && !line.contains("/*double*/"),
            "{printed}"
        );
    }
}

#[test]
fn x64_direct_call_site_lists_result_registers_of_the_previous_send() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // mov rsi, [SEL_LOCATION]; call objc_msgSend; call other; ret.
    // The second call takes XMM0/XMM1 straight from the first call's
    // NSPoint result, as a C callee takes a point struct in those registers.
    let effects = || {
        vec![
            load_selector_slot("rsi", SEL_LOCATION),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            call_to_conv(OTHER, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    let run = |profile| run_pipeline_on(program(effects()), "x86_64", profile, &callees);

    let output = run(source);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let roots = call_site_arg_roots_at(function, 0x1008);
    assert!(
        roots.iter().any(|root| root == "xmm0") && roots.iter().any(|root| root == "xmm1"),
        "{roots:?}"
    );

    // Without the source layer the previous call's result registers are
    // not observed: the second call lists none.
    let old = run(before);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_roots = call_site_arg_roots_at(old_function, 0x1008);
    assert!(
        !old_roots
            .iter()
            .any(|root| root == "xmm0" || root == "xmm1"),
        "{old_roots:?}"
    );
}

#[test]
fn x64_direct_send_lists_literal_pool_and_memory_load_float_arguments() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // mov rsi, [SEL_CONVERT]; mov rdi, r12;
    // movsd xmm0, [literal]; movsd xmm1, [rbp-0x30];
    // call objc_msgSend (convertPoint:fromView:); ret.
    // A RIP-relative literal-pool double and a stack reload both write
    // their XMM register in the 128-bit form the builder lists.
    let literal = 0x2000;
    let effects = || {
        vec![
            load_selector_slot("rsi", SEL_CONVERT),
            write("rdi", read("r12")),
            load_double_absolute("xmm0", literal),
            load_double_into("xmm1", "rbp", -0x30),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    let run = |profile| run_pipeline_on(program(effects()), "x86_64", profile, &callees);
    for profile in [before, source] {
        let output = run(profile);
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let roots = call_site_arg_roots_at(function, 0x1010);
        for root in ["rdi", "rsi", "xmm0", "xmm1"] {
            assert!(roots.iter().any(|known| known == root), "{root}: {roots:?}");
        }
        let floats: Vec<_> = roots
            .iter()
            .filter(|root| root.starts_with("xmm"))
            .collect();
        assert_eq!(floats, ["xmm0", "xmm1"]);
    }
}

#[test]
fn x64_direct_send_without_float_writes_lists_no_float_argument() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // The same direct send with no XMM definition before it: the entry
    // values alone are not listed as candidate float arguments.
    let effects = || {
        vec![
            load_selector_slot("rsi", SEL_CONVERT),
            write("rdi", read("r12")),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    for profile in [before, source] {
        let output = run_pipeline_on(program(effects()), "x86_64", profile, &callees);
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let roots = call_site_arg_roots_at(function, 0x1008);
        assert!(
            !roots.iter().any(|root| root.starts_with("xmm")),
            "{roots:?}"
        );
    }
}

#[test]
fn x64_direct_send_puts_a_struct_float_parameter_before_an_integer_parameter() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // mov rsi, [SEL_CONVERT]; mov rdi, r12; mov rdx, r13;
    // movsd xmm0, [rbp-0x30]; movsd xmm1, [rbp-0x28];
    // call objc_msgSend (convertPoint:fromView:); ret.
    // The declared parameters are an NSPoint (two XMM registers) and an
    // NSView * (one integer register): the point's low half is the first
    // parameter slot (its high half trails the parameter slots) and the
    // view's integer register follows.
    let effects = || {
        vec![
            load_selector_slot("rsi", SEL_CONVERT),
            write("rdi", read("r12")),
            write("rdx", read("r13")),
            load_double_into("xmm0", "rbp", -0x30),
            load_double_into("xmm1", "rbp", -0x28),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    let run = |profile| run_pipeline_on(program(effects()), "x86_64", profile, &callees);
    let output = run(source);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let emitted = output.emitted.as_ref().expect("emitted");
    let [send] = emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(
        recovered_places(function, send),
        ["rdi", "rsi", "xmm0", "rdx", "xmm1"]
    );
    assert!(send.args[2].float.is_some());
    assert_eq!(send.args[3].float, None);
    assert!(send.args[4].float.is_some());
    let printed = output.decompilation.text();
    let line = printed
        .lines()
        .find(|line| line.contains("objc_msgSend("))
        .unwrap_or_else(|| panic!("no objc_msgSend line in {printed}"));
    assert!(
        line.contains("/*xmm1*/") || line.contains("/*double*/"),
        "{printed}"
    );

    // The earlier profile keeps the register-bank order: the integer
    // arguments follow the selector and the float bank follows them.
    let old = run(before);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_emitted = old.emitted.as_ref().expect("emitted");
    let [old_send] = old_emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(
        recovered_places(old_function, old_send),
        ["rdi", "rsi", "rdx", "xmm0", "xmm1"]
    );
}

#[test]
fn x64_direct_send_keeps_scalar_float_parameters_in_selector_order() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // systemFontOfSize:weight: declares two CGFloat parameters, both in
    // XMM registers: rdi receiver, rsi selector, xmm0 size, xmm1 weight.
    let effects = || {
        vec![
            load_selector_slot("rsi", SEL_FONT),
            write("rdi", read("r12")),
            load_double_into("xmm0", "rbp", -0x30),
            load_double_into("xmm1", "rbp", -0x28),
            call_to_conv(SEND, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    for profile in [before, source] {
        let output = run_pipeline_on(program(effects()), "x86_64", profile, &callees);
        assert!(output.fallback.is_none());
        let function = output.ssa.hir().expect("native HIR");
        let emitted = output.emitted.as_ref().expect("emitted");
        let [send] = emitted.calls.calls.as_slice() else {
            panic!("one call expected");
        };
        assert_eq!(
            recovered_places(function, send),
            ["rdi", "rsi", "xmm0", "xmm1"]
        );
    }
}

#[test]
fn x64_direct_sysv_call_lists_written_float_arguments_and_outgoing_stack_slots() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // A direct C call (a CoreGraphics predicate) with two double
    // parameters from movsd loads and a 32-byte aggregate passed as two
    // 128-bit stores to [rsp+0] and [rsp+16]. The callee has no prototype
    // and no read mask.
    let effects = || {
        vec![
            load_double_into("xmm0", "rbp", -0x30),
            load_double_into("xmm1", "rbp", -0x28),
            store_vector_from("xmm0", "rsp", 0),
            store_vector_from("xmm1", "rsp", 16),
            // The call's own double parameters are reloaded after the
            // aggregate stores, as the compiler emits them.
            load_double_into("xmm0", "rbp", -0x30),
            load_double_into("xmm1", "rbp", -0x28),
            call_to_conv(CONTAINS, CallConvention::SysvAmd64),
            plain_return(),
        ]
    };
    let (before, source) = profiles_for("x86_64");
    let run = |profile| run_pipeline_on(program(effects()), "x86_64", profile, &callees);
    let output = run(source);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let emitted = output.emitted.as_ref().expect("emitted");
    let [call] = emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(
        recovered_places(function, call),
        ["xmm0", "xmm1", "stack+0x0", "stack+0x10"]
    );
    assert!(call.args[0].float.is_some());
    assert!(call.args[1].float.is_some());
    assert_eq!(call.args[2].float, None);
    assert_eq!(call.args[3].float, None);
    let printed = output.decompilation.text();
    let line = line_with(&printed, "CGRectContainsPoint(");
    assert_eq!(line.matches("/*double*/").count(), 2, "{printed}");

    // The earlier profile leaves the call as it was: no float bank and no
    // outgoing stack slots are claimed without the source layer.
    let old = run(before);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_emitted = old.emitted.as_ref().expect("emitted");
    let [old_call] = old_emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert!(recovered_places(old_function, old_call).is_empty());
}

#[test]
fn an_aarch64_selector_stub_lists_its_float_bank_under_the_source_layer() {
    let callees = NamedStub("objc_msgSend_convertPoint_fromView_");
    // x0 receiver, x2 NSView* argument, and the NSPoint parameter as two
    // whole-register copies (`mov v4.16b, v8.16b`; `mov v5.16b, v9.16b`)
    // before the convertPoint:fromView: selector stub. Under the source
    // layer the stub's selector is known from its name (`NSView -
    // convertPoint:fromView:` declares NSPoint; NSView *), so the stub
    // shows its receiver, the integer argument and the two float registers.
    // The earlier profile hides the selector stub's arguments.
    let effects = || {
        vec![
            write("x0", read("x20")),
            write("x2", read("x21")),
            copy_register("v4", "v8"),
            copy_register("v5", "v9"),
            call_to_conv(STUB, CallConvention::Aapcs64),
            register_return(),
        ]
    };
    let (before, source) = profiles_for("aarch64");
    let run = |profile| run_pipeline_on(program(effects()), "aarch64", profile, &callees);

    let output = run(source);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let emitted = output.emitted.as_ref().expect("emitted");
    let [stub] = emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(recovered_places(function, stub), ["x0", "x2", "v4", "v5"]);
    assert!(stub.args[2].float.is_some());
    assert!(stub.args[3].float.is_some());
    assert!(!stub.hide_arguments);
    let printed = output.decompilation.text();
    let line = line_with(&printed, "objc_msgSend_convertPoint_fromView_(");
    assert!(line.contains("x20"), "{printed}");
    assert!(line.contains("x21"), "{printed}");
    assert!(
        line.contains("/*v4*/") || line.contains("/*v5*/"),
        "{printed}"
    );

    // The earlier profile hides the stub's argument list as before.
    let old = run(before);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_emitted = old.emitted.as_ref().expect("emitted");
    let [old_stub] = old_emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert!(old_stub.hide_arguments);
    assert!(old_stub.args.iter().all(|arg| arg.float.is_none()));
    let old_printed = old.decompilation.text();
    let old_line = line_with(&old_printed, "objc_msgSend_convertPoint_fromView_(");
    assert!(
        !old_line.contains("/*v4*/") && !old_line.contains("/*v5*/"),
        "{old_printed}"
    );
    let _ = old_function;
}

/// A callee source naming `CGRectContainsPoint` at `CONTAINS` and giving
/// the synthetic function at entry 0 a readable Swift identifier
/// (`FixturePanel_contains`), so the source-layer output runs the Swift
/// source renderer for this function.
struct SwiftEntryStub;

impl CalleeSource for SwiftEntryStub {
    fn name(&self, address: u64) -> Option<String> {
        (address == CONTAINS).then(|| "CGRectContainsPoint".to_owned())
    }

    fn defined_name(&self, address: u64) -> Option<String> {
        (address == 0).then(|| "FixturePanel_contains".to_owned())
    }
}

#[test]
fn an_aarch64_direct_contains_point_lists_the_rect_and_point_float_arguments_in_order() {
    let callees = SwiftEntryStub;
    // `CGRectContainsPoint(CGRect, CGPoint)` takes a 32-byte rect as four
    // doubles in V0..V3 (`mov vN.16b, vM.16b` whole-register copies here)
    // and a 16-byte point as two doubles in V4..V5 (`ldr dN, [sp+..]`).
    // Under the source layer the recovered call lists all six float
    // registers in V order; the Swift source renderer prints the call
    // without the missing-argument marker. The earlier profile lists none.
    let effects = || {
        vec![
            copy_register("v0", "v8"),
            copy_register("v1", "v9"),
            copy_register("v2", "v10"),
            copy_register("v3", "v11"),
            load_double_into("v4", "sp", 0x30),
            load_double_into("v5", "sp", 0x38),
            call_to_conv(CONTAINS, CallConvention::Aapcs64),
            register_return(),
        ]
    };
    let (before, source) = profiles_for("aarch64");
    let output = run_pipeline_on(program(effects()), "aarch64", source, &callees);
    assert!(output.fallback.is_none());
    let function = output.ssa.hir().expect("native HIR");
    let emitted = output.emitted.as_ref().expect("emitted");
    let [call] = emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert_eq!(
        recovered_places(function, call),
        ["v0", "v1", "v2", "v3", "v4", "v5"]
    );
    let lanes: Vec<_> = call.args.iter().map(|arg| arg.float).collect();
    assert_eq!(
        lanes,
        vec![
            Some(calls::FloatLane::Register),
            Some(calls::FloatLane::Register),
            Some(calls::FloatLane::Register),
            Some(calls::FloatLane::Register),
            Some(calls::FloatLane::Double),
            Some(calls::FloatLane::Double),
        ]
    );
    let printed = output.decompilation.text();
    assert!(printed.contains("func FixturePanel.contains("), "{printed}");
    assert!(!printed.contains("arguments not recovered"), "{printed}");
    let line = line_with(&printed, "CGRectContainsPoint(");
    assert!(!line.contains("arguments not recovered"), "{printed}");
    assert!(
        !line.contains("unknown arguments") && !line.contains("/*?*/"),
        "{printed}"
    );
    // The four whole-register rect halves carry register-name lane labels
    // and the two loaded point halves carry the double lane label, in the
    // order the call takes them.
    let mut at = 0usize;
    for label in ["/*v0*/", "/*v1*/", "/*v2*/", "/*v3*/", "/*double*/"] {
        let found = line[at..]
            .find(label)
            .unwrap_or_else(|| panic!("{label} in order: {printed}"))
            + at;
        at = found + label.len();
    }
    assert!(
        line[at..].contains("/*double*/"),
        "second double lane label after the first: {printed}"
    );
    assert_eq!(line.matches("/*double*/").count(), 2, "{printed}");

    // The earlier profile leaves the direct call's float bank out.
    let old = run_pipeline_on(program(effects()), "aarch64", before, &callees);
    let old_function = old.ssa.hir().expect("native HIR");
    let old_emitted = old.emitted.as_ref().expect("emitted");
    let [old_call] = old_emitted.calls.calls.as_slice() else {
        panic!("one call expected");
    };
    assert!(recovered_places(old_function, old_call).is_empty());
    assert!(old_call.args.iter().all(|arg| arg.float.is_none()));
}
