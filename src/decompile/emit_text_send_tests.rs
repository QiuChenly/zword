//! Objective-C send call lines under the Objective-C source layer
//! (`PassSet::OBJC_SOURCE`): the `/* arguments inferred */` and
//! `argument count unknown` notes of an `objc_msgSend*` call are dropped
//! exactly when the sent selector's built-in SDK declaration
//! (`objc_api`) accounts for the printed argument list, and every earlier
//! profile keeps its bytes.
//!
//! Each case builds the IR of a straight-line function, lifts and
//! simplifies it under the dispatcher row (`profile::current()`, its
//! twin `profile::before_objc_source()`), then prints it from
//! `emit_text` with a synthetic call table holding one recovered call
//! (`calls::table_for_test`): the table says what the call recovery would
//! for this call under the source layer's flags, and the emitter is the
//! real one.

use super::calls::{self, CalleeSource, Prototype};
use super::emit_text;
use super::hir;
use super::pipeline::GraphSideInfo;
use super::profile::{self, SemanticProfile};
use super::ssa_build::{BuildOptions, build};
use super::ssa_build::tests::{absolute, constant, instruction, load, straight_line, write};
use crate::ir::{CallConvention, ControlTarget, Effect, FunctionIr, LiftStatus};

const SEND: u64 = 0x9000;
/// A selector stub's address (an arm64 `__objc_stubs` entry).
const STUB: u64 = 0x9200;
const OPT_SELF: u64 = 0x9500;
const NSAPP: u64 = 0x7000;
const CLASS_NSAPP: u64 = 0x6900;
const SEL_RUN: u64 = 0x6020;
const SEL_SET_POLICY: u64 = 0x6028;
const SEL_ACTIVATE: u64 = 0x6038;
const SEL_SHARED: u64 = 0x6040;
const SEL_UNKNOWN: u64 = 0x6048;

/// The names and Objective-C tables of the synthetic image: `NSApp` is
/// the SDK global `NSApplication *`, `+[NSApplication sharedApplication]`
/// is a class method, the others instance methods of NSApplication.
struct Image;

impl CalleeSource for Image {
    fn name(&self, address: u64) -> Option<String> {
        match address {
            SEND => Some("objc_msgSend".to_owned()),
            OPT_SELF => Some("objc_opt_self".to_owned()),
            _ => None,
        }
    }

    fn prototype(&self, callee: &calls::Callee<'_>) -> Option<Prototype> {
        matches!(callee, calls::Callee::Address(OPT_SELF)).then_some(Prototype {
            parameters: 1,
            variadic: false,
            row: 1,
        })
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        match slot {
            SEL_RUN => Some("run".to_owned()),
            SEL_SET_POLICY => Some("setActivationPolicy:".to_owned()),
            SEL_ACTIVATE => Some("activateIgnoringOtherApps:".to_owned()),
            SEL_SHARED => Some("sharedApplication".to_owned()),
            SEL_UNKNOWN => Some("frobnicate:".to_owned()),
            _ => None,
        }
    }

    fn objc_class_ref(&self, slot: u64) -> Option<String> {
        (slot == CLASS_NSAPP).then(|| "NSApplication".to_owned())
    }

    fn import_pointer_class(&self, slot: u64) -> Option<String> {
        (slot == NSAPP).then(|| "NSApplication *".to_owned())
    }
}

fn call(target: u64, convention: CallConvention) -> Effect {
    Effect::AbiCall {
        target: ControlTarget::Direct { address: target },
        convention,
        link_address: None,
        go_evidence: None,
    }
}

/// One instruction per effect from 0x1000, calls partial, ending in a
/// return.
fn line(effects: Vec<Effect>) -> FunctionIr {
    let mut all = effects;
    all.push(Effect::Return {
        stack_pop_bytes: 0,
    });
    straight_line(
        all.into_iter()
            .enumerate()
            .map(|(index, effect)| {
                let status = match effect {
                    Effect::AbiCall { .. } => LiftStatus::Partial,
                    _ => LiftStatus::Exact,
                };
                instruction(0x1000 + index as u64 * 4, status, vec![effect])
            })
            .collect(),
    )
}

/// Print `ir` under `profile` with a call table holding the recovered
/// call at instruction index `call_index` of the line (0-based), against
/// the given image.
fn print_image(
    ir: FunctionIr,
    arch: &str,
    profile: &'static SemanticProfile,
    call_index: usize,
    image: &dyn CalleeSource,
) -> String {
    let options = BuildOptions {
        call_results: true,
        ..BuildOptions::default()
    };
    let built = build(&ir, &options).expect("SSA");
    let function: &hir::Function = &built.function;
    let call_value = function
        .blocks
        .iter()
        .flat_map(|block| block.body.iter().copied())
        .find(|&id| {
            matches!(function.value(id).op, hir::Op::Call(_))
                && function
                    .insns
                    .iter()
                    .position(|insn| insn.address == 0x1000 + call_index as u64 * 4)
                    .is_some_and(|insn| {
                        function
                            .origins
                            .members(function.value(id).origin)
                            .first()
                            == Some(&(insn as u32))
                    })
        })
        .expect("call value");
    let table = calls::table_for_test(function, call_value, image).expect("recovered call");
    let convention = Some(match arch {
        "aarch64" => CallConvention::Aapcs64,
        _ => CallConvention::SysvAmd64,
    });
    let summary = super::summary::summarize(function, &table, convention, false, false, true);
    let _ = GraphSideInfo {
        format: "macho".to_owned(),
        architecture: arch.to_owned(),
        ..GraphSideInfo::default()
    };
    let emitted = emit_text::emit_typed_with_callees(
        &ir,
        function,
        &table,
        &summary,
        profile,
        &[],
        super::limits::Budget::new(1 << 40),
        None,
        image,
    )
    .expect("printed");
    emitted.decompilation.text()
}

/// Print `ir` under `profile` with a call table holding the recovered
/// call at instruction index `call_index` of the line (0-based).
fn print(
    ir: FunctionIr,
    arch: &str,
    profile: &'static SemanticProfile,
    call_index: usize,
) -> String {
    print_image(ir, arch, profile, call_index, &Image)
}

/// The pseudocode line that holds the send call printed as
/// `needle` (e.g. `objc_msgSend(`).
fn send_line(printed: &str, needle: &str) -> String {
    printed
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line holds `{needle}` in:\n{printed}"))
        .to_owned()
}

fn current() -> &'static SemanticProfile {
    profile::current()
}

fn earlier() -> &'static SemanticProfile {
    profile::before_objc_source()
}

fn has_notes(line: &str) -> bool {
    line.contains("/* arguments inferred */")
        || line.contains("argument count unknown")
        || line.contains("/* unknown arguments */")
}

/// The line of NSApp (loaded from the imported global pointer slot) sent
/// selector `sel` with `extra` (register, value) argument registers set
/// after it. `SEND` is the x86-64 `objc_msgSend`; the call instruction is
/// at index 2 + extra.len().
fn nsapp_send(
    arch: &str,
    sel: u64,
    extra: &[(&str, u64)],
) -> FunctionIr {
    let (receiver, selector) = if arch == "aarch64" {
        ("x0", "x1")
    } else {
        ("rdi", "rsi")
    };
    let mut effects = vec![
        write(receiver, load(absolute(NSAPP))),
        write(selector, load(absolute(sel))),
    ];
    for &(register, value) in extra {
        effects.push(write(register, constant(value)));
    }
    effects.push(call(
        SEND,
        if arch == "aarch64" {
            CallConvention::Aapcs64
        } else {
            CallConvention::SysvAmd64
        },
    ));
    line(effects)
}

#[test]
fn a_known_zero_argument_signature_drops_both_send_notes() {
    // -[NSApplication run]: no arguments. The caller loads only the
    // receiver and the selector before the call.
    for arch in ["x86_64", "aarch64"] {
        let ir = nsapp_send(arch, SEL_RUN, &[]);
        let printed = print(ir, arch, current(), 2);
        let line = send_line(&printed, "objc_msgSend(");
        assert!(line.contains("\"run\""), "{arch}: {printed}");
        assert!(
            line.contains("/* objc: [NSApplication run] receiver class from imported global NSApp"),
            "{arch}: {printed}"
        );
        assert!(!has_notes(&line), "{arch}: {printed}");
        // The call itself is unchanged: the receiver and the selector
        // literal still carry their own tokens.
        assert!(line.contains(" /* inferred receiver */"), "{arch}: {printed}");
    }
}

#[test]
fn a_declared_one_argument_signature_matches_its_printed_argument() {
    // -[NSApplication setActivationPolicy:] takes one argument.
    for (arch, argument) in [("x86_64", "rdx"), ("aarch64", "x2")] {
        let ir = nsapp_send(arch, SEL_SET_POLICY, &[(argument, 1)]);
        let printed = print(ir, arch, current(), 3);
        let line = send_line(&printed, "objc_msgSend(");
        assert!(
            line.contains("\"setActivationPolicy:\""),
            "{arch}: {printed}"
        );
        assert!(line.contains(", 1)"), "{arch}: {printed}");
        assert!(!has_notes(&line), "{arch}: {printed}");

        // The same selector with its argument not recovered: the
        // declaration needs an argument the list does not hold.
        let ir = nsapp_send(arch, SEL_SET_POLICY, &[]);
        let printed = print(ir, arch, current(), 2);
        let line = send_line(&printed, "objc_msgSend(");
        assert!(line.contains("argument count unknown"), "{arch}: {printed}");
    }
}

#[test]
fn a_selector_declared_without_an_argument_keeps_one_printed_extra_register() {
    // -[NSApplication run] takes no argument: a third register the caller
    // set (rdx) is an argument the text prints and the row does not name.
    let ir = nsapp_send("x86_64", SEL_RUN, &[("rdx", 5)]);
    let printed = print(ir, "x86_64", current(), 3);
    let line = send_line(&printed, "objc_msgSend(");
    assert!(line.contains(", 5)"), "{printed}");
    assert!(has_notes(&line), "{printed}");
}

#[test]
fn a_class_method_uses_the_class_row_and_an_unknown_selector_keeps_its_notes() {
    // +[NSApplication sharedApplication]: objc_opt_self on the class
    // reference, then the send with no arguments.
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSAPP))),
        call(OPT_SELF, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_SHARED))),
        call(SEND, CallConvention::Aapcs64),
    ]);
    let printed = print(ir, "aarch64", current(), 3);
    let shared = send_line(&printed, "objc_msgSend(");
    assert!(
        shared.contains("/* objc: [NSApplication sharedApplication] */"),
        "{printed}"
    );
    assert!(!has_notes(&shared), "{printed}");

    // -run is an instance method: on a class object (a class's class
    // methods) the table has no row and the notes stay.
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSAPP))),
        call(OPT_SELF, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_RUN))),
        call(SEND, CallConvention::Aapcs64),
    ]);
    let printed = print(ir, "aarch64", current(), 3);
    let line = send_line(&printed, "objc_msgSend(");
    assert!(has_notes(&line), "{printed}");

    // A selector the table does not declare (frobnicate:) keeps them
    // with its printed argument count.
    let ir = nsapp_send("aarch64", SEL_UNKNOWN, &[("x2", 1)]);
    let printed = print(ir, "aarch64", current(), 3);
    let line = send_line(&printed, "objc_msgSend(");
    assert!(line.contains("\"frobnicate:\""), "{printed}");
    assert!(has_notes(&line), "{printed}");
}

#[test]
fn an_unknown_receiver_keeps_the_notes() {
    // Only the selector is loaded: the receiver is the function's own
    // parameter, of no known class.
    let ir = line(vec![
        write("rdi", load(absolute(SEL_RUN))),
        call(SEND, CallConvention::SysvAmd64),
    ]);
    let printed = print(ir, "x86_64", current(), 1);
    let line = send_line(&printed, "objc_msgSend(");
    assert!(line.contains("receiver class unknown"), "{printed}");
    assert!(has_notes(&line), "{printed}");
}

#[test]
fn profiles_before_the_source_layer_keep_every_note() {
    // The same IR under the profile before the Objective-C source layer:
    // the notes are kept, and the text differs only by them (the message
    // annotation comments are added by the pipeline, after the printer).
    let ir = || nsapp_send("x86_64", SEL_RUN, &[]);
    let old = print(ir(), "x86_64", earlier(), 2);
    let new = print(ir(), "x86_64", current(), 2);
    let old_line = send_line(&old, "objc_msgSend(");
    let new_line = send_line(&new, "objc_msgSend(");
    assert!(has_notes(&old_line), "{old}");
    assert!(!has_notes(&new_line), "{new}");
    assert_eq!(
        old_line.replace(" /* arguments inferred */", "").replace(" ...", ""),
        new_line.replace(" /* arguments inferred */", "").replace(" ...", ""),
        "the source layer changes only the notes"
    );
}

/// A selector stub `objc_msgSend$<selector>` (printed `objc_msgSend_<sel>`)
/// at `stub`, whose name the image prints at that address (the call is a
/// direct symbol there), whose selector the image answers (`None` for a
/// selector it does not know) and whose prototype, when given, is the
/// stub's own.
struct StubImage {
    stub: u64,
    name: &'static str,
    selector: Option<&'static str>,
    prototype: Option<Prototype>,
}

impl CalleeSource for StubImage {
    fn name(&self, address: u64) -> Option<String> {
        (address == self.stub).then(|| self.name.to_owned())
    }

    fn prototype(&self, callee: &calls::Callee<'_>) -> Option<Prototype> {
        match callee {
            calls::Callee::Address(address) if *address == self.stub => self.prototype,
            _ => None,
        }
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        if slot != self.stub {
            return None;
        }
        self.selector.map(str::to_owned)
    }

    fn objc_class_ref(&self, slot: u64) -> Option<String> {
        (slot == CLASS_NSAPP).then(|| "NSApplication".to_owned())
    }

    fn import_pointer_class(&self, slot: u64) -> Option<String> {
        (slot == NSAPP).then(|| "NSApplication *".to_owned())
    }
}

/// An arm64 message to the stub at `target` from the `NSApp` global with
/// the given extra argument registers set after the receiver.
fn nsapp_stub_send(target: u64, extra: &[(&str, u64)]) -> FunctionIr {
    let mut effects = vec![write("x0", load(absolute(NSAPP)))];
    for &(register, value) in extra {
        effects.push(write(register, constant(value)));
    }
    effects.push(call(target, CallConvention::Aapcs64));
    line(effects)
}

#[test]
fn a_selector_stub_prints_the_receiver_only_and_a_zero_argument_row_quiets_it() {
    // An arm64 selector stub (`objc_msgSend_init`, selector `init`): the
    // stub loads the selector itself, so the call's printed list is the
    // recovered receiver alone. With the receiver (`x0`) set, the list
    // holds that one argument, and `-[NSObject init]` takes no arguments:
    // the SDK row accounts for the list, so the unknown-count note goes.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_init",
        selector: Some("init"),
        prototype: None,
    };
    let ir = nsapp_stub_send(STUB, &[]);
    let printed = print_image(ir.clone(), "aarch64", current(), 1, &image);
    let stubbed = send_line(&printed, "objc_msgSend_init(");
    assert!(stubbed.contains("/* inferred receiver */"), "{printed}");
    assert!(!has_notes(&stubbed), "{printed}");
    // The selector is never printed as an argument of a stub: its name
    // carries it, and no string literal appears in the list.
    assert!(!stubbed.contains("\"init\""), "{printed}");
    // An earlier profile keeps its note on the same call.
    let old = print_image(ir, "aarch64", earlier(), 1, &image);
    let old_line = send_line(&old, "objc_msgSend_init(");
    assert!(old_line.contains("argument count unknown"), "{old}");
}

#[test]
fn a_selector_stub_whose_sdk_row_wants_arguments_keeps_its_unknown_count_note() {
    // `objc_msgSend_setDelegate_` (selector `setDelegate:` takes one
    // argument): the stub hides its arguments from the text, which lists
    // the recovered receiver alone (`x0`). No printed argument accounts
    // for the selector's colon, so the count note stays.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_setDelegate_",
        selector: Some("setDelegate:"),
        prototype: None,
    };
    let ir = nsapp_stub_send(STUB, &[("x2", 1)]);
    let printed = print_image(ir, "aarch64", current(), 2, &image);
    let stubbed = send_line(&printed, "objc_msgSend_setDelegate_(");
    assert!(stubbed.contains("/* inferred receiver */"), "{printed}");
    assert!(stubbed.contains("argument count unknown"), "{printed}");
}

#[test]
fn a_selector_stub_with_recovered_arguments_counts_only_the_receiver_apart() {
    // System V x86_64 does not hide a stub's arguments: the call prints
    // the receiver and the argument it recovered (`rdi`, `rsi`). The
    // selector is the stub's name, so the printed list holds one value
    // fewer than a non-stub send's `(receiver, selector, arguments)`:
    // `setDelegate:` (one colon) is accounted for by the two printed values
    // and `-[NSApplication setDelegate:]` (one argument) agrees, so the
    // inferred-argument note goes. Counting the selector twice would see
    // zero explicit arguments, disagree with the row, and keep the note.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_setDelegate_",
        selector: Some("setDelegate:"),
        prototype: None,
    };
    let mut effects = vec![
        write("rdi", load(absolute(NSAPP))),
        write("rsi", constant(7)),
    ];
    effects.push(call(STUB, CallConvention::SysvAmd64));
    let printed = print_image(line(effects), "x86_64", current(), 2, &image);
    let stubbed = send_line(&printed, "objc_msgSend_setDelegate_(");
    assert!(stubbed.contains(", 7)"), "{printed}");
    assert!(!has_notes(&stubbed), "{printed}");

    // The same count for a zero-argument row: only the receiver prints,
    // and `-[NSObject init]` accounts for it.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_init",
        selector: Some("init"),
        prototype: None,
    };
    let mut effects = vec![write("rdi", load(absolute(NSAPP)))];
    effects.push(call(STUB, CallConvention::SysvAmd64));
    let printed = print_image(line(effects), "x86_64", current(), 1, &image);
    let stubbed = send_line(&printed, "objc_msgSend_init(");
    assert!(!has_notes(&stubbed), "{printed}");
}

#[test]
fn a_selector_stub_with_a_printed_argument_the_row_does_not_name_keeps_its_note() {
    // A stub whose printed list holds the receiver and two arguments
    // (`rdi`, `rsi`, `rdx`) for `setDelegate:` (one colon, one argument):
    // the printed argument count disagrees with both, so the note stays.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_setDelegate_",
        selector: Some("setDelegate:"),
        prototype: None,
    };
    let mut effects = vec![
        write("rdi", load(absolute(NSAPP))),
        write("rsi", constant(7)),
        write("rdx", constant(9)),
    ];
    effects.push(call(STUB, CallConvention::SysvAmd64));
    let printed = print_image(line(effects), "x86_64", current(), 3, &image);
    let stubbed = send_line(&printed, "objc_msgSend_setDelegate_(");
    assert!(stubbed.contains(", 9)"), "{printed}");
    assert!(stubbed.contains("arguments inferred"), "{printed}");
}

#[test]
fn a_hidden_selector_stub_with_no_printed_argument_keeps_the_unknown_count() {
    // An arm64 stub with no recovered receiver (`x0` not set before the
    // call): its printed list is empty and hides its arguments. No empty
    // count is guessed: the unknown-count note stays and nothing panics,
    // even for a `-init`-like selector that takes no argument.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_init",
        selector: Some("init"),
        prototype: None,
    };
    let printed = print_image(
        line(vec![call(STUB, CallConvention::Aapcs64)]),
        "aarch64",
        current(),
        0,
        &image,
    );
    let stubbed = send_line(&printed, "objc_msgSend_init(");
    assert!(stubbed.contains("argument count unknown"), "{printed}");
    assert!(stubbed.contains("objc_msgSend_init("), "{printed}");
}

#[test]
fn a_selector_stub_whose_selector_the_image_cannot_name_keeps_its_note() {
    // A stub name whose address the image answers no selector for: no SDK
    // row can be looked up, so nothing is quieted.
    let image = StubImage {
        stub: STUB,
        name: "objc_msgSend_secretThing",
        selector: None,
        prototype: None,
    };
    let ir = nsapp_stub_send(STUB, &[]);
    let printed = print_image(ir, "aarch64", current(), 1, &image);
    let stubbed = send_line(&printed, "objc_msgSend_secretThing(");
    assert!(stubbed.contains("argument count unknown"), "{printed}");
}
