use super::*;

fn function(insns: &[&str]) -> Run {
    let mut addr = 0x100001000;
    let code = insns
        .iter()
        .map(|raw| {
            let pc = addr;
            addr += raw.len() as u64 / 2;
            (pc, raw.to_string())
        })
        .collect();
    Run {
        // Manual requests stay at v1; snapshot replay needs v2.
        version: protocol::MANUAL_VERSION,
        binary_id: "fixture".into(),
        entry: 0x100001000,
        code: Some(code),
        args: [0; 6],
        buffer: None,
        checkpoint: None,
        snapshot: None,
        steps: 64,
    }
}
#[test]
fn sysv_and_stack() {
    let mut r = function(&["55", "4889e5", "4889f8", "4801f0", "5d", "c3"]);
    r.args = [u64::MAX, 2, 0, 0, 0, 0];
    let t = Provider::default().trace(&r).unwrap();
    assert_eq!(t.stop, "returned");
    assert_eq!(t.last["rax"], "0x1");
    assert_eq!(t.steps.len(), 6);
    assert_eq!(t.steps[0].memory[0].op, "write");
    assert_eq!(t.steps[4].memory[0].op, "read");
    assert_eq!(t.steps[4].memory[0].address, t.steps[0].memory[0].address);
    assert_eq!(t.steps[3].changes["rax"], "0x1");
}
#[test]
fn reuse_does_not_share_memory_or_registers() {
    let mut r = function(&["488b07", "4801f0", "488907", "c3"]);
    let mut p = Provider::default();
    r.buffer = Some((0, vec![0x40]));
    r.args[1] = 2;
    for n in [2, 7] {
        r.args[1] = n;
        let t = p.trace(&r).unwrap();
        assert_eq!(t.stop, "returned");
        assert_eq!(t.steps[0].memory[0].value, "0x40");
        assert_eq!(t.steps[2].memory[0].value, format!("{:#x}", 64 + n));
        assert_eq!(t.steps[2].memory[0].op, "write");
        assert_eq!(t.initial["rax"], "0x0");
        r.code = None;
    }
    r.binary_id = "other-slice".into();
    assert!(p.trace(&r).is_err());
}
#[test]
fn stop_before_unsupported_effects() {
    for (raw, reason) in [
        ("e800000000", "call"),
        ("ffd0", "call"),
        ("0f05", "unsupported"),
        ("f3a4", "unsupported"),
        ("488b07", "fault"),
        ("488907", "fault"),
        ("ffe0", "unsupported"),
    ] {
        let t = Provider::default().trace(&function(&[raw, "c3"])).unwrap();
        assert_eq!(t.stop, reason, "{raw}");
        assert!(t.steps.is_empty());
    }
}
#[test]
fn branch_boundaries_and_limits() {
    let mut r = function(&["ebfe"]);
    r.steps = 13;
    let mut p = Provider::default();
    let t = p.trace(&r).unwrap();
    assert_eq!(t.stop, "limit");
    assert_eq!(t.steps.len(), 13);
    for code in [["eb01", "4889f8"], ["eb7f", "90"]] {
        assert_eq!(p.trace(&function(&code)).unwrap().stop, "external");
    }
    let mut r = function(&["4885ff", "7403", "4889f8", "c3"]);
    assert_eq!(p.trace(&r).unwrap().steps.len(), 3);
    r.args[0] = 17;
    assert_eq!(p.trace(&r).unwrap().last["rax"], "0x11");
}
#[test]
fn checkpoint_restores_observed_bytes_and_arithmetic_flags() {
    let mut r = function(&["488b07", "4883d000", "c3"]);
    r.buffer = Some((0, vec![0; 32]));
    let mut bytes = vec![0; 32];
    bytes[0] = 40;
    r.checkpoint = Some(protocol::Checkpoint {
        pc: r.entry,
        flags: 1,
        data: bytes,
    });
    let mut provider = Provider::default();
    let trace = provider.trace(&r).unwrap();
    assert_eq!(trace.last["rax"], "0x29");
    r.checkpoint.as_mut().unwrap().pc = r.entry + 3;
    assert!(provider.trace(&r).unwrap_err().contains("快照不同"));
    r.checkpoint.as_mut().unwrap().pc = r.entry + 2;
    assert!(provider.trace(&r).is_err());
    r.checkpoint.as_mut().unwrap().pc = r.entry;
    r.checkpoint.as_mut().unwrap().flags = !0;
    assert!(provider.trace(&r).is_err());
}

#[test]
fn spilled_word_byte_test_and_condition_byte_keep_origins() {
    // save an input, clear eax, test the high byte of the saved low word, setne al
    let mut r = function(&["48897c24f8", "31c0", "f64424f904", "0f95c0", "c3"]);
    for (value, result) in [(0x400, "0x1"), (4, "0x0")] {
        r.args[0] = value;
        let trace = Provider::default().trace(&r).unwrap();
        assert_eq!(trace.last["rax"], result);
        let view = trace.path.unwrap();
        assert_eq!(view.unknown, 0);
        assert!(view.statements[0].code.contains("arg1 >> 8"));
    }
}

#[test]
fn alignment_nop_does_not_authorize_a_segment_load() {
    let mut provider = Provider::default();
    let trace = provider
        .trace(&function(&["6666662e0f1f840000000000", "c3"]))
        .unwrap();
    assert_eq!(trace.stop, "returned");
    assert!(trace.steps[0].memory.is_empty());
    assert_eq!(
        provider.trace(&function(&["64488b07", "c3"])).unwrap().stop,
        "unsupported"
    );
}

#[test]
fn private_read_expression_and_store_keep_distinct_evidence() {
    let mut r = function(&["488b07", "4801f0", "488907", "c3"]);
    r.buffer = Some((0, vec![40]));
    r.args[1] = 2;
    let trace = Provider::default().trace(&r).unwrap();
    let p = trace.path.unwrap();
    assert_eq!((p.visited, p.available, p.unknown), (4, 4, 0));
    assert_eq!(
        p.statements.iter().map(|s| s.step).collect::<Vec<_>>(),
        [0, 2, 3]
    );
    assert_eq!(p.statements[0].code, "let read1 = load_u64(buffer + 0x0)");
    assert_eq!(
        p.statements[1].code,
        "store_u64(buffer + 0x0, (read1 + arg2))"
    );
    assert_eq!(p.statements[2].code, "return (read1 + arg2)");
    assert_eq!(p.statements[2].value, "0x2a");
}

#[test]
fn equal_values_do_not_decide_conditional_move_provenance() {
    // mov rax,rdi; test rdx,rdx; cmove rax,rsi; ret
    let mut r = function(&["4889f8", "4885d2", "480f44c6", "c3"]);
    for (condition, expected) in [(0, "return arg2"), (1, "return arg1")] {
        r.args = [7, 7, condition, 0, 0, 0];
        let p = Provider::default().trace(&r).unwrap().path.unwrap();
        assert_eq!(p.branches, 1);
        assert!(p.statements[0].code.contains("arg3"));
        assert_eq!(p.statements[1].code, expected);
    }
}

#[test]
fn path_invalidates_partial_register_and_stack_writes_and_stops_at_limit() {
    // An unknown definition of AL, even one that preserves its concrete value.
    let mut r = function(&["4889f8", "b001", "c3"]);
    r.args[0] = 1;
    let mut provider = Provider::default();
    let p = provider.trace(&r).unwrap().path.unwrap();
    assert!(!p.statements.last().unwrap().derived);
    // Overlapping write to a saved word. Matching bytes are not identity.
    let r = function(&["48897c24f8", "c64424f900", "488b4424f8", "c3"]);
    let p = provider.trace(&r).unwrap().path.unwrap();
    assert_eq!(p.stack_writes, 2);
    assert!(!p.statements.last().unwrap().derived);
    let mut r = function(&["4885ff", "74fb", "c3"]);
    r.steps = 2048;
    let t = provider.trace(&r).unwrap();
    let p = t.path.unwrap();
    assert!(p.truncated && p.statements.len() == 512 && t.steps.len() == 2048);
    assert!(p.statements.iter().all(|s| s.kind != "return"));
}

#[test]
fn malformed_requests_never_run() {
    let mut p = Provider::default();
    let mut r = function(&["90c3"]);
    assert!(p.trace(&r).is_err());
    r = function(&["4889f8", "c3"]);
    r.code.as_mut().unwrap()[1].0 -= 1;
    assert!(p.trace(&r).is_err());
    r = function(&["c3"]);
    r.steps = 2049;
    assert!(p.trace(&r).is_err());
    r.steps = 1;
    r.version = 0;
    assert!(p.trace(&r).is_err());
    r.version = protocol::MANUAL_VERSION;
    r.buffer = Some((6, vec![1]));
    assert!(p.trace(&r).is_err());
}

// --- Snapshot replay (protocol v2) ---

use protocol::{Region, Snapshot};

const NAMES: [&str; 17] = [
    "rdi", "rsi", "rdx", "rcx", "r8", "r9", "rax", "rbx", "rsp", "rbp", "r10", "r11", "r12",
    "r13", "r14", "r15", "rflags",
];
fn regs(pairs: &[(&str, u64)]) -> protocol::Registers {
    let mut all = protocol::Registers::new();
    for name in NAMES {
        all.insert(name.to_string(), "0x0".into());
    }
    for (name, value) in pairs {
        all.insert(name.to_string(), format!("{value:#x}"));
    }
    all
}

fn region(start: u64, size: u64, perm: &str, name: &str, data: &[u8], truncated: bool) -> Region {
    Region {
        start,
        size,
        perm: perm.into(),
        name: name.into(),
        data: data.iter().map(|b| format!("{b:02x}")).collect(),
        truncated,
        code: false,
    }
}

fn snap_request(code: &[&str], snapshot: Snapshot) -> Run {
    let mut r = function(code);
    r.version = VERSION;
    r.steps = 64;
    r.snapshot = Some(snapshot);
    r
}

#[test]
fn snapshot_replays_a_recorded_frame_and_stops_at_return() {
    // mov rax,[rdi]; add rax,rsi; mov [rdi],rax; ret
    let code = ["488b07", "4801f0", "488907", "c3"];
    let entry = 0x100001000u64;
    let mut stack = vec![0u8; 0x100];
    // The caller's return address at rsp points into code outside the
    // function; the next word is unrelated caller data.
    stack[0x80..0x88].copy_from_slice(&0x300001234u64.to_le_bytes());
    stack[0x88..0x90].copy_from_slice(&0xdeadbeefu64.to_le_bytes());
    let snapshot = Snapshot {
        pc: entry,
        registers: regs(&[
            ("rdi", 0x10000),
            ("rsi", 2),
            ("rsp", 0x7fff00000080),
            ("rbp", 0x7fff000000a0),
            ("rflags", 0x246),
        ]),
            slide: 0,
        regions: vec![
            region(0x10000, 0x1000, "rw-", "heap", &{
                let mut d = vec![0u8; 0x1000];
                d[0] = 40;
                d
            }, false),
            region(0x7fff00000000, 0x1000, "rw-", "stack", &stack, false),
            // A recorded code region holds the file bytes.
            Region {
                code: true,
                ..region(0x100001000, 0x1000, "r-x", "__TEXT", &{
                    let mut d = vec![0u8; 0x1000];
                    d[0..10].copy_from_slice(&[
                        0x48, 0x8b, 0x07, 0x48, 0x01, 0xf0, 0x48, 0x89, 0x07, 0xc3,
                    ]);
                    d
                }, false)
            },
        ],
    };
    let trace = Provider::default()
        .trace(&snap_request(&code, snapshot))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    assert_eq!(trace.initial["rdi"], "0x10000");
    assert_eq!(trace.initial["rsp"], "0x7fff00000080");
    assert_eq!(trace.steps.len(), 4);
    // Step-by-step PCs follow the decoded instructions.
    let pcs: Vec<_> = trace.steps.iter().map(|s| s.pc.as_str()).collect();
    assert_eq!(
        pcs,
        ["0x100001000", "0x100001003", "0x100001006", "0x100001009"]
    );
    assert_eq!(trace.steps[0].memory[0].op, "read");
    assert_eq!(trace.steps[0].memory[0].address, "0x10000");
    assert_eq!(trace.steps[0].memory[0].value, "0x28");
    assert_eq!(trace.steps[1].changes["rax"], "0x2a");
    assert_eq!(trace.steps[2].memory[0].op, "write");
    assert_eq!(trace.steps[2].memory[0].address, "0x10000");
    assert_eq!(trace.steps[2].memory[0].value, "0x2a");
    assert_eq!(trace.steps[3].changes["rsp"], "0x7fff00000088");
    assert_eq!(trace.last["rax"], "0x2a");
    assert!(trace.detail.contains("0x300001234"), "{}", trace.detail);
    let outcome = trace.snapshot.unwrap();
    assert_eq!(outcome.code_mismatch, vec![]);
    assert_eq!(outcome.diffs.len(), 1);
    assert_eq!(outcome.diffs[0].address, "0x10000");
    assert_eq!(outcome.diffs[0].before, "28");
    assert_eq!(outcome.diffs[0].after, "2a");
    // The path uses register names and refuses to call rdi an "arg".
    let path = trace.path.unwrap();
    assert!(path.statements.iter().any(|s| s.code.contains("memory[0x10000]")), "{:?}", path.statements);
    assert!(!path.statements.iter().any(|s| s.code.contains("arg1")));
    assert!(path.statements.iter().all(|s| !s.code.contains("buffer")));
}

#[test]
fn snapshot_stops_before_calls_and_unsupported_instructions() {
    let call = ["e800000000", "c3"];
    let snap = |pc: u64| Snapshot {
        pc,
        registers: regs(&[("rsp", 0x7fff00001000)]),
            slide: 0,
        regions: Vec::new(),
    };
    let t = Provider::default()
        .trace(&snap_request(&call, snap(0x100001000)))
        .unwrap();
    assert_eq!(t.stop, "call");
    assert!(t.steps.is_empty());
    let t = Provider::default()
        .trace(&snap_request(&["0f05", "c3"], snap(0x100001000)))
        .unwrap();
    assert_eq!(t.stop, "unsupported");
}

#[test]
fn snapshot_reports_unrecorded_memory_and_refuses_writes_to_it() {
    // mov rax,[rdi]; add rax,rsi; mov [rdi],rax; ret with a one-byte region.
    // The 8-byte value is recorded, but the 8-byte write at 0x10001 crosses
    // bytes the recorder never read.
    let code = ["488b07", "4801f0", "488907", "c3"];
    let mut one = vec![0u8; 1];
    one[0] = 40;
    let t = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10001), ("rsi", 2), ("rsp", 0x7fff00001000)]),
            slide: 0,
            regions: vec![region(0x10000, 0x1000, "rw-", "heap", &one, true)],
        }))
        .unwrap();
    // The 8-byte read started in unrecorded bytes: the page was mapped on
    // demand, reported as a gap; the write at the same address is refused.
    assert_eq!(t.stop, "fault", "{}", t.detail);
    let o = t.snapshot.unwrap();
    assert!(o.gaps.iter().any(|g| g.reason == "truncated"), "{:?}", o.gaps);
    // The recorded byte was not changed and nothing was invented.
    assert_eq!(t.steps.last().unwrap().memory.len(), 0);
    assert_eq!(o.diffs, vec![]);
    // A write inside the recorded prefix is allowed and reported.
    let t = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsi", 2), ("rsp", 0x7fff00000f80)]),
            slide: 0,
            regions: vec![
                region(0x10000, 0x1000, "rw-", "heap", &{
                    let mut d = vec![0u8; 0x1000];
                    d[0] = 40;
                    d
                }, false),
                region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
            ],
        }))
        .unwrap();
    assert_eq!(t.stop, "returned", "{}", t.detail);
    assert_eq!(t.snapshot.unwrap().diffs.len(), 1);
}

#[test]
fn snapshot_code_bytes_come_from_the_file_not_the_recording() {
    // mov rax,rsi; ret. The recorded code region says nop;ret, the file says
    // the real instructions. The file wins and the difference is reported.
    let code = ["4889f0", "c3"];
    let t = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rsi", 5), ("rsp", 0x7fff00000f80)]),
            slide: 0,
            regions: vec![
                Region {
                    code: true,
                    ..region(0x100001000, 0x1000, "r-x", "__TEXT", &{
                        let mut d = vec![0u8; 0x1000];
                        d[0] = 0x90;
                        d[1] = 0xc3;
                        d
                    }, false)
                },
                region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
            ],
        }))
        .unwrap();
    assert_eq!(t.stop, "returned");
    assert_eq!(t.last["rax"], "0x5");
    let o = t.snapshot.unwrap();
    // Recorded code bytes differ from the file from the first byte of the
    // function up to its end: one run of the whole decoded span.
    assert_eq!(o.code_mismatch.len(), 1, "{:?}", o.code_mismatch);
    assert_eq!(o.code_mismatch[0].address, "0x100001000");
    assert_eq!(o.code_mismatch[0].size, 4);
    assert_eq!(o.code_mismatch[0].before, "90c30000");
    assert_eq!(o.code_mismatch[0].after, "4889f0c3");
}

#[test]
fn snapshot_validates_its_input() {
    let code = ["c3"];
    let good = |pc| Snapshot {
        pc,
        registers: regs(&[("rsp", 0x7fff00001000)]),
            slide: 0,
        regions: Vec::new(),
    };
    let mut p = Provider::default();
    // PC outside the decoded function.
    assert!(p.trace(&snap_request(&code, good(0x100001001))).is_err());
    // Missing registers.
    let mut snap = good(0x100001000);
    snap.registers.remove("rsp");
    assert!(p.trace(&snap_request(&code, snap)).is_err());
    // Unknown register name.
    let mut snap = good(0x100001000);
    snap.registers.insert("rip".into(), "0x0".into());
    assert!(p.trace(&snap_request(&code, snap)).is_err());
    // Zero stack pointer.
    let snap = Snapshot {
        pc: 0x100001000,
        registers: regs(&[]),
            slide: 0,
        regions: Vec::new(),
    };
    assert!(p.trace(&snap_request(&code, snap)).is_err());
    // Bad permissions.
    let mut snap = good(0x100001000);
    snap.regions.push(region(0x10000, 0x1000, "xyz", "", &[], false));
    assert!(p.trace(&snap_request(&code, snap)).is_err());
    // Snapshot mode requires v2.
    let mut r = snap_request(&code, good(0x100001000));
    r.version = protocol::MANUAL_VERSION;
    assert!(p.trace(&r).is_err());
    // Manual parameters are rejected alongside a snapshot.
    let mut r = snap_request(&code, good(0x100001000));
    r.buffer = Some((0, vec![1]));
    assert!(p.trace(&r).is_err());
}

#[test]
fn snapshot_reuses_the_decoded_function_across_requests() {
    let code = ["488b07", "4801f0", "488907", "c3"];
    let mut p = Provider::default();
    for add in [2u64, 7] {
        let mut d = vec![0u8; 0x1000];
        d[0] = 40;
        let mut r = snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsi", add), ("rsp", 0x7fff00000f80)]),
            slide: 0,
            regions: vec![
                region(0x10000, 0x1000, "rw-", "heap", &d, false),
                region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
            ],
        });
        if add == 7 {
            r.code = None;
        }
        let t = p.trace(&r).unwrap();
        assert_eq!(t.stop, "returned");
        assert_eq!(t.last["rax"], format!("{:#x}", 40 + add));
    }
}

#[test]
fn snapshot_with_a_slide_runs_in_runtime_addresses_and_reports_file_pcs() {
    // The observer reports file addresses for `pc`/steps but live (slid)
    // addresses for registers and regions. Slide = 0x1000_0000: code runs at
    // 0x110001000, data at 0x10010000, stack at 0x7fff00000000.
    let code = ["488b07", "4801f0", "488907", "c3"];
    let slide = 0x1000_0000u64;
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 40;
    let mut stack = vec![0u8; 0x1000];
    // The return address at rsp holds a caller address outside the function.
    stack[0x80..0x88].copy_from_slice(&0x300001234u64.to_le_bytes());
    let snapshot = Snapshot {
        pc: 0x100001000,
        registers: regs(&[
            ("rdi", 0x10010000),
            ("rsi", 2),
            ("rsp", 0x7fff00000080),
            ("rflags", 0x246),
        ]),
        regions: vec![
            region(0x10010000, 0x1000, "rw-", "heap", &heap, false),
            region(0x7fff00000000, 0x1000, "rw-", "stack", &stack, false),
            Region {
                code: true,
                ..region(0x100001000 + slide, 0x1000 + 0x1000, "r-x", "__TEXT", &{
                    let mut d = vec![0u8; 0x2000];
                    d[0..10].copy_from_slice(&[
                        0x48, 0x8b, 0x07, 0x48, 0x01, 0xf0, 0x48, 0x89, 0x07, 0xc3,
                    ]);
                    d
                }, false)
            },
        ],
        slide,
    };
    let trace = Provider::default()
        .trace(&snap_request(&code, snapshot))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    let pcs: Vec<_> = trace.steps.iter().map(|s| s.pc.as_str()).collect();
    assert_eq!(
        pcs,
        ["0x100001000", "0x100001003", "0x100001006", "0x100001009"]
    );
    // Values stay in the runtime address space, like the recording.
    assert_eq!(trace.initial["rsp"], "0x7fff00000080");
    assert_eq!(trace.steps[0].memory[0].address, "0x10010000");
    assert_eq!(trace.steps[2].memory[0].value, "0x2a");
    assert_eq!(trace.last["rax"], "0x2a");
    assert!(trace.detail.contains("0x300001234"), "{}", trace.detail);
    let o = trace.snapshot.unwrap();
    assert_eq!(o.code_mismatch, vec![]);
    assert_eq!(o.diffs.len(), 1);
    assert_eq!(o.diffs[0].address, "0x10010000");
    assert!(o.regions.iter().all(|r| r.status == "mapped"), "{:?}", o.regions);
}

#[test]
fn snapshot_from_record_converts_an_observer_recording_with_a_slide() {
    // The shape the observer produces: file-address `pc`, live (slid)
    // registers with `rip`, regions with an extra `read` count.
    let code = ["488b07", "4801f0", "488907", "c3"];
    let slide = 0x2000_0000u64;
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 40;
    let mut stack = vec![0u8; 0x1000];
    stack[0x80..0x88].copy_from_slice(&0x300001234u64.to_le_bytes());
    let record = serde_json::json!({
        "state": "recorded",
        "pc": "0x100001000",
        "entry": "0x100001000",
        "registers": {
            "rax": "0x0", "rbx": "0x0", "rcx": "0x0", "rdx": "0x0",
            "rsi": "0x2", "rdi": "0x10010000", "rbp": "0x0", "rsp": "0x7fff00000080",
            "r8": "0x0", "r9": "0x0", "r10": "0x0", "r11": "0x0",
            "r12": "0x0", "r13": "0x0", "r14": "0x0", "r15": "0x0",
            "rip": format!("{:#x}", 0x100001000 + slide),
            "rflags": "0x246"
        },
        "regions": [
            {"start": "0x10010000", "size": 4096, "perm": "rw-", "name": "heap", "read": 4096,
             "data": hex(&heap), "truncated": false},
            {"start": "0x7fff00000000", "size": 4096, "perm": "rw-", "name": "stack", "read": 4096,
             "data": hex(&stack), "truncated": false}
        ]
    });
    let snapshot = Snapshot::from_record(&record).unwrap();
    assert_eq!(snapshot.pc, 0x100001000);
    assert_eq!(snapshot.slide, slide);
    assert_eq!(snapshot.regions.len(), 2);
    let trace = Provider::default()
        .trace(&snap_request(&code, snapshot))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    assert_eq!(
        trace.steps.iter().map(|s| s.pc.as_str()).collect::<Vec<_>>(),
        ["0x100001000", "0x100001003", "0x100001006", "0x100001009"]
    );
    assert_eq!(trace.last["rax"], "0x2a");
    // Without a slide in the recording, slide stays zero.
    let mut flat = record.clone();
    flat["registers"]["rip"] = serde_json::json!("0x100001000");
    assert_eq!(Snapshot::from_record(&flat).unwrap().slide, 0);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn snapshot_can_resume_at_an_interior_instruction() {
    // Stop recorded at `add rax,rsi` (second instruction): the first
    // instruction must not rerun, and `rax` comes from the recorded register.
    let code = ["488b07", "4801f0", "488907", "c3"];
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 40;
    let mut stack = vec![0u8; 0x1000];
    stack[0x80..0x88].copy_from_slice(&0x300001234u64.to_le_bytes());
    let snapshot = Snapshot {
        pc: 0x100001003,
        registers: regs(&[
            ("rdi", 0x10000),
            ("rsi", 5),
            ("rax", 40),
            ("rsp", 0x7fff00000080),
        ]),
        regions: vec![
            region(0x10000, 0x1000, "rw-", "heap", &heap, false),
            region(0x7fff00000000, 0x1000, "rw-", "stack", &stack, false),
        ],
        slide: 0,
    };
    let trace = Provider::default()
        .trace(&snap_request(&code, snapshot))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    assert_eq!(trace.steps[0].pc, "0x100001003");
    assert_eq!(trace.steps.len(), 3);
    assert_eq!(trace.steps[0].changes["rax"], "0x2d");
    assert_eq!(trace.last["rax"], "0x2d");
    assert_eq!(trace.snapshot.unwrap().diffs[0].after, "2d");
}

#[test]
fn snapshot_skips_huge_unrecorded_regions_and_lazy_maps_only_on_access() {
    // Many readable regions the recorder skipped for budget: data is empty
    // with truncated:true. They must not be mapped up front (a real process
    // has gigabytes of them); an access maps just that page and says so.
    let code = ["488b07", "c3"];
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 7;
    let mut regions = vec![
        region(0x10000, 0x1000, "rw-", "heap", &heap, false),
        region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
    ];
    for k in 0..32u64 {
        regions.push(region(
            0x1_0000_0000 + k * 0x8000_0000,
            0x8000_0000,
            "r--",
            "skipped",
            &[],
            true,
        ));
    }
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsp", 0x7fff00000f80)]),
            regions,
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    let o = trace.snapshot.unwrap();
    // Skipped regions are listed as partial with nothing restored, mapped
    // without pages; their unread range is a gap.
    let skipped: Vec<_> = o.regions.iter().filter(|r| r.name == "skipped").collect();
    assert_eq!(skipped.len(), 32);
    assert!(skipped.iter().all(|r| r.status == "partial" && r.restored == 0));
    // No "conflict" from untouched big regions, and no page error.
    assert!(!o.gaps.iter().any(|g| g.reason == "conflict"), "{:?}", o.gaps);
    assert_eq!(o.diffs.len(), 0);

    // A read from one skipped region maps one page, reports it, and faults
    // when the instruction needs a second page on the same read.
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x1_0000_0000), ("rsp", 0x7fff00000f80)]),
            regions: vec![
                region(0x1_0000_0000, 0x8000_0000, "r--", "skipped", &[], true),
                region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
            ],
            slide: 0,
        }))
        .unwrap();
    // Reading 8 bytes at the region start: one page mapped (zero bytes),
    // gap reported, instruction completes.
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    let o = trace.snapshot.unwrap();
    assert!(
        o.gaps.iter().any(|g| g.reason == "truncated" && g.start == "0x100000000"),
        "{:?}",
        o.gaps
    );
}

#[test]
fn snapshot_refuses_writes_to_read_only_recorded_regions() {
    // mov rax,[rdi]; mov [rsi],rax; ret where rsi is a recorded r-- region.
    let code = ["488b07", "488906", "c3"];
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 9;
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsi", 0x20000), ("rsp", 0x7fff00000f80)]),
            regions: vec![
                region(0x10000, 0x1000, "rw-", "heap", &heap, false),
                region(0x20000, 0x1000, "r--", "rodata", &[0xaa; 0x1000], false),
                region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
            ],
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "fault", "{}", trace.detail);
    assert!(trace.detail.contains("0x20000"), "{}", trace.detail);
    // The refused write did not change memory and is not reported as done.
    let o = trace.snapshot.unwrap();
    assert!(
        o.gaps.iter().any(|g| g.reason == "read-only" && g.start == "0x20000"),
        "{:?}",
        o.gaps
    );
    assert_eq!(o.diffs.len(), 0);
    // The refused step is kept as an observed fault step with no register
    // change; the register state stays what the first instruction produced.
    let last = trace.steps.last().unwrap();
    assert!(last.changes.is_empty());
    assert_eq!(trace.last["rax"], "0x9");
    assert_eq!(trace.steps.len(), 2);
}

#[test]
fn snapshot_large_regions_with_a_recorded_prefix_count_only_the_prefix() {
    // The recorder keeps at most 32 MiB, often leaving huge regions with
    // only their first pages recorded. Those pages (not the region sizes)
    // count against the page budget.
    let code = ["488b07", "488907", "c3"];
    let regs_v = regs(&[("rdi", 0x10000), ("rsp", 0x7fff00000f80)]);
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 0x11;
    // One 1 GiB region with a 4 KiB recorded prefix: 1 page, rest is gap.
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs_v,
            regions: vec![
                region(0x10000, 0x4000_0000, "rw-", "huge-prefix", &heap, true),
                region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false),
            ],
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    let o = trace.snapshot.unwrap();
    let huge = o.regions.iter().find(|r| r.name == "huge-prefix").unwrap();
    assert_eq!(huge.status, "partial");
    assert_eq!(huge.restored, 4096);
    assert!(o.gaps.iter().any(|g| g.reason == "truncated" && g.start == "0x11000"), "{:?}", o.gaps);
    // 32 MiB across 8 regions of 1 GiB each (the recorder's full budget):
    // 8192 recorded pages, well under the 16384 page budget.
    let mut regions = vec![region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false)];
    let prefix = "00".repeat(4 * 1024 * 1024);
    for k in 0..8u64 {
        regions.push(Region {
            start: 0x2_0000_0000 + k * 0x4000_0000,
            size: 0x4000_0000,
            perm: "rw-".into(),
            name: format!("part{k}"),
            data: prefix.clone(),
            truncated: true,
            code: false,
        });
    }
    regions.push(region(0x10000, 0x1000, "rw-", "heap", &{
        let mut d = vec![0u8; 0x1000];
        d[0] = 1;
        d
    }, false));
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsp", 0x7fff00000f80)]),
            regions,
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    let o = trace.snapshot.unwrap();
    assert_eq!(o.regions.iter().filter(|r| r.status == "partial").count(), 8);
    assert!(o.diffs.iter().all(|d| d.address == "0x10000"), "{:?}", &o.diffs[..1.min(o.diffs.len())]);
}

#[test]
fn snapshot_budget_split_over_many_small_regions_stays_bounded() {
    // The recorder's 32 MiB budget spread over 64 separate 512 KiB regions
    // (each with a different name/permutation of writable bits): 64 mapping
    // runs, 8192 pages in all.
    let code = ["488b07", "488907", "c3"];
    let prefix = "00".repeat(512 * 1024);
    let mut regions = vec![region(0x7fff00000000, 0x1000, "rw-", "stack", &[0u8; 0x1000], false)];
    for k in 0..64u64 {
        regions.push(Region {
            start: 0x2_0000_0000 + k * 0x0010_0000,
            size: 0x0010_0000,
            perm: if k % 2 == 0 { "rw-" } else { "r--" }.into(),
            name: format!("r{k}"),
            data: prefix.clone(),
            truncated: false,
            code: false,
        });
    }
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 3;
    regions.push(region(0x10000, 0x1000, "rw-", "heap", &heap, false));
    let started = std::time::Instant::now();
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsp", 0x7fff00000f80)]),
            regions,
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    assert_eq!(trace.last["rax"], "0x3");
    assert!(started.elapsed().as_secs() < 10, "took {:?}", started.elapsed());
}

#[test]
fn snapshot_return_pops_the_word_at_rsp_including_at_a_page_start() {
    // x86_64 `ret` reads the return address from the CURRENT rsp and then
    // adds 8. Put rsp exactly at a mapped page boundary so reading at rsp
    // touches the page start, and the word after the slot is not mistaken
    // for the return address.
    let code = ["488b07", "c3"];
    let mut heap = vec![0u8; 0x1000];
    heap[0] = 0x55;
    // Stack: one page at 0x7fff00001000. rsp = its first byte; return
    // address there = 0x400001000 (outside), and rsp - 8 belongs to the
    // previous unmapped page, whose bytes are 0x00.
    let mut stack = vec![0u8; 0x1000];
    stack[0..8].copy_from_slice(&0x400001000u64.to_le_bytes());
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsp", 0x7fff00001000)]),
            regions: vec![
                region(0x10000, 0x1000, "rw-", "heap", &heap, false),
                region(0x7fff00001000, 0x1000, "rw-", "stack", &stack, false),
            ],
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    assert!(trace.detail.contains("0x400001000"), "{}", trace.detail);
    let ret_step = trace.steps.last().unwrap();
    assert_eq!(ret_step.pc, "0x100001003");
    assert_eq!(ret_step.next, "0x400001000");
    assert_eq!(ret_step.memory.len(), 1);
    assert_eq!(ret_step.memory[0].address, "0x7fff00001000");
    assert_eq!(ret_step.memory[0].value, "0x400001000");
    assert_eq!(trace.last["rsp"], "0x7fff00001008");
    assert_eq!(trace.last["rax"], "0x55");
    // The word below rsp was never read and the return slot did not come
    // from rsp - 8.
    assert!(!trace.steps.iter().any(|st| st.memory.iter().any(|m| m.address == "0x7fff00000ff8")));

    // rsp at the last word of a page: the 8-byte slot crosses into the next
    // recorded page, which is mapped.
    let mut stack = vec![0u8; 0x2000];
    stack[0xff8..0x1000].copy_from_slice(&0x400002000u64.to_le_bytes());
    let trace = Provider::default()
        .trace(&snap_request(&code, Snapshot {
            pc: 0x100001000,
            registers: regs(&[("rdi", 0x10000), ("rsp", 0x7fff00001ff8)]),
            regions: vec![
                region(0x10000, 0x1000, "rw-", "heap", &heap, false),
                region(0x7fff00001000, 0x2000, "rw-", "stack", &stack, false),
            ],
            slide: 0,
        }))
        .unwrap();
    assert_eq!(trace.stop, "returned", "{}", trace.detail);
    assert!(trace.detail.contains("0x400002000"), "{}", trace.detail);
    assert_eq!(trace.last["rsp"], "0x7fff00002000");
}
