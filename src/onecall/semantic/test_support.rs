//! Small hand-assembled examples through the production Mach-O lifter.
use crate::{
    analysis::{
        AnalysisStatus, Block, BoundaryConfidence, FunctionGraph, InstructionRecord, Limits,
        RecordBytes,
    },
    ir::{FunctionIr, lift_function},
};

pub(super) fn lift(intel: bool, code: &[&str]) -> FunctionIr {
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
