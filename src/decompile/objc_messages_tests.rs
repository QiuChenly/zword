//! Objective-C message sends recovered from synthetic IR (System V AMD64
//! and AAPCS64): `objc_msgSend(id self, SEL op, ...)` (objc/message.h)
//! takes the receiver in rdi / x0 and the selector in rsi / x1;
//! `objc_msgSend_stret` on x86-64 takes the struct return pointer first;
//! `objc_msgSendSuper2(struct objc_super *, SEL, ...)` looks the method up
//! from the superclass of the class in the struct.

use super::calls::{CalleeSource, Prototype};
use super::emit::tests::{side, text};
use super::objc_messages::{self, Entry, Receiver, SelectorBasis};
use super::pipeline::Output;
use super::profile;
use super::ssa_build::tests::{
    absolute, block, branch, compare, constant, function, instruction, load, read, straight_line,
    write,
};
use crate::ir::{CallConvention, ControlTarget, Effect, FunctionIr, IrBlock, LiftStatus};

const SEND: u64 = 0x9000;
const SUPER2: u64 = 0x9100;
const STUB: u64 = 0x9200;
const ALLOC: u64 = 0x9300;
const STRET: u64 = 0x9400;
const OPT_SELF: u64 = 0x9500;
const OPT_CLASS: u64 = 0x9504;
const META_APPDEL: u64 = 0x9600;
const ALLOC_ZONE: u64 = 0x9700;
const RETAIN_AUTO: u64 = 0x9800;
const SEL_DO: u64 = 0x6000;
const SEL_CREATE: u64 = 0x6008;
const SEL_DO_AGAIN: u64 = 0x6010;
const SEL_SHARED: u64 = 0x6020;
const SEL_INIT: u64 = 0x6028;
const SEL_SET_DELEGATE: u64 = 0x6030;
const SEL_RUN: u64 = 0x6038;
const CLASS_BAR: u64 = 0x6800;
const CLASS_NSAPP: u64 = 0x6900;
const SWIFT_APP: u64 = 0x8800;
const SWIFT_APP_AGAIN: u64 = 0x8808;

/// The names and Objective-C tables of a small image. `method` names the
/// function at entry 0.
struct Image {
    method: Option<&'static str>,
    /// Swift globals: `(address, static display type, printed data name)`.
    swift_globals: &'static [(u64, &'static str, &'static str)],
    /// Swift metadata accessor functions: `(function address, type path)`.
    metadata: &'static [(u64, &'static str)],
    /// Import pointer slots bound to SDK globals: `(slot, import name,
    /// declared pointer type)`.
    imports: &'static [(u64, &'static str, &'static str)],
}

impl Default for Image {
    fn default() -> Self {
        Self {
            method: None,
            swift_globals: &[],
            metadata: &[],
            imports: &[],
        }
    }
}

impl Image {
    fn with_method(method: &'static str) -> Self {
        Self {
            method: Some(method),
            ..Self::default()
        }
    }
}

impl CalleeSource for Image {
    fn name(&self, address: u64) -> Option<String> {
        match address {
            SEND => Some("objc_msgSend".to_owned()),
            SUPER2 => Some("objc_msgSendSuper2".to_owned()),
            // As `callees::display_name` prints the stub.
            STUB => Some("objc_msgSend_doThing_with".to_owned()),
            ALLOC => Some("objc_alloc".to_owned()),
            ALLOC_ZONE => Some("objc_allocWithZone".to_owned()),
            OPT_SELF => Some("objc_opt_self".to_owned()),
            OPT_CLASS => Some("objc_opt_class".to_owned()),
            RETAIN_AUTO => Some("objc_retainAutoreleasedReturnValue".to_owned()),
            META_APPDEL => Some("type_metadata_accessor_for_Fixture_Delegate".to_owned()),
            STRET => Some("objc_msgSend_stret".to_owned()),
            _ => None,
        }
    }

    fn prototype(&self, callee: &super::calls::Callee<'_>) -> Option<Prototype> {
        // One-parameter runtime helpers and the metadata accessor's
        // metadata request argument.
        matches!(
            callee,
            super::calls::Callee::Address(
                ALLOC | ALLOC_ZONE | OPT_SELF | OPT_CLASS | RETAIN_AUTO | META_APPDEL
            )
        )
        .then_some(Prototype {
            parameters: 1,
            variadic: false,
            row: 1,
        })
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        match slot {
            // The stub's address answers its selector (callees::Builder::objc).
            SEL_DO | SEL_DO_AGAIN | STUB => Some("doThing:with:".to_owned()),
            SEL_CREATE => Some("create".to_owned()),
            SEL_SHARED => Some("sharedApplication".to_owned()),
            SEL_INIT => Some("init".to_owned()),
            SEL_SET_DELEGATE => Some("setDelegate:".to_owned()),
            SEL_RUN => Some("run".to_owned()),
            // A hostile selector that would end a C comment.
            0x6018 => Some("evil*/ x = 1; /*:".to_owned()),
            _ => None,
        }
    }

    fn objc_class_ref(&self, slot: u64) -> Option<String> {
        match slot {
            CLASS_BAR => Some("Bar".to_owned()),
            CLASS_NSAPP => Some("NSApplication".to_owned()),
            // The function's entry answers the method it implements.
            0 => self.method.map(str::to_owned),
            _ => None,
        }
    }

    fn data_name(&self, address: u64) -> Option<String> {
        self.swift_globals
            .iter()
            .find(|row| row.0 == address)
            .map(|row| row.2.to_owned())
    }

    fn data_swift_type(&self, address: u64) -> Option<String> {
        self.swift_globals
            .iter()
            .find(|row| row.0 == address)
            .map(|row| row.1.to_owned())
    }

    fn swift_type_metadata(&self, function: u64) -> Option<String> {
        self.metadata
            .iter()
            .find(|row| row.0 == function)
            .map(|row| row.1.to_owned())
    }

    fn import_pointer_class(&self, slot: u64) -> Option<String> {
        self.imports
            .iter()
            .find(|row| row.0 == slot)
            .map(|row| row.2.to_owned())
    }

    fn constant_literals(&self) -> Option<&dyn super::literals::LiteralSource> {
        Some(self)
    }
}

impl super::literals::LiteralSource for Image {
    fn string_window(
        &self,
        _address: u64,
        _max: usize,
    ) -> Option<super::literals::StringWindow> {
        None
    }

    fn data_symbol(&self, _address: u64) -> Option<(u64, String)> {
        None
    }

    fn import_pointer(&self, slot: u64) -> Option<&super::literals::ImportPointer> {
        self.imports
            .iter()
            .find(|row| row.0 == slot)
            .map(|row| {
                Box::leak(Box::new(super::literals::ImportPointer {
                    name: row.1.to_owned(),
                    raw: row.1.to_owned(),
                    library: None,
                })) as &super::literals::ImportPointer
            })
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

/// One instruction per effect from 0x1000, the calls partial.
fn line(effects: Vec<Effect>) -> FunctionIr {
    straight_line(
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
    )
}

fn emit(
    ir: FunctionIr,
    arch: &str,
    image: &dyn CalleeSource,
    profile: &'static profile::SemanticProfile,
) -> Output {
    let options = super::ssa_build::BuildOptions {
        call_results: true,
        ..Default::default()
    };
    super::pipeline::native(ir, Some(side("macho", arch)), profile, &options, image)
}

/// Today's annotating profile over the native row with call-site evidence:
/// the Objective-C source layer is the one that carries the extended
/// receiver facts.
fn annotating() -> &'static profile::SemanticProfile {
    profile::with_objc_source(profile::with_objc_messages(
        profile::with_call_site_evidence(profile::native()),
    ))
}

fn sends(output: &Output, image: &Image) -> Vec<objc_messages::MessageSend> {
    let emitted = output.emitted.as_ref().expect("emitted");
    let super::pipeline::SsaDocument::Pruned(ssa) = &output.ssa else {
        panic!("no SSA");
    };
    objc_messages::sends(&ssa.function, &emitted.calls, image).0
}

#[test]
fn x86_64_selector_from_a_selector_reference_and_receiver_from_a_class_reference() {
    let image = Image::default();
    let ir = line(vec![
        write("rdi", load(absolute(CLASS_BAR))),
        write("rsi", load(absolute(SEL_CREATE))),
        call(SEND, CallConvention::SysvAmd64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "x86_64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].address, 0x1008);
    assert_eq!(found[0].entry, Entry::Send);
    assert_eq!(found[0].selector, "create");
    assert_eq!(
        found[0].selector_basis,
        SelectorBasis::SelectorReference(SEL_CREATE)
    );
    assert_eq!(
        found[0].receiver,
        Receiver::ClassObject {
            class: "Bar".to_owned(),
            slot: CLASS_BAR
        }
    );
    let printed = text(&output);
    // The call is printed as before, the send after it as a comment.
    assert!(printed.contains("objc_msgSend("), "{printed}");
    assert!(printed.contains("/* objc: [Bar create] */"), "{printed}");
}

/// A profile without call-site evidence (a sweep's readable dispatcher)
/// finds the call's line by the callee name token's origin.
#[test]
fn sends_are_annotated_without_call_site_evidence() {
    let image = Image::default();
    let ir = line(vec![
        write("rdi", load(absolute(CLASS_BAR))),
        write("rsi", load(absolute(SEL_CREATE))),
        call(SEND, CallConvention::SysvAmd64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let plain = profile::with_objc_source(profile::with_objc_messages(profile::with_readable(
        profile::native(),
    )));
    assert!(plain.renders_objc_messages() && !plain.has_call_site_evidence());
    let printed = text(&emit(ir, "x86_64", &image, plain));
    let line = printed
        .lines()
        .find(|line| line.contains("objc_msgSend("))
        .expect("call");
    assert!(line.ends_with("/* objc: [Bar create] */"), "{printed}");
}

#[test]
fn arm64_selector_stub_names_the_selector_and_self_is_the_methods_class() {
    let image = Image::with_method("-[Foo run]");
    // x0 still holds self at the stub call.
    let ir = line(vec![
        call(STUB, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].entry, Entry::Stub(STUB));
    assert_eq!(found[0].selector, "doThing:with:");
    assert_eq!(found[0].selector_basis, SelectorBasis::StubName(STUB));
    assert!(found[0].selector_basis.observed());
    assert_eq!(
        found[0].receiver,
        Receiver::SelfOf {
            class: "Foo".to_owned(),
            class_method: false
        }
    );
    let printed = text(&output);
    assert!(
        printed.contains("/* objc: [self doThing:with:] self: instance of Foo or a subclass */"),
        "{printed}"
    );
    // The method is named from the tables above its definition.
    assert!(
        printed.contains("// Objective-C method: -[Foo run]"),
        "{printed}"
    );
}

#[test]
fn self_is_unknown_outside_a_method_and_after_it_is_replaced() {
    // Not an IMP: the entry value of x0 is not known to be any class.
    let image = Image::default();
    let ir = line(vec![
        write("x1", load(absolute(SEL_DO))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found[0].receiver, Receiver::Unknown);
    assert!(
        text(&output).contains("/* objc: [? doThing:with:] receiver class unknown */"),
        "{}",
        text(&output)
    );
    // In a method, a receiver that is not the entry value of x0 (here a
    // constant) is unknown too: no class is guessed.
    let image = Image::with_method("-[Foo run]");
    let ir = line(vec![
        write("x0", constant(0x7000)),
        write("x1", load(absolute(SEL_DO))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    assert_eq!(sends(&output, &image)[0].receiver, Receiver::Unknown);
}

#[test]
fn super2_looks_up_from_the_superclass_of_the_methods_class() {
    let image = Image::with_method("+[Foo make]");
    let ir = line(vec![
        write("x0", read("sp")),
        write("x1", load(absolute(SEL_CREATE))),
        call(SUPER2, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found[0].entry, Entry::Super);
    assert_eq!(
        found[0].receiver,
        Receiver::Super {
            class: "Foo".to_owned(),
            class_method: true
        }
    );
    assert!(
        text(&output).contains("/* objc: [super create] lookup from the superclass of Foo */"),
        "{}",
        text(&output)
    );
    // Outside a method the super struct's class is not known.
    let image = Image::default();
    let output = emit(
        line(vec![
            write("x0", read("sp")),
            write("x1", load(absolute(SEL_CREATE))),
            call(SUPER2, CallConvention::Aapcs64),
            Effect::Return { stack_pop_bytes: 0 },
        ]),
        "aarch64",
        &image,
        annotating(),
    );
    assert_eq!(sends(&output, &image)[0].receiver, Receiver::Unknown);
}

#[test]
fn an_allocated_instance_has_the_class_it_was_allocated_from() {
    let image = Image::default();
    let ir = line(vec![
        write("x0", load(absolute(CLASS_BAR))),
        call(ALLOC, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_DO))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].receiver,
        Receiver::Allocated {
            class: "Bar".to_owned(),
            slot: CLASS_BAR,
            allocator: "objc_alloc".to_owned()
        }
    );
    assert!(
        text(&output)
            .contains("/* objc: [(Bar instance) doThing:with:] receiver from objc_alloc */"),
        "{}",
        text(&output)
    );
}

#[test]
fn opt_self_class_and_retain_autoreleased_chain_shared_application() {
    let image = Image::default();
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSAPP))),
        call(OPT_SELF, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_SHARED))),
        call(SEND, CallConvention::Aapcs64),
        call(RETAIN_AUTO, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_RUN))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 2, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "sharedApplication");
    assert_eq!(
        found[0].receiver,
        Receiver::ClassObject {
            class: "NSApplication".to_owned(),
            slot: CLASS_NSAPP
        }
    );
    assert_eq!(found[1].selector, "run");
    assert_eq!(
        found[1].receiver,
        Receiver::MessageInstance {
            class: "NSApplication".to_owned(),
            selector: "sharedApplication".to_owned(),
            class_method: true,
            receiver_class: "NSApplication".to_owned()
        }
    );
    assert!(!found[1].receiver.is_class_object());
    assert_eq!(found[1].receiver.class(), Some("NSApplication"));
    let printed = text(&output);
    assert!(
        printed.contains("/* objc: [NSApplication sharedApplication] */"),
        "{printed}"
    );
    assert!(
        printed.contains(
            "/* objc: [NSApplication run] receiver class from +[NSApplication sharedApplication] */"
        ),
        "{printed}"
    );
}

#[test]
fn x86_64_opt_self_result_in_rax_is_the_send_receiver() {
    let image = Image::default();
    let ir = line(vec![
        write("rdi", load(absolute(CLASS_NSAPP))),
        call(OPT_SELF, CallConvention::SysvAmd64),
        write("rdi", read("rax")),
        write("rsi", load(absolute(SEL_SHARED))),
        call(SEND, CallConvention::SysvAmd64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "x86_64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "sharedApplication");
    assert_eq!(
        found[0].receiver,
        Receiver::ClassObject {
            class: "NSApplication".to_owned(),
            slot: CLASS_NSAPP
        }
    );
    assert!(
        text(&output).contains("/* objc: [NSApplication sharedApplication] */"),
        "{}",
        text(&output)
    );
}

#[test]
fn alloc_with_zone_of_swift_metadata_allocates_the_metadata_class() {
    let image = Image {
        metadata: &[(META_APPDEL, "Fixture.Delegate")],
        ..Image::default()
    };
    let ir = line(vec![
        write("x0", constant(0)),
        call(META_APPDEL, CallConvention::Aapcs64),
        call(ALLOC_ZONE, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_INIT))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_SET_DELEGATE))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 2, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "init");
    assert_eq!(
        found[0].receiver,
        Receiver::AllocatedFromMetadata {
            class: "Fixture.Delegate".to_owned(),
            accessor: META_APPDEL,
            allocator: "objc_allocWithZone".to_owned()
        }
    );
    assert_eq!(found[1].selector, "setDelegate:");
    assert_eq!(
        found[1].receiver,
        Receiver::MessageInstance {
            class: "Fixture.Delegate".to_owned(),
            selector: "init".to_owned(),
            class_method: false,
            receiver_class: "Fixture.Delegate".to_owned()
        }
    );
    let printed = text(&output);
    assert!(
        printed.contains(
            "/* objc: [(Fixture.Delegate instance) init] receiver from objc_allocWithZone of Swift metadata accessor at 0x9600 */"
        ),
        "{printed}"
    );
    assert!(
        printed.contains(
            "/* objc: [Fixture.Delegate setDelegate:] receiver class from -[Fixture.Delegate init] */"
        ),
        "{printed}"
    );
}

#[test]
fn a_load_from_a_swift_global_is_an_instance_of_its_static_type() {
    let image = Image {
        swift_globals: &[(SWIFT_APP, "NSApplication", "Fixture_app")],
        ..Image::default()
    };
    let ir = line(vec![
        write("x0", load(absolute(SWIFT_APP))),
        write("x1", load(absolute(SEL_SET_DELEGATE))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "setDelegate:");
    assert_eq!(
        found[0].receiver,
        Receiver::SwiftGlobal {
            class: "NSApplication".to_owned(),
            address: SWIFT_APP,
            global: Some("Fixture_app".to_owned())
        }
    );
    assert_eq!(found[0].receiver.global_name(), Some("Fixture_app"));
    assert!(!found[0].receiver.is_class_object());
    assert!(
        text(&output).contains(
            "/* objc: [NSApplication setDelegate:] receiver class from Swift global Fixture_app */"
        ),
        "{}",
        text(&output)
    );
}

#[test]
fn a_join_of_swift_global_loads_of_one_type_keeps_the_class() {
    let image = Image {
        swift_globals: &[
            (SWIFT_APP, "NSApplication", "Fixture_app"),
            (SWIFT_APP_AGAIN, "NSApplication", "Fixture_app2"),
        ],
        ..Image::default()
    };
    let ir = function(vec![
        IrBlock {
            start: 0,
            successors: vec![0x20, 0x10],
            instructions: vec![
                instruction(
                    0,
                    LiftStatus::Exact,
                    vec![compare(read("rcx"), constant(0))],
                ),
                instruction(1, LiftStatus::Exact, vec![branch(0x20, Some("e"))]),
            ],
        },
        IrBlock {
            start: 0x10,
            successors: vec![0x30],
            instructions: vec![
                instruction(
                    0x10,
                    LiftStatus::Exact,
                    vec![write("rdi", load(absolute(SWIFT_APP)))],
                ),
                instruction(0x11, LiftStatus::Exact, vec![branch(0x30, None)]),
            ],
        },
        block(
            0x20,
            &[0x30],
            vec![write("rdi", load(absolute(SWIFT_APP_AGAIN)))],
        ),
        IrBlock {
            start: 0x30,
            successors: Vec::new(),
            instructions: vec![
                instruction(
                    0x30,
                    LiftStatus::Exact,
                    vec![write("rsi", load(absolute(SEL_RUN)))],
                ),
                instruction(
                    0x31,
                    LiftStatus::Partial,
                    vec![call(SEND, CallConvention::SysvAmd64)],
                ),
                instruction(
                    0x32,
                    LiftStatus::Exact,
                    vec![Effect::Return { stack_pop_bytes: 0 }],
                ),
            ],
        },
    ]);
    let output = emit(ir, "x86_64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "run");
    // The first input's provenance is kept; the class is the one both
    // inputs prove.
    assert_eq!(found[0].receiver.class(), Some("NSApplication"));
    assert!(
        matches!(
            found[0].receiver.global_name(),
            Some("Fixture_app" | "Fixture_app2")
        ),
        "{:?}",
        found[0].receiver
    );
    let printed = text(&output);
    assert!(
        printed.contains("receiver class from Swift global Fixture_app")
            && printed.contains("[NSApplication run]"),
        "{printed}"
    );
}

#[test]
fn x86_64_struct_return_sends_take_the_selector_from_rdx() {
    let image = Image::default();
    let ir = line(vec![
        write("rdi", constant(0x7100)),
        write("rsi", load(absolute(CLASS_BAR))),
        write("rdx", load(absolute(SEL_CREATE))),
        call(STRET, CallConvention::SysvAmd64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "x86_64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].entry, Entry::SendStret);
    assert_eq!(found[0].selector, "create");
    assert_eq!(found[0].receiver.class(), Some("Bar"));
}

#[test]
fn a_join_of_loads_of_one_selector_is_an_inferred_selector() {
    let image = Image::default();
    // if (rcx == 0) rsi = sel_ref_a else rsi = sel_ref_b; both hold
    // doThing:with:.
    let ir = function(vec![
        IrBlock {
            start: 0,
            successors: vec![0x20, 0x10],
            instructions: vec![
                instruction(
                    0,
                    LiftStatus::Exact,
                    vec![compare(read("rcx"), constant(0))],
                ),
                instruction(1, LiftStatus::Exact, vec![branch(0x20, Some("e"))]),
            ],
        },
        IrBlock {
            start: 0x10,
            successors: vec![0x30],
            instructions: vec![
                instruction(
                    0x10,
                    LiftStatus::Exact,
                    vec![write("rsi", load(absolute(SEL_DO)))],
                ),
                instruction(0x11, LiftStatus::Exact, vec![branch(0x30, None)]),
            ],
        },
        block(
            0x20,
            &[0x30],
            vec![write("rsi", load(absolute(SEL_DO_AGAIN)))],
        ),
        IrBlock {
            start: 0x30,
            successors: Vec::new(),
            instructions: vec![
                instruction(
                    0x30,
                    LiftStatus::Exact,
                    vec![write("rdi", constant(0x7000))],
                ),
                instruction(
                    0x31,
                    LiftStatus::Partial,
                    vec![call(SEND, CallConvention::SysvAmd64)],
                ),
                instruction(
                    0x32,
                    LiftStatus::Exact,
                    vec![Effect::Return { stack_pop_bytes: 0 }],
                ),
            ],
        },
    ]);
    let output = emit(ir, "x86_64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "doThing:with:");
    assert_eq!(
        found[0].selector_basis,
        SelectorBasis::Dataflow(vec![SEL_DO, SEL_DO_AGAIN])
    );
    assert!(!found[0].selector_basis.observed());
    assert!(
        text(&output).contains("receiver class unknown; selector inferred */"),
        "{}",
        text(&output)
    );
}

#[test]
fn names_from_the_image_cannot_end_the_comment() {
    let image = Image::default();
    let ir = line(vec![
        write("rdi", constant(0x7000)),
        write("rsi", load(absolute(0x6018))),
        call(SEND, CallConvention::SysvAmd64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let printed = text(&emit(ir, "x86_64", &image, annotating()));
    let comment = printed
        .lines()
        .find(|line| line.contains("/* objc:"))
        .expect("annotated");
    let start = comment.find("/* objc:").unwrap();
    assert_eq!(comment[start..].matches("*/").count(), 1, "{comment}");
    assert!(comment.contains("[? evil?/?x?=?1;?/?:]"), "{comment}");
}

#[test]
fn extended_receiver_rules_apply_only_under_the_objc_source_layer() {
    // The same IR under the frozen message-only profile keeps the
    // original rules' comments; the Objective-C source layer adds the
    // Swift global and SDK factory facts.
    let image = Image {
        swift_globals: &[(SWIFT_APP, "NSApplication", "Fixture_app")],
        metadata: &[(META_APPDEL, "Fixture.Delegate")],
        ..Image::default()
    };
    let ir = || {
        line(vec![
            write("x0", load(absolute(SWIFT_APP))),
            write("x1", load(absolute(SEL_RUN))),
            call(SEND, CallConvention::Aapcs64),
            write("x0", constant(0)),
            call(META_APPDEL, CallConvention::Aapcs64),
            call(ALLOC_ZONE, CallConvention::Aapcs64),
            write("x1", load(absolute(SEL_INIT))),
            call(SEND, CallConvention::Aapcs64),
            Effect::Return { stack_pop_bytes: 0 },
        ])
    };
    let frozen = profile::with_objc_messages(profile::with_call_site_evidence(profile::native()));
    assert!(frozen.renders_objc_messages() && !frozen.renders_objc_source());
    let legacy = text(&emit(ir(), "aarch64", &image, frozen));
    assert!(
        legacy.contains("/* objc: [? run] receiver class unknown */"),
        "{legacy}"
    );
    assert!(
        legacy.contains("/* objc: [?.init] receiver class unknown */")
            || legacy.contains("/* objc: [? init] receiver class unknown */"),
        "{legacy}"
    );
    let extended = text(&emit(ir(), "aarch64", &image, annotating()));
    assert!(
        extended.contains(
            "/* objc: [NSApplication run] receiver class from Swift global Fixture_app */"
        ),
        "{extended}"
    );
    assert!(
        extended.contains(
            "/* objc: [(Fixture.Delegate instance) init] receiver from objc_allocWithZone of Swift metadata accessor at 0x9600 */"
        ),
        "{extended}"
    );
}

#[test]
fn profiles_without_the_annotation_keep_their_text() {
    let image = Image::with_method("-[Foo run]");
    let ir = || {
        line(vec![
            write("rdi", load(absolute(CLASS_BAR))),
            write("rsi", load(absolute(SEL_CREATE))),
            call(SEND, CallConvention::SysvAmd64),
            Effect::Return { stack_pop_bytes: 0 },
        ])
    };
    let before = profile::with_call_site_evidence(profile::native());
    let old = text(&emit(ir(), "x86_64", &image, before));
    let new = text(&emit(ir(), "x86_64", &image, annotating()));
    assert!(
        !old.contains("objc:") && !old.contains("Objective-C method"),
        "{old}"
    );
    // The annotated text is the earlier text with the two comments added.
    let stripped: String = new
        .lines()
        .filter(|line| !line.starts_with("// Objective-C method:"))
        .map(|line| match line.find(" /* objc:") {
            Some(at) => &line[..at],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(stripped.trim_end(), old.trim_end());
    assert_ne!(new, old);
}

#[test]
fn the_annotation_twin_is_selected_for_mach_o_graphs_only() {
    let current = profile::current();
    assert!(current.renders_objc_messages());
    assert!(!profile::before_objc_messages().renders_objc_messages());
    assert_eq!(
        profile::base_profile_id(current.id),
        profile::base_profile_id(profile::before_objc_messages().id)
    );
    assert_eq!(profile::profile(current.id), Some(current));
    let mut graph = super::macho_cleanup::tests::fixture();
    graph.exception_cleanup = None;
    graph.format = "macho".to_owned();
    let macho = profile::for_graph(current, &graph);
    assert!(macho.renders_objc_messages());
    assert_eq!(profile::profile(macho.id), Some(macho));
    graph.format = "elf".to_owned();
    let elf = profile::for_graph(current, &graph);
    assert!(!elf.renders_objc_messages());
    let previous = profile::for_graph(profile::before_code_addresses(), &graph);
    // An AArch64 graph: the ARM operand layers apply over bits 77 to 79,
    // the tail jump bits over them, the slot types over those, and what the
    // calls say of the parameters (bit 117) before the SSA status layer.
    let prior = profile::for_graph(profile::before_ssa_provenance(), &graph);
    let released = profile::for_graph(profile::before_arm32_call_arguments(), &graph);
    assert_eq!(
        released,
        profile::with_slot_layers(profile::with_tail_jumps(profile::with_arm_operands(
            profile::with_expressions(previous)
        )))
    );
    assert_eq!(prior, profile::with_aarch64_call_arguments(released));
    profile::assert_status_layer(prior, elf);
    // The other lazy twins of `current()` (constant literals, library
    // types, readable text, inferred types, readable structure, readable
    // declarations, named types, exact casts, struct types, propagated
    // types, callee types, array types, cast types, names, return types) apply to every
    // format.
    assert_eq!(
        profile::without_arm32_tail_entries(previous),
        profile::with_same_callee_answers(profile::with_source_conditions(profile::with_floats_and_saves(profile::with_current_signature_reads(profile::with_call_boundaries(profile::with_unwind_parts(profile::with_source_expressions(profile::with_entry_spill_types(profile::with_called_starts(profile::with_explicit_operands(profile::with_loads_read_once(profile::with_mba_carry_add(
            profile::with_unoptimized_switches(profile::with_source_returns(
                profile::with_source_structure(profile::with_valid_c(profile::with_pair_results(
                    profile::with_mba_add(profile::with_use_types(profile::with_return_types(
                        profile::with_names(profile::with_cast_types(profile::with_array_types(
                            profile::with_callee_types(profile::with_propagated_types(
                                profile::with_struct_types(profile::with_exact_casts(
                                    profile::with_named_types(profile::with_readable_declarations(
                                        profile::with_readable_structure(
                                            profile::with_inferred_types(
                                                profile::with_readable_text(
                                                    profile::with_library_types(
                                                        profile::with_constant_literals(
                                                            profile::for_graph(
                                                                profile::before_objc_messages(),
                                                                &graph
                                                            )
                                                        )
                                                    )
                                                )
                                            )
                                        )
                                    ))
                                ))
                            ))
                        )))
                    )))
                )))
            ))
        ))))))))))))
    );
    // Every published profile keeps its id and passes: the dispatcher ids
    // published before semantic rows 83, 84 and 85 still resolve, and the
    // dispatcher now names the next row.
    assert_eq!(profile::profile(0x1fb052).map(|row| row.id), Some(0x1fb052));
    assert_eq!(profile::profile(0x1fb053).map(|row| row.id), Some(0x1fb053));
    assert_eq!(profile::profile(0x1fb054).map(|row| row.id), Some(0x1fb054));
    assert_eq!(profile::before_objc_messages().id, 0x1fb055);
    assert_eq!(
        profile::with_objc_messages(profile::before_objc_messages()).id,
        0x3fb055
    );
    for id in [
        0x3046, 0xb046, 0x1b046, 0x1fb048, 0x1fb049, 0x1fb04b, 0x1fb050,
    ] {
        let row = profile::profile(id).expect("published");
        assert!(!row.renders_objc_messages(), "{id:#x}");
        assert_eq!(row.id, id);
    }
}

#[test]
fn a_load_from_an_sdk_global_import_is_an_instance_of_its_declared_class() {
    // `NSApp` is the AppKit global `NSApplication *` (objc_api::global); a
    // load from its import pointer is an NSApplication instance, also
    // through the null check's block value and a signed extension.
    const NSAPP: u64 = 0x7000;
    const IMPORTS: &[(u64, &str, &str)] = &[(NSAPP, "NSApp", "NSApplication *")];
    let nsapp = NSAPP;
    let image = Image {
        imports: IMPORTS,
        ..Image::default()
    };
    let ir = || {
        line(vec![
            write("rdi", load(absolute(nsapp))),
            write("rsi", load(absolute(SEL_SET_DELEGATE))),
            call(SEND, CallConvention::SysvAmd64),
            Effect::Return { stack_pop_bytes: 0 },
        ])
    };
    let output = emit(ir(), "x86_64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}\n{}", text(&output));
    assert_eq!(found[0].selector, "setDelegate:");
    assert_eq!(
        found[0].receiver,
        Receiver::GlobalInstance {
            class: "NSApplication".to_owned(),
            slot: nsapp,
            global: "NSApp".to_owned()
        }
    );
    assert_eq!(found[0].receiver.label(), "sdk_global_instance");
    assert_eq!(found[0].receiver.global_name(), None);
    assert!(!found[0].receiver.is_class_object());
    let printed = text(&output);
    // The send comment names the imported global and its slot.
    assert!(
        printed.contains(
            "/* objc: [NSApplication setDelegate:] receiver class from imported global NSApp (0x7000) */"
        ),
        "{printed}"
    );
    // Without the import binding the same load proves nothing: a slot the
    // table does not name as a global keeps `receiver class unknown`.
    let unbound = Image::default();
    let output = emit(ir(), "x86_64", &unbound, annotating());
    let found = sends(&output, &unbound);
    assert_eq!(found[0].receiver, Receiver::Unknown);
    assert!(
        text(&output).contains("receiver class unknown"),
        "{}",
        text(&output)
    );
}

#[test]
fn sdk_global_import_receiver_applies_only_under_the_objc_source_layer() {
    const NSAPP: u64 = 0x7000;
    const IMPORTS: &[(u64, &str, &str)] = &[(NSAPP, "NSApp", "NSApplication *")];
    let nsapp = NSAPP;
    let image = Image {
        imports: IMPORTS,
        ..Image::default()
    };
    let ir = || {
        line(vec![
            write("rdi", load(absolute(nsapp))),
            write("rsi", load(absolute(SEL_RUN))),
            call(SEND, CallConvention::SysvAmd64),
            Effect::Return { stack_pop_bytes: 0 },
        ])
    };
    // The frozen message-annotated profile keeps `receiver class unknown`.
    let frozen = profile::with_objc_messages(profile::with_call_site_evidence(profile::native()));
    assert!(!frozen.renders_objc_source());
    let legacy = text(&emit(ir(), "x86_64", &image, frozen));
    assert!(
        legacy.contains("/* objc: [? run] receiver class unknown */"),
        "{legacy}"
    );
    let extended = text(&emit(ir(), "x86_64", &image, annotating()));
    assert!(
        extended.contains(
            "/* objc: [NSApplication run] receiver class from imported global NSApp (0x7000) */"
        ),
        "{extended}"
    );
}


// ---------------------------------------------------------------------
// Return types of SDK-declared sends as receiver facts

const SEL_LABEL_COLOR: u64 = 0x6040;
const SEL_CONTENT_VIEW: u64 = 0x6048;
const SEL_WINDOW: u64 = 0x6050;
const SEL_SHARED_WORKSPACE: u64 = 0x6060;
const SEL_FRONTMOST_APP: u64 = 0x6068;
const SEL_CLASS: u64 = 0x6070;
const SEL_REMOVE: u64 = 0x6078;
const SEL_OBJECT_AT: u64 = 0x6090;
const CLASS_NSCOLOR: u64 = 0x6a00;
const CLASS_NSWINDOW: u64 = 0x6a08;
const CLASS_NSWORKSPACE: u64 = 0x6a10;
const CLASS_NSARRAY: u64 = 0x6a18;

/// The image of the return-type tests: the SDK class references and
/// selectors they send. The declarations come from the built-in SDK table
/// (`types/objc-api.tsv`), which declares each selector used here on the
/// sending class in the test's chain.
struct ReturnTypes;

impl CalleeSource for ReturnTypes {
    fn name(&self, address: u64) -> Option<String> {
        match address {
            SEND => Some("objc_msgSend".to_owned()),
            ALLOC => Some("objc_alloc".to_owned()),
            RETAIN_AUTO => Some("objc_retainAutoreleasedReturnValue".to_owned()),
            _ => None,
        }
    }

    fn prototype(&self, callee: &super::calls::Callee<'_>) -> Option<Prototype> {
        matches!(callee, super::calls::Callee::Address(ALLOC | RETAIN_AUTO)).then_some(Prototype {
            parameters: 1,
            variadic: false,
            row: 1,
        })
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        match slot {
            SEL_LABEL_COLOR => Some("labelColor".to_owned()),
            SEL_CONTENT_VIEW => Some("contentView".to_owned()),
            SEL_WINDOW => Some("window".to_owned()),
            SEL_SHARED_WORKSPACE => Some("sharedWorkspace".to_owned()),
            SEL_FRONTMOST_APP => Some("frontmostApplication".to_owned()),
            SEL_CLASS => Some("class".to_owned()),
            SEL_REMOVE => Some("removeFromSuperview".to_owned()),
            SEL_OBJECT_AT => Some("objectAtIndex:".to_owned()),
            _ => None,
        }
    }

    fn objc_class_ref(&self, slot: u64) -> Option<String> {
        match slot {
            CLASS_NSCOLOR => Some("NSColor".to_owned()),
            CLASS_NSWINDOW => Some("NSWindow".to_owned()),
            CLASS_NSWORKSPACE => Some("NSWorkspace".to_owned()),
            CLASS_NSARRAY => Some("NSArray".to_owned()),
            _ => None,
        }
    }
}

fn sends_with(ir: FunctionIr, arch: &str) -> Vec<objc_messages::MessageSend> {
    let output = emit(ir, arch, &ReturnTypes, annotating());
    let emitted = output.emitted.as_ref().expect("emitted");
    let super::pipeline::SsaDocument::Pruned(ssa) = &output.ssa else {
        panic!("no SSA");
    };
    objc_messages::sends(&ssa.function, &emitted.calls, &ReturnTypes).0
}

#[test]
fn a_class_factory_returning_a_class_pointer_is_a_receiver_of_that_class() {
    // +[NSWorkspace sharedWorkspace] returns NSWorkspace *, and the
    // instance is sent -frontmostApplication, which returns
    // NSRunningApplication *. The class factory's result goes through an
    // ARC pass-through helper to the next send.
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSWORKSPACE))),
        write("x1", load(absolute(SEL_SHARED_WORKSPACE))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_FRONTMOST_APP))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let found = sends_with(ir, "aarch64");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(
        found[0].receiver,
        Receiver::ClassObject {
            class: "NSWorkspace".to_owned(),
            slot: CLASS_NSWORKSPACE
        }
    );
    // The class factory's result passes through an ARC helper before
    // -frontmostApplication is sent; the helper keeps the NSWorkspace
    // instance.
    let retained = line(vec![
        write("x0", load(absolute(CLASS_NSWORKSPACE))),
        write("x1", load(absolute(SEL_SHARED_WORKSPACE))),
        call(SEND, CallConvention::Aapcs64),
        call(RETAIN_AUTO, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_FRONTMOST_APP))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let found = sends_with(retained, "aarch64");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(
        found[1].receiver,
        Receiver::MessageInstance {
            class: "NSWorkspace".to_owned(),
            selector: "sharedWorkspace".to_owned(),
            class_method: true,
            receiver_class: "NSWorkspace".to_owned()
        }
    );
    assert_eq!(found[1].selector, "frontmostApplication");
    // +[NSColor labelColor] is declared on the NSColor class object's
    // chain and returns NSColor *: the result is an NSColor instance, and
    // the next send's receiver is that instance (with the class method's
    // provenance kept in the comment).
    let label = line(vec![
        write("x0", load(absolute(CLASS_NSCOLOR))),
        write("x1", load(absolute(SEL_LABEL_COLOR))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_REMOVE))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let found = sends_with(label, "aarch64");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(
        found[1].receiver,
        Receiver::MessageInstance {
            class: "NSColor".to_owned(),
            selector: "labelColor".to_owned(),
            class_method: true,
            receiver_class: "NSColor".to_owned()
        }
    );
    assert_eq!(found[1].selector, "removeFromSuperview");
}

#[test]
fn a_class_object_sent_class_returns_the_class_object() {
    // -[NSObject class] returns Class: sent to a class object the result
    // is the same class object, so the next -class is again a class method
    // of the same class; +[NSColor labelColor] returns an NSColor instance,
    // and -class sent to that instance (also an NSObject method returning
    // Class) is not a known receiver.
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSWORKSPACE))),
        write("x1", load(absolute(SEL_CLASS))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_CLASS))),
        call(SEND, CallConvention::Aapcs64),
        write("x0", load(absolute(CLASS_NSCOLOR))),
        write("x1", load(absolute(SEL_LABEL_COLOR))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_CLASS))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let found = sends_with(ir, "aarch64");
    assert_eq!(found.len(), 4, "{found:?}");
    assert_eq!(
        found[1].receiver,
        Receiver::ClassObject {
            class: "NSWorkspace".to_owned(),
            slot: CLASS_NSWORKSPACE
        }
    );
    assert!(found[1].receiver.is_class_object());
    assert_eq!(
        found[2].receiver,
        Receiver::ClassObject {
            class: "NSColor".to_owned(),
            slot: CLASS_NSCOLOR
        }
    );
    assert!(found[2].receiver.is_class_object());
    // The class factory's result is an NSColor instance: -class on that
    // instance has the instance as its receiver (and its Class result
    // names no receiver class).
    assert_eq!(
        found[3].receiver,
        Receiver::MessageInstance {
            class: "NSColor".to_owned(),
            selector: "labelColor".to_owned(),
            class_method: true,
            receiver_class: "NSColor".to_owned()
        }
    );
    assert!(!found[3].receiver.is_class_object());
}

#[test]
fn an_instance_method_returning_a_class_pointer_continues_the_chain() {
    // -[NSWindow contentView] returns NSView * and -[NSView window]
    // returns NSWindow *: the chain of an NSWindow instance continues on
    // the declared classes, and a class that does not declare the next
    // selector leaves its result unknown.
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSWINDOW))),
        call(ALLOC, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_CONTENT_VIEW))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_WINDOW))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_CONTENT_VIEW))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_OBJECT_AT))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_REMOVE))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let found = sends_with(ir, "aarch64");
    assert_eq!(found.len(), 5, "{found:?}");
    assert_eq!(
        found[0].receiver,
        Receiver::Allocated {
            class: "NSWindow".to_owned(),
            slot: CLASS_NSWINDOW,
            allocator: "objc_alloc".to_owned()
        }
    );
    assert_eq!(found[0].selector, "contentView");
    assert_eq!(
        found[1].receiver,
        Receiver::MessageInstance {
            class: "NSView".to_owned(),
            selector: "contentView".to_owned(),
            class_method: false,
            receiver_class: "NSWindow".to_owned()
        }
    );
    assert_eq!(
        found[1].receiver.class_chain(),
        Some(vec![
            "NSView".to_owned(),
            "NSResponder".to_owned(),
            "NSObject".to_owned()
        ])
    );
    assert_eq!(found[1].selector, "window");
    assert_eq!(
        found[2].receiver,
        Receiver::MessageInstance {
            class: "NSWindow".to_owned(),
            selector: "window".to_owned(),
            class_method: false,
            receiver_class: "NSView".to_owned()
        }
    );
    assert_eq!(found[2].selector, "contentView");
    // -objectAtIndex: is sent to the NSView result of -contentView (the
    // receiver class is known); its own return type names no class, so
    // the next send's receiver is unknown.
    assert_eq!(
        found[3].receiver,
        Receiver::MessageInstance {
            class: "NSView".to_owned(),
            selector: "contentView".to_owned(),
            class_method: false,
            receiver_class: "NSWindow".to_owned()
        }
    );
    assert_eq!(found[4].receiver, Receiver::Unknown);
}

#[test]
fn return_types_that_name_no_class_stay_unknown() {
    // -[NSArray objectAtIndex:] is declared on NSArray but its return type
    // is the generic ObjectType, which names no class, so the send that
    // follows has an unknown receiver.
    let ir = line(vec![
        write("x0", load(absolute(CLASS_NSARRAY))),
        write("x1", load(absolute(SEL_OBJECT_AT))),
        call(SEND, CallConvention::Aapcs64),
        write("x1", load(absolute(SEL_REMOVE))),
        call(SEND, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let found = sends_with(ir, "aarch64");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(
        found[0].receiver,
        Receiver::ClassObject {
            class: "NSArray".to_owned(),
            slot: CLASS_NSARRAY
        }
    );
    assert_eq!(found[1].receiver, Receiver::Unknown);
}

#[test]
fn return_type_facts_apply_only_under_the_objc_source_layer() {
    // The frozen message-annotated profile keeps the original rules: the
    // class factory's result is not a receiver class there.
    let ir = || {
        line(vec![
            write("x0", load(absolute(CLASS_NSWORKSPACE))),
            write("x1", load(absolute(SEL_SHARED_WORKSPACE))),
            call(SEND, CallConvention::Aapcs64),
            write("x1", load(absolute(SEL_FRONTMOST_APP))),
            call(SEND, CallConvention::Aapcs64),
            Effect::Return { stack_pop_bytes: 0 },
        ])
    };
    let frozen = profile::with_objc_messages(profile::with_call_site_evidence(profile::native()));
    let legacy = text(&emit(ir(), "aarch64", &ReturnTypes, frozen));
    assert!(
        legacy.contains("/* objc: [? frontmostApplication] receiver class unknown */"),
        "{legacy}"
    );
    let extended = sends_with(ir(), "aarch64");
    assert_eq!(
        extended[1].receiver,
        Receiver::MessageInstance {
            class: "NSWorkspace".to_owned(),
            selector: "sharedWorkspace".to_owned(),
            class_method: true,
            receiver_class: "NSWorkspace".to_owned()
        }
    );
}

#[test]
fn arm64_stub_send_with_no_explicit_arguments_keeps_the_receiver_fact() {
    // A direct call of an `objc_msgSend$selector` stub with the receiver
    // left in x0 (the entry value, nothing written by the function): the
    // stub name carries the selector, so no argument register is set and
    // the recovered call has an empty argument list; the call site still
    // records x0 with its value.
    // Inside `-[Foo run]`, x0 is self: the receiver is known.
    let image = Image::with_method("-[Foo run]");
    let ir = line(vec![
        call(STUB, CallConvention::Aapcs64),
        Effect::Return { stack_pop_bytes: 0 },
    ]);
    let output = emit(ir, "aarch64", &image, annotating());
    let found = sends(&output, &image);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].entry, Entry::Stub(STUB));
    assert_eq!(found[0].selector, "doThing:with:");
    assert_eq!(
        found[0].receiver,
        Receiver::SelfOf {
            class: "Foo".to_owned(),
            class_method: false
        }
    );
    let ssa = match &output.ssa {
        super::pipeline::SsaDocument::Pruned(ssa) => ssa,
        _ => panic!("no SSA"),
    };
    let emitted = output.emitted.as_ref().expect("emitted");
    let facts = objc_messages::send_facts(&ssa.function, &emitted.calls, &image);
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert_eq!(facts[0].class.as_deref(), Some("Foo"));
    assert!(!facts[0].class_method);
    assert_eq!(facts[0].selector, "doThing:with:");
    // The stub hides its argument list (nothing was set) and the printed
    // call has no receiver argument: the receiver value is not in the
    // printed text, only in the call site.
    let printed = text(&output);
    assert!(printed.contains("objc_msgSend_doThing_with()"), "{printed}");

    // Outside a method the entry value of x0 proves no class: the send
    // fact is still present with the stub's selector and no class.
    let plain = Image::default();
    let output = emit(
        line(vec![
            call(STUB, CallConvention::Aapcs64),
            Effect::Return { stack_pop_bytes: 0 },
        ]),
        "aarch64",
        &plain,
        annotating(),
    );
    let found = sends(&output, &plain);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].receiver, Receiver::Unknown);
    assert_eq!(found[0].selector, "doThing:with:");

    // With x0 written from a class reference, the receiver is the
    // recovered argument and the call knows its class.
    let loaded = Image::default();
    let output = emit(
        line(vec![
            write("x0", load(absolute(CLASS_BAR))),
            call(STUB, CallConvention::Aapcs64),
            Effect::Return { stack_pop_bytes: 0 },
        ]),
        "aarch64",
        &loaded,
        annotating(),
    );
    let found = sends(&output, &loaded);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].receiver,
        Receiver::ClassObject {
            class: "Bar".to_owned(),
            slot: CLASS_BAR
        }
    );
    let printed = text(&output);
    assert!(printed.contains("objc_msgSend_doThing_with("), "{printed}");
    assert!(!printed.contains("objc_msgSend_doThing_with()"), "{printed}");
}
