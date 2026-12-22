//! Handwritten bridge and super-send examples. Lift the instructions through
//! the normal Mach-O path so that register slices, paired writes, flags and
//! ABI call summaries are the same as in a recovered method.
use super::*;
use crate::{
    analysis::{
        AnalysisStatus, Block, BoundaryConfidence, FunctionGraph, InstructionRecord, Limits,
        RecordBytes,
    },
    ir::lift_function,
};

const X86_FORWARD: &[&str] = &[
    "4155",       // push r13
    "4989fd",     // mov r13, rdi
    "e800010000", // call next + 0x100
    "415d",       // pop r13
    "c3",
];
const ARM_FORWARD: &[&str] = &[
    "f47bbfa9", // stp x20, x30, [sp, #-16]!
    "f40300aa", // mov x20, x0
    "40000094", // bl pc + 0x100
    "f47bc1a8", // ldp x20, x30, [sp], #16
    "c0035fd6",
];
const X86_SUPER: &[&str] = &[
    "55",
    "4889e5",
    "4883ec10",   // push rbp, mov rbp, rsp, sub rsp, 16
    "4c89ef",     // mov rdi, r13
    "e800010000", // call type query
    "4c892c24",
    "4889442408", // receiver and class at [rsp], [rsp+8]
    "4889e7",
    "488b3500030000", // mov rdi, rsp, mov rsi, [rip + 0x300]
    "e800020000",     // call super send
    "4883c410",
    "5d",
    "c3",
];
const ARM_SUPER: &[&str] = &[
    "fd7bbea9", // stp x29, x30, [sp, #-32]!
    "e00314aa", // mov x0, x20
    "40000094", // bl type query
    "f40301a9", // stp x20, x0, [sp, #16]
    "e0430091", // add x0, sp, #16
    "01180058", // ldr x1, pc + 0x300
    "80000094", // bl super send
    "fd7bc2a8", // ldp x29, x30, [sp], #32
    "c0035fd6",
];

fn lift(intel: bool, code: &[&str]) -> FunctionIr {
    let entry = 0x1000;
    let mut pc = entry;
    let mut instructions = Vec::new();
    for &hex in code {
        let address = pc;
        let size = (hex.len() / 2) as u32;
        pc += u64::from(size);
        let flow = match hex {
            "c3" | "c0035fd6" | "a0035fd6" => "return",
            "e800010000" | "e800020000" | "40000094" | "80000094" => "call",
            _ => "next",
        };
        instructions.push(InstructionRecord {
            address,
            size,
            bytes: RecordBytes::from_hex(hex).unwrap(),
            text: String::new(),
            flow: flow.into(),
            successors: (flow != "return").then_some(pc).into_iter().collect(),
            thumb_it: None,
            jump_table: None,
            go_call: None,
            pe_import: None,
            xbe_kernel_import: None,
        });
    }
    lift_function(&FunctionGraph {
        schema_version: 4,
        stage: "reachable_disassembly".into(),
        format: "macho".into(),
        architecture: if intel { "x86_64" } else { "aarch64" }.into(),
        arm_mode: None,
        entry,
        limits: Limits {
            max_blocks: 1,
            max_instructions: 64,
        },
        status: AnalysisStatus::Complete,
        boundary_confidence: BoundaryConfidence::Unknown,
        instruction_count: instructions.len(),
        blocks: vec![Block {
            start: entry,
            instructions,
            successors: Default::default(),
        }],
        exception_cleanup: None,
        call_targets: Vec::new(),
        warnings: Vec::new(),
    })
}

fn message<'a>(
    ir: &FunctionIr,
    intel: bool,
    slots: &'a BTreeMap<u64, String>,
) -> Option<Message<'a>> {
    let query = if intel { 0x1110 } else { 0x1108 };
    // Inserting instructions ahead of the selector load shifts the PC of
    // the following relative call by the same amount.
    let send = ir.blocks[0]
        .instructions
        .iter()
        .rev()
        .nth(if intel { 3 } else { 2 })?
        .address
        + if intel { 0x205 } else { 0x200 };
    super_message(
        ir,
        intel,
        |target| {
            if target == query {
                Some("_swift_getObjectType")
            } else if target == send {
                Some("_objc_msgSendSuper2")
            } else {
                None
            }
        },
        slots,
    )
}

#[test]
fn both_abis_forward_the_receiver_and_return_the_super_result() {
    for (intel, code, target, site, body, slot, query, send) in [
        (
            true,
            X86_FORWARD,
            0x110a,
            0x1005,
            X86_SUPER,
            0x1323,
            0x100b,
            0x1023,
        ),
        (
            false,
            ARM_FORWARD,
            0x1108,
            0x1008,
            ARM_SUPER,
            0x1314,
            0x1008,
            0x1018,
        ),
    ] {
        let forward = lift(intel, code);
        assert_eq!(
            forwarded(&forward, intel),
            Some((target, site)),
            "{forward:#?}"
        );
        let ir = lift(intel, body);
        let slots = BTreeMap::from([(slot, "init".into())]);
        let msg = message(&ir, intel, &slots).unwrap_or_else(|| panic!("{ir:#?}"));
        assert_eq!(
            (msg.type_query, msg.send, msg.selector_slot, msg.selector),
            (query, send, slot, "init")
        );
        assert!(message(&ir, intel, &BTreeMap::new()).is_none());
        assert!(
            message(
                &ir,
                intel,
                &BTreeMap::from([(slot, "initWithValue:".into())])
            )
            .is_none()
        );
    }
}

fn with_frame_edits(intel: bool, edits: &[&str]) -> bool {
    let (base, position, slot) = if intel {
        (X86_SUPER, 7, 0x1323)
    } else {
        (ARM_SUPER, 4, 0x1314)
    };
    let mut body = base.to_vec();
    body.splice(position..position, edits.iter().copied());
    let delta: u64 = edits.iter().map(|s| (s.len() / 2) as u64).sum();
    let slots = BTreeMap::from([(slot + delta, "init".into())]);
    message(&lift(intel, &body), intel, &slots).is_some()
}

#[test]
fn frame_words_must_remain_whole_live_and_in_order() {
    // Whole-word stores of the same value are valid even through a second
    // write. These controls also check the shifted selector and call PCs.
    assert!(with_frame_edits(true, &["4c892c24"]));
    assert!(with_frame_edits(false, &["f40301a9"]));
    for edit in [
        "89442404",       // mov dword [rsp+4], eax
        "4889442404",     // unaligned qword spanning both fields
        "4c896c2408",     // replace class with receiver
        "48894424f8",     // below the live frame
        "4889442418",     // overwrite the caller's return address
        "488b1500010000", // extra global load before the selector
    ] {
        assert!(!with_frame_edits(true, &[edit]), "{edit}");
    }
    for edit in [
        "e01700b9", // str w0, [sp, #20]
        "f4030229", // stp w20, w0, [sp, #16]
        "e00b00f9", // replace receiver with class
        "f40302a9", // pair starts outside the frame
        "09180058", // extra literal load before the selector
    ] {
        assert!(!with_frame_edits(false, &[edit]), "{edit}");
    }
    // Reallocating a popped frame alone must not bring its values back.
    assert!(!with_frame_edits(true, &["4883c410", "4883ec10"]));
    assert!(with_frame_edits(
        true,
        &["4883c410", "4883ec10", "4c892c24", "4889442408"]
    ));
}

#[test]
fn forwarding_requires_the_entry_receiver_and_one_direct_call() {
    for (intel, code, wrong) in [
        (true, X86_FORWARD, "4989f5"),
        (false, ARM_FORWARD, "f40301aa"),
    ] {
        let mut other = code.to_vec();
        other[1] = wrong; // second argument instead of self
        assert!(forwarded(&lift(intel, &other), intel).is_none());
        let mut twice = code.to_vec();
        twice.insert(3, code[2]);
        assert!(forwarded(&lift(intel, &twice), intel).is_none());
        let original = lift(intel, code);
        let mut wrong_abi = original.clone();
        let Effect::AbiCall { convention, .. } =
            &mut wrong_abi.blocks[0].instructions[2].effects[0]
        else {
            panic!()
        };
        *convention = CallConvention::MicrosoftX64;
        assert!(forwarded(&wrong_abi, intel).is_none());
        let mut bare = original.clone();
        bare.blocks[0].instructions[2].effects = vec![Effect::Call {
            target: ControlTarget::Direct { address: 0x2000 },
        }];
        assert!(forwarded(&bare, intel).is_none());
        let mut local = original.clone();
        let Effect::AbiCall { target, .. } = &mut local.blocks[0].instructions[2].effects[0] else {
            panic!()
        };
        *target = ControlTarget::Direct {
            address: local.entry,
        };
        assert!(forwarded(&local, intel).is_none());
        let mut mixed = original;
        mixed.blocks[0].instructions[2].effects.push(Effect::Nop);
        assert!(forwarded(&mixed, intel).is_none());
    }
}

#[test]
fn super_send_needs_the_same_receiver_at_both_sites() {
    for (intel, base, index, wrong, slot) in [
        (true, X86_SUPER, 3, "4889f7", 0x1323),    // rdi from rsi
        (true, X86_SUPER, 5, "48890424", 0x1323),  // class in both words
        (false, ARM_SUPER, 1, "e00315aa", 0x1314), // x0 from x21
        (false, ARM_SUPER, 3, "f50301a9", 0x1314), // x21 in receiver slot
        (false, ARM_SUPER, 4, "e0230091", 0x1314), // point one word before receiver
    ] {
        let mut body = base.to_vec();
        body[index] = wrong;
        let slots = BTreeMap::from([(slot, "init".into())]);
        assert!(
            message(&lift(intel, &body), intel, &slots).is_none(),
            "{wrong}"
        );
    }
}

#[test]
fn require_the_unmodified_result_and_architectural_return_target() {
    for (intel, code, overwrite) in [
        (true, X86_FORWARD, "4889f8"),    // mov rax, rdi
        (true, X86_FORWARD, "89c0"),      // truncate to eax
        (false, ARM_FORWARD, "e00314aa"), // mov x0, x20
        (false, ARM_FORWARD, "e003002a"), // truncate to w0
        (false, ARM_FORWARD, "fe0300aa"), // overwrite restored link
    ] {
        let mut body = code.to_vec();
        body.insert(4, overwrite);
        assert!(
            forwarded(&lift(intel, &body), intel).is_none(),
            "{overwrite}"
        );
    }
    let mut wrong = ARM_FORWARD.to_vec();
    wrong[4] = "a0035fd6"; // ret x29
    assert!(forwarded(&lift(false, &wrong), false).is_none());
    let mut lost = ARM_FORWARD.to_vec();
    lost[3] = "ff430091"; // add sp, sp, #16 without restoring the link
    assert!(forwarded(&lift(false, &lost), false).is_none());
    let mut after = lift(true, X86_FORWARD);
    let extra = after.blocks[0].instructions[1].effects[0].clone();
    after.blocks[0].instructions[4].effects.push(extra);
    assert!(forwarded(&after, true).is_none());
}

#[test]
fn reject_unaccounted_effects_and_gaps_even_with_a_valid_call() {
    for (intel, base, store, load, global, clobber) in [
        (
            true,
            X86_FORWARD,
            "488907",
            "488b17",
            "488b1500010000",
            "4889fb",
        ),
        (
            false,
            ARM_FORWARD,
            "800200f9",
            "890240f9",
            "09180058",
            "f30300aa",
        ),
    ] {
        // In addition to accesses through self, reject unused absolute loads
        // and changes to preserved registers (rbx / x19).
        for effect in [store, load, global, clobber] {
            let mut body = base.to_vec();
            body.insert(2, effect);
            assert!(forwarded(&lift(intel, &body), intel).is_none(), "{effect}");
        }
        let mut ir = lift(intel, base);
        ir.blocks[0].instructions[1].status = LiftStatus::Partial;
        assert!(forwarded(&ir, intel).is_none());
        let mut ir = lift(intel, base);
        ir.blocks[0].instructions[1].address += 1;
        assert!(forwarded(&ir, intel).is_none());
        let mut ir = lift(intel, base);
        ir.blocks[0].instructions[1].effects.push(Effect::Opaque {
            reason: "unmodeled write".into(),
        });
        assert!(forwarded(&ir, intel).is_none());
    }
}
