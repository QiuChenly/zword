//! Floating-point argument sites of an AAPCS64 selector stub under the
//! Objective-C source layer (semantic row 83).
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
    constant, instruction, location, read, straight_line, write,
};
use crate::ir::{AARCH64_PE_GAPS_IR_SCHEMA_VERSION, ControlTarget, Value};

/// The selector stub's address, a second callee that clobbers the argument
/// registers, and the Double 14.0 bit pattern an `fmov d0, #14.0` writes.
const STUB: u64 = 0x9000;
const OTHER: u64 = 0x9100;
const FOURTEEN: u64 = 0x402c_0000_0000_0000;

/// A callee source naming the selector stub at `STUB` and a plain callee
/// at `OTHER`.
struct NamedStub(&'static str);

impl CalleeSource for NamedStub {
    fn name(&self, address: u64) -> Option<String> {
        match address {
            STUB => Some(self.0.to_owned()),
            OTHER => Some("other".to_owned()),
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

fn call_to(address: u64) -> Effect {
    Effect::AbiCall {
        target: ControlTarget::Direct { address },
        convention: CallConvention::Aapcs64,
        link_address: None,
        go_evidence: None,
    }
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

/// A plain Mach-O AArch64 function (`nop; ret`) whose profile selection
/// is semantic row 83 with `PassSet::OBJC_SOURCE` in `current()`.
fn selection_graph() -> FunctionGraph {
    let nop: &[u8] = &[0x1f, 0x20, 0x03, 0xd5];
    let ret: &[u8] = &[0xc0, 0x03, 0x5f, 0xd6];
    let bytes: &[&[u8]] = &[nop, ret];
    crate::decompile::system_float_values_tests::graph("macho", "aarch64", 0x1000, &[(bytes, &[])])
}

/// The graph-selected profiles with and without the Objective-C source
/// layer (`profile::before_objc_source()`): they differ only by that bit.
fn profiles() -> (&'static SemanticProfile, &'static SemanticProfile) {
    let graph = selection_graph();
    let before = profile::for_graph(profile::before_objc_source(), &graph);
    let source = profile::for_graph(profile::current(), &graph);
    assert_eq!(
        profile::base_profile_id(before.id),
        profile::SYSTEM_FLOAT_VALUES_PROFILE
    );
    assert_eq!(
        profile::base_profile_id(source.id),
        profile::SYSTEM_FLOAT_VALUES_PROFILE
    );
    assert!(!before.renders_objc_source());
    assert!(source.renders_objc_source());
    assert_eq!(source.id, before.id | profile::OBJC_SOURCE_PROFILE_OFFSET);
    (before, source)
}

fn run_pipeline(ir: FunctionIr, profile: &'static SemanticProfile, callees: &NamedStub) -> Output {
    native(
        ir,
        Some(side("macho", "aarch64")),
        profile,
        &BuildOptions {
            call_results: true,
            ..BuildOptions::default()
        },
        callees,
    )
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
            _ => None,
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
    assert!(call.hide_arguments && call.show_objc_receiver);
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
        line.contains("(x20 /* inferred receiver */, x21, /*v0*/ 0x402c000000000000"),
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
        new_line.contains("(x20 /* inferred receiver */, x21, /*v0*/ 0x402c000000000000"),
        "{new_printed}"
    );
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
