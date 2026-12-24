//! Tests of the source-level Objective-C entry renderer.
//!
//! The synthetic graphs use real AArch64 and x86-64 machine code with
//! callee answers and metadata supplied by hand: a Swift top-level
//! `NSApplication.shared` startup (folding the class object and the Swift
//! metadata accessor the code loads), an Objective-C `@autoreleasepool`
//! startup using a class reference and the ARC release helpers, and
//! negative controls (an ordinary arithmetic function, a branch before the
//! startup, and a startup storing a different value than the messages
//! return). The names here are this test's own.

use super::calls::{Callee, CalleeSource, NoCallees, Prototype};
use super::pipeline::{self, Context};
use crate::analysis::{
    AnalysisStatus, Block, FunctionGraph, InstructionRecord, Limits, RecordBytes,
};

// Synthetic addresses. Code lives at 0x1000; metadata slots and globals at
// 0x8000..0x8100. Nothing here is an address of a real image.
const ENTRY: u64 = 0x1000;
const SEND: u64 = 0x9000;
const STUB_SHARED: u64 = 0x9100;
const STUB_INIT: u64 = 0x9110;
const STUB_DELEGATE: u64 = 0x9120;
const STUB_RUN: u64 = 0x9130;
const OPT_SELF: u64 = 0x9200;
const RETAIN: u64 = 0x9220;
const RELEASE: u64 = 0x9240;
const POOL_PUSH: u64 = 0x9260;
const POOL_POP: u64 = 0x9270;
const META: u64 = 0x9300;
const ALLOC: u64 = 0x9400;
const ALLOC_INIT: u64 = 0x9410;
const SEL_SHARED: u64 = 0x7800;
const SEL_SET_DELEGATE: u64 = 0x7808;
const SEL_RUN: u64 = 0x7810;
const SEL_INIT: u64 = 0x7818;
const CLASS_APP: u64 = 0x8000;
const CLASS_DELEGATE: u64 = 0x8008;
const GLOBAL_APP: u64 = 0x8080;
const GLOBAL_DELEGATE: u64 = 0x8088;

/// The callee answers of a small synthetic AppKit image.
struct Answers {
    /// Print AArch64 message stubs (selector in the stub's address) rather
    /// than a symbol stub calling `objc_msgSend` with the selector in x1.
    stubs: bool,
    /// The delegate class comes from a Swift metadata accessor instead of
    /// a class reference.
    metadata: bool,
    /// The definition name the tables give the entry (`main` by default).
    /// `Some("launchApp")` models a function that is not the program entry.
    defined: Option<&'static str>,
}

impl CalleeSource for Answers {
    fn defined_name(&self, address: u64) -> Option<String> {
        (address == ENTRY).then(|| self.defined.unwrap_or("main").to_owned())
    }

    fn name(&self, address: u64) -> Option<String> {
        let name = match address {
            ENTRY => return self.defined_name(ENTRY),
            SEND => "objc_msgSend",
            STUB_SHARED => "objc_msgSend_sharedApplication",
            STUB_INIT => "objc_msgSend_init",
            STUB_DELEGATE => "objc_msgSend_setDelegate_",
            STUB_RUN => "objc_msgSend_run",
            OPT_SELF => "objc_opt_self",
            RETAIN => "objc_retainAutoreleasedReturnValue",
            RELEASE => "objc_release",
            POOL_PUSH => "objc_autoreleasePoolPush",
            POOL_POP => "objc_autoreleasePoolPop",
            META => "$s4Zeta15PanelControllerCMa",
            ALLOC => "objc_allocWithZone",
            ALLOC_INIT => "objc_alloc_init",
            _ => return None,
        };
        Some(name.to_owned())
    }

    fn prototype(&self, callee: &Callee<'_>) -> Option<Prototype> {
        let parameters = match callee {
            Callee::Address(OPT_SELF | RETAIN | RELEASE | META | POOL_PUSH | POOL_POP) => 1,
            Callee::Address(ALLOC | ALLOC_INIT) => 1,
            _ => return None,
        };
        Some(Prototype {
            parameters,
            variadic: false,
            row: 1,
        })
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        let selector = match slot {
            SEL_SHARED => "sharedApplication",
            SEL_SET_DELEGATE => "setDelegate:",
            SEL_RUN => "run",
            SEL_INIT => "init",
            STUB_SHARED if self.stubs => "sharedApplication",
            STUB_INIT if self.stubs => "init",
            STUB_DELEGATE if self.stubs => "setDelegate:",
            STUB_RUN if self.stubs => "run",
            _ => return None,
        };
        Some(selector.to_owned())
    }

    fn objc_class_ref(&self, slot: u64) -> Option<String> {
        let class = match slot {
            CLASS_APP => "NSApplication",
            CLASS_DELEGATE if !self.metadata => "Zeta.PanelController",
            _ => return None,
        };
        Some(class.to_owned())
    }

    fn data_name(&self, address: u64) -> Option<String> {
        let name = match address {
            GLOBAL_APP => "Zeta_app",
            GLOBAL_DELEGATE => "Zeta_delegate",
            _ => return None,
        };
        Some(name.to_owned())
    }

    fn data_swift_type(&self, address: u64) -> Option<String> {
        let ty = match address {
            GLOBAL_APP => "NSApplication",
            GLOBAL_DELEGATE if self.metadata => "Zeta.PanelController",
            GLOBAL_DELEGATE => "Zeta.PanelController",
            _ => return None,
        };
        Some(ty.to_owned())
    }

    fn swift_type_metadata(&self, function: u64) -> Option<String> {
        (function == META).then(|| "Zeta.PanelController".to_owned())
    }

    fn data_swift_global(&self, address: u64) -> Option<crate::swift_names::SwiftGlobal> {
        let (member, ty, c_name) = match address {
            GLOBAL_APP => ("app", "NSApplication", "Zeta_app"),
            GLOBAL_DELEGATE => ("delegate", "Zeta.PanelController", "Zeta_delegate"),
            _ => return None,
        };
        Some(crate::swift_names::SwiftGlobal {
            module: "Zeta".to_owned(),
            member: member.to_owned(),
            display_type: ty.to_owned(),
            c_name: c_name.to_owned(),
        })
    }
}

fn record(address: u64, bytes: &str, flow: &str, successors: &[u64]) -> InstructionRecord {
    InstructionRecord {
        address,
        size: (bytes.len() / 2) as u32,
        bytes: RecordBytes::from_hex(bytes).unwrap(),
        text: String::new(),
        flow: flow.to_owned().into(),
        successors: successors.into(),
        thumb_it: None,
        jump_table: None,
        go_call: None,
        pe_import: None,
        xbe_kernel_import: None,
    }
}

/// The direct call target of `bl` (AArch64) or `call rel32` (x86-64).
fn call_target(architecture: &str, address: u64, bytes: &str) -> u64 {
    let raw: Vec<u8> = (0..bytes.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&bytes[at..at + 2], 16).unwrap())
        .collect();
    if architecture == "aarch64" {
        let word = u32::from_le_bytes(raw[..4].try_into().unwrap());
        let offset = ((word & 0x03ff_ffff) << 6) as i32 >> 4;
        address.wrapping_add(offset as i64 as u64)
    } else {
        let rel = i32::from_le_bytes(raw[1..5].try_into().unwrap());
        (address + 5).wrapping_add(rel as i64 as u64)
    }
}

/// A single-block Mach-O graph of `(bytes, flow)` from `entry` on: flow is
/// `"next"`, `"call"`, `"indirect_call"` or `"return"`.
fn graph(
    format: &str,
    architecture: &str,
    entry: u64,
    code: &[(&str, &str)],
) -> FunctionGraph {
    let mut address = entry;
    let mut instructions = Vec::new();
    let mut targets = Vec::new();
    for (index, &(bytes, flow)) in code.iter().enumerate() {
        let next = address + (bytes.len() / 2) as u64;
        let successors: Vec<u64> = if index + 1 < code.len() {
            vec![next]
        } else {
            Vec::new()
        };
        if flow == "call" {
            targets.push(call_target(architecture, address, bytes));
        }
        instructions.push(record(address, bytes, flow, &successors));
        address = next;
    }
    FunctionGraph {
        schema_version: 1,
        stage: "reachable_disassembly".to_owned(),
        format: format.to_owned(),
        architecture: architecture.to_owned(),
        arm_mode: None,
        entry,
        limits: Limits {
            max_instructions: 64,
            max_blocks: 16,
        },
        status: AnalysisStatus::Complete,
        boundary_confidence: crate::analysis::BoundaryConfidence::Verified,
        instruction_count: instructions.len(),
        blocks: vec![Block {
            start: entry,
            instructions,
            successors: smallvec::SmallVec::new(),
        }],
        call_targets: targets,
        warnings: Vec::new(),
        exception_cleanup: None,
    }
}

fn run(graph: &FunctionGraph, source: &dyn CalleeSource) -> pipeline::Output {
    pipeline::run_with(graph, &Context::current(), source)
}

/// AArch64 `bl` to `target` from `address`.
fn bl(address: u64, target: u64) -> String {
    let offset = (target as i64 - address as i64) >> 2;
    format!("{:08x}", (0x9400_0000u32 | (offset as u32 & 0x03ff_ffff)).swap_bytes())
}

/// x86-64 `call` rel32 to `target` from `address`.
fn call(address: u64, target: u64) -> String {
    let rel = (target as i64 - (address as i64 + 5)) as i32;
    format!("e8{:08x}", (rel as u32).swap_bytes())
}

/// AArch64 `adrp xN, page` at `address`, for `target`'s 4 KiB page.
fn adrp(address: u64, reg: u32, target: u64) -> String {
    let pc_page = address & !0xfff;
    let target_page = target & !0xfff;
    let delta = ((target_page as i64 - pc_page as i64) >> 12) as i32;
    let immlo = (delta as u32) & 3;
    let immhi = ((delta >> 2) as u32) & 0x7ffff;
    let word = 0x9000_0000u32 | (immlo << 29) | (immhi << 5) | reg;
    format!("{:08x}", word.swap_bytes())
}

/// AArch64 `ldr xD, [xN, #uimm]` (unsigned offset form, 8-byte scaled).
fn ldr(reg: u32, base: u32, offset: u32) -> String {
    let word = 0xf940_0000u32 | (((offset / 8) & 0xfff) << 10) | (base << 5) | reg;
    format!("{:08x}", word.swap_bytes())
}

/// AArch64 `str xD, [xN, #uimm]` (unsigned offset form).
fn str_(reg: u32, base: u32, offset: u32) -> String {
    let word = 0xf900_0000u32 | (((offset / 8) & 0xfff) << 10) | (base << 5) | reg;
    format!("{:08x}", word.swap_bytes())
}

/// AArch64 `mov xD, xN` (ORR Xd, XZR, Xn).
fn mov(reg: u32, src: u32) -> String {
    let word = 0xaa00_03e0u32 | (src << 16) | reg;
    format!("{:08x}", word.swap_bytes())
}

const RET: &str = "c0035fd6";
const MOV_W0_ZERO: &str = "00008052";

/// The AArch64 Swift top-level startup shape: the class reference is
/// loaded into x0 and `objc_opt_self` called, the selector stub
/// `objc_msgSend$sharedApplication` sent, retained and stored; the
/// metadata accessor called, `objc_allocWithZone` with the metadata in x0
/// and x1 = 0, `objc_msgSend$init`, stored; then `objc_msgSend$setDelegate:`
/// and `objc_msgSend$run` on the loaded app global, returning w0 = 0.
fn pack(base: u32, addr: u64) -> u64 {
    (u64::from(base) << 32) | (addr & 0xffff_ffff)
}

fn aarch64_swift_startup() -> FunctionGraph {
    build_arm64(&[
        ("adrp", 8, CLASS_APP),
        ("ldr", 0, pack(8, CLASS_APP)),
        ("call", 0, OPT_SELF),
        ("call", 0, STUB_SHARED),
        ("mov", 29, 29),
        ("call", 0, RETAIN),
        ("adrp", 19, GLOBAL_APP),
        ("str", 0, pack(19, GLOBAL_APP)),
        ("call", 0, META),
        ("call", 0, ALLOC),
        ("call", 0, STUB_INIT),
        ("mov", 2, 0),
        ("adrp", 8, GLOBAL_DELEGATE),
        ("str", 0, pack(8, GLOBAL_DELEGATE)),
        ("ldr", 0, pack(19, GLOBAL_APP)),
        ("call", 0, STUB_DELEGATE),
        ("ldr", 0, pack(19, GLOBAL_APP)),
        ("call", 0, STUB_RUN),
        ("zero_w0", 0, 0),
        ("ret", 0, 0),
    ])
}

/// Assemble one AArch64 basic block from a small instruction table: each
/// `adrp`/`ldr`/`str` names the global address whose page or page offset
/// it uses, `call` a direct target, `mov` a register copy, `zero_w0` the
/// constant zero return value, `ret` the return.
fn build_arm64(ops: &[(&str, u32, u64)]) -> FunctionGraph {
    let mut code: Vec<(String, &'static str)> = Vec::new();
    let mut at = ENTRY;
    for &(op, a, b) in ops {
        let (bytes, flow) = match op {
            "adrp" => (adrp(at, a, b), "next"),
            "ldr" => (ldr(a, (b >> 32) as u32, (b & 0xffff_ffff) as u32 & 0xfff), "next"),
            "str" => (str_(a, (b >> 32) as u32, (b & 0xffff_ffff) as u32 & 0xfff), "next"),
            "call" => (bl(at, b), "call"),
            "mov" => (mov(a, b as u32), "next"),
            "zero_w0" => (MOV_W0_ZERO.to_owned(), "next"),
            "ret" => (RET.to_owned(), "return"),
            _ => unreachable!(),
        };
        at += (bytes.len() / 2) as u64;
        code.push((bytes, flow));
    }
    let borrowed: Vec<(&str, &str)> = code.iter().map(|(b, f)| (b.as_str(), *f)).collect();
    graph("macho", "aarch64", ENTRY, &borrowed)
}


/// The code lines of a pseudocode text: comment-only lines dropped.
fn code_only(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn swift_answers() -> Answers {
    Answers {
        stubs: true,
        metadata: true,
        defined: None,
    }
}

/// x86-64 RIP-relative `mov rD, [rip + disp32]`.
fn mov_r_mem(reg: u8, at: u64, address: u64) -> String {
    let disp = (address as i64 - (at as i64 + 7)) as i32;
    // REX.W 48, 8B /r, modrm mod=00 rm=101 (RIP-relative), reg = reg.
    format!(
        "488b{:02x}{:08x}",
        (reg << 3) | 0x05,
        (disp as u32).swap_bytes()
    )
}

/// x86-64 RIP-relative `mov [rip + disp32], rS`.
fn mov_mem_r(reg: u8, at: u64, address: u64) -> String {
    let disp = (address as i64 - (at as i64 + 7)) as i32;
    format!(
        "4889{:02x}{:08x}",
        (reg << 3) | 0x05,
        (disp as u32).swap_bytes()
    )
}

/// x86-64 `mov rD, rS` (REX.W 89 /r).
fn mov_rr(dst: u8, src: u8) -> String {
    format!("4889{:02x}", 0xc0 | (src << 3) | dst)
}

// x86-64 register numbers of the general-purpose registers used here.
const RAX: u8 = 0;
const RDX: u8 = 2;
const RSI: u8 = 6;
const RDI: u8 = 7;

/// The x86-64 System V Swift top-level startup shape: the class reference
/// loaded with a RIP-relative load, `objc_opt_self`, the selector reference
/// loaded for `objc_msgSend`, retain, store; the metadata accessor (no
/// argument on x86-64), `objc_allocWithZone`, `objc_msgSend` with the `init`
/// selector reference, store; then `objc_msgSend` for the delegate setter
/// and `run` on the loaded app global, `xor eax, eax; ret`.
fn x86_64_swift_startup() -> FunctionGraph {
    let mut ops: Vec<(&str, u8, u64)> = Vec::new();
    // Lengths: mload/mstore 7, mov 3, call 5, zero 2, ret 1.
    let length = |op: &str| -> u64 {
        match op {
            "mload" | "mstore" => 7,
            "mov" => 3,
            "call" => 5,
            "zero_eax" => 2,
            "ret" => 1,
            _ => unreachable!(),
        }
    };
    let mut at = ENTRY;
    let mut push = |ops: &mut Vec<(&str, u8, u64)>, op: &'static str, a: u8, b: u64| {
        ops.push((op, a, b));
        at += length(op);
    };
    push(&mut ops, "mload", RDI, CLASS_APP); // rdi = class reference
    push(&mut ops, "call", 0, OPT_SELF);
    push(&mut ops, "mload", RSI, SEL_SHARED);
    push(&mut ops, "mov", RDI, 0); // mov rdi, rax
    push(&mut ops, "call", 0, SEND);
    push(&mut ops, "mov", RDI, 0);
    push(&mut ops, "call", 0, RETAIN);
    push(&mut ops, "mstore", RAX, GLOBAL_APP);
    push(&mut ops, "call", 0, META);
    push(&mut ops, "mov", RDI, 0);
    push(&mut ops, "call", 0, ALLOC);
    push(&mut ops, "mload", RSI, SEL_INIT);
    push(&mut ops, "mov", RDI, 0);
    push(&mut ops, "call", 0, SEND);
    push(&mut ops, "mstore", RAX, GLOBAL_DELEGATE);
    push(&mut ops, "mload", RDI, GLOBAL_APP);
    push(&mut ops, "mload", RSI, SEL_SET_DELEGATE);
    push(&mut ops, "mov", RDX, 0);
    push(&mut ops, "call", 0, SEND);
    push(&mut ops, "mload", RDI, GLOBAL_APP);
    push(&mut ops, "mload", RSI, SEL_RUN);
    push(&mut ops, "call", 0, SEND);
    push(&mut ops, "zero_eax", 0, 0);
    push(&mut ops, "ret", 0, 0);
    let mut code: Vec<(String, &'static str)> = Vec::new();
    let mut at = ENTRY;
    for &(op, a, b) in &ops {
        let (bytes, flow) = match op {
            "mload" => (mov_r_mem(a, at, b), "next"),
            "mstore" => (mov_mem_r(a, at, b), "next"),
            "mov" => (mov_rr(a, b as u8), "next"),
            "call" => (call(at, b), "call"),
            "zero_eax" => ("31c0".to_owned(), "next"),
            "ret" => ("c3".to_owned(), "return"),
            _ => unreachable!(),
        };
        at += (bytes.len() / 2) as u64;
        code.push((bytes, flow));
    }
    let borrowed: Vec<(&str, &str)> = code.iter().map(|(b, f)| (b.as_str(), *f)).collect();
    graph("macho", "x86_64", ENTRY, &borrowed)
}

fn x86_answers() -> Answers {
    Answers {
        stubs: false,
        metadata: true,
        defined: None,
    }
}

#[test]
fn x86_64_swift_startup_renders_source_level_objective_c() {
    let graph = x86_64_swift_startup();
    let source = x86_answers();
    let output = run(&graph, &source);
    let text = output.decompilation.text();
    assert!(text.contains("int main() {"), "{text}");
    assert!(text.contains("extern NSApplication *app;"), "{text}");
    assert!(
        text.contains("extern Zeta.PanelController *delegate;"),
        "{text}"
    );
    assert!(
        text.contains("    app = [NSApplication sharedApplication];"),
        "{text}"
    );
    assert!(
        text.contains("    delegate = [[Zeta.PanelController alloc] init];"),
        "{text}"
    );
    assert!(text.contains("    app.delegate = delegate;"), "{text}");
    assert!(text.contains("    [app run];"), "{text}");
    assert!(text.contains("    return 0;"), "{text}");
    assert!(!code_only(&text).contains("objc_"), "{text}");
    assert!(!code_only(&text).contains("receiver class unknown"), "{text}");
    assert!(!code_only(&text).contains("arguments inferred"), "{text}");
}

#[test]
fn aarch64_swift_startup_renders_source_level_objective_c() {
    let graph = aarch64_swift_startup();
    let source = swift_answers();
    let output = run(&graph, &source);
    let text = output.decompilation.text();
    assert!(text.contains("int main() {"), "{text}");
    assert!(text.contains("extern NSApplication *app;"), "{text}");
    assert!(
        text.contains("extern Zeta.PanelController *delegate;"),
        "{text}"
    );
    assert!(
        text.contains("    app = [NSApplication sharedApplication];"),
        "{text}"
    );
    assert!(
        text.contains("    delegate = [[Zeta.PanelController alloc] init];"),
        "{text}"
    );
    assert!(text.contains("    app.delegate = delegate;"), "{text}");
    assert!(text.contains("    [app run];"), "{text}");
    assert!(text.contains("    return 0;"), "{text}");
    assert!(!code_only(&text).contains("objc_"), "{text}");
    assert!(!code_only(&text).contains("receiver class unknown"), "{text}");
    assert!(!code_only(&text).contains("arguments inferred"), "{text}");
}

/// An ordinary arithmetic function stays on the generic path.
#[test]
fn a_plain_arithmetic_function_is_not_rendered_as_an_app_entry() {
    // mov eax, 42; ret
    let graph = graph("macho", "x86_64", ENTRY, &[("b82a000000", "next"), ("c3", "return")]);
    // The graph is not a startup: the generic text stands.
    let output = run(&graph, &NoCallees);
    let text = output.decompilation.text();
    assert!(!text.contains("extern "), "{text}");
    assert!(text.contains("return"), "{text}");
}

/// A helper named other than `main` (`launchApp`) is not the program
/// entry even when its shape matches the startup.
#[test]
fn a_startup_shaped_helper_is_not_rendered_when_not_named_main() {
    let graph = aarch64_swift_startup();
    let source = Answers {
        defined: Some("launchApp"),
        ..swift_answers()
    };
    let output = run(&graph, &source);
    let text = output.decompilation.text();
    assert!(!text.contains("app.delegate = delegate;"), "{text}");
    assert!(text.contains("objc_"), "{text}");
}
