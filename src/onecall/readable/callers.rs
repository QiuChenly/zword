//! Additional observations from already indexed direct callers. Never start
//! discovery or infer a callee's prototype from a subset of its callers.
use super::*;
use crate::{
    analysis::{AnalysisStatus, Limits, analyze_function},
    decompile::hir::{ArgLoc, Op, Target},
    function_index::FunctionIndex,
    quick_refs::RefKind,
};

pub(super) fn attach(
    session: &Session<'_>,
    index: &FunctionIndex,
    p: &Provenance,
    view: &mut Value,
) {
    // Avoid opening large reference indexes on the interactive path.
    if index.len() > 32_768 || index.unchecked_backing || session.out_of_budget() {
        return;
    }
    let Some(abi) = p.summary.as_ref().and_then(|s| s.convention) else {
        return;
    };
    let Some(end) = p.entry.checked_add(1) else {
        return;
    };
    let Ok(Some(refs)) = session.stored_references(index) else {
        return;
    };
    let range = refs.range(p.entry, end);
    if range.len() > 32 {
        return;
    }
    let mut checked = 0;
    for row in range
        .map(|i| refs.row(i))
        .filter(|r| r.kind == RefKind::Call)
        .take(4)
    {
        if session.out_of_budget() {
            break;
        }
        let Some(i) = row
            .function
            .map(|v| v as usize)
            .filter(|&i| i < index.len())
        else {
            continue;
        };
        let caller = index.function(i);
        if caller.address == p.entry
            || caller.address > row.source
            || row.source >= caller.end
            || row.source - caller.address > 512
        {
            continue;
        }
        let Ok(Ok((_, image))) = session.image() else {
            break;
        };
        if image.info.format != "macho"
            || image.info.architecture != index.header.architecture
            || image.is_dyld_cache_image()
        {
            break;
        }
        let Ok(graph) = analyze_function(
            image,
            caller.address,
            Limits {
                max_blocks: 12,
                max_instructions: 96,
            },
        ) else {
            continue;
        };
        if graph.status != AnalysisStatus::Complete || graph.exception_cleanup.is_some() {
            continue;
        }
        let ir = ir::lift_function_for_schema(&graph, p.source_schema_version);
        if observe(&ir, p.entry, row.source, abi, view) {
            checked += 1;
        }
    }
    if checked > 0 {
        view["caller_evidence"] = json!({"checked_sites": checked, "scope": "indexed direct calls only",
            "note": "These are observed assignments at selected call sites. Unseen callers, aliases and argument counts remain unknown."});
    }
}

fn observe(ir: &FunctionIr, target: u64, at: u64, abi: CallConvention, view: &mut Value) -> bool {
    let Some(params) = view["parameters"].as_array_mut() else {
        return false;
    };
    let Ok(build) = ssa_build::build(
        ir,
        &ssa_build::BuildOptions {
            call_results: true,
            ..Default::default()
        },
    ) else {
        return false;
    };
    let mut f = build.function;
    if simplify::run(&mut f, &Default::default()).limit.is_some() {
        return false;
    }
    let mut observed = false;
    for (id, v) in f.values.iter().enumerate() {
        let Op::Call(site) = &v.op else { continue };
        if site.convention != Some(abi)
            || site.target != (Target::Direct { address: target })
            || evidence::origin(&f, id as u32) != Some(at)
        {
            continue;
        }
        for arg in &site.args {
            // Do not promote a surviving register to a forwarded argument.
            if !arg.written || arg.spare {
                continue;
            }
            let ArgLoc::Register(reg) = arg.loc;
            let Some(param) = params
                .iter_mut()
                .find(|param| param["register"].as_str().is_some_and(|r| f.var_is(reg, r)))
            else {
                continue;
            };
            let value = f.value(arg.value);
            if value.tainted {
                continue;
            }
            let mut row = json!({"function": hex(ir.entry), "site": hex(at), "bits": value.bits});
            match value.op {
                Op::Const(c) => row["constant"] = json!(format!("{:#x}", c.get())),
                Op::LiveIn(var) => {
                    let Some(slot) = calls::argument_registers(abi)
                        .iter()
                        .position(|r| f.var_is(var, r))
                    else {
                        continue;
                    };
                    row["caller_abi_slot"] = json!(slot);
                }
                Op::Load { .. } => row["load"] = json!(evidence::origin(&f, arg.value).map(hex)),
                _ => continue,
            }
            if param.get("callers").is_none() {
                param["callers"] = json!([]);
            }
            if let Some(rows) = param["callers"].as_array_mut() {
                rows.push(row);
                observed = true;
            }
        }
    }
    observed
}

#[test]
fn direct_caller_value_needs_matching_site_target_and_write() {
    // mov rdi,rsi ; mov esi,5 ; call target ; ret
    let output = super::tests::x64(&[0x48, 0x89, 0xf7, 0xbe, 5, 0, 0, 0, 0xe8, 0, 1, 0, 0, 0xc3]);
    let mut view = json!({"parameters":[{"register":"rdi"},{"register":"rsi"},{"register":"rdx"}]});
    let abi = CallConvention::SysvAmd64;
    assert!(!observe(&output.ir, 0x210e, 0x2008, abi, &mut view));
    assert!(!observe(&output.ir, 0x210d, 0x2007, abi, &mut view));
    assert!(
        observe(&output.ir, 0x210d, 0x2008, abi, &mut view),
        "{view:#}"
    );
    assert_eq!(view["parameters"][0]["callers"][0]["caller_abi_slot"], 1);
    assert_eq!(view["parameters"][1]["callers"][0]["constant"], "0x5");
    assert!(view["parameters"][2].get("callers").is_none());
}
