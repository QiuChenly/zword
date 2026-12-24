use super::*;
use crate::decompile::{library_types::TypeConflict, pipeline};

pub(super) fn x64(bytes: &[u8]) -> Output {
    let mut graph = crate::analysis::test_x64_graph(bytes, 0x2000, 0x2000);
    graph.format = "macho".into();
    pipeline::run(&graph, &pipeline::Context::current())
}

fn read(output: &Output) -> Value {
    let native = &output.decompilation;
    let view = render(
        &native.lines,
        &output.ir,
        output.provenance.as_deref().unwrap(),
        native.library_types.as_ref(),
        262144,
    )
    .expect("view");
    assert_eq!(
        view["text"].as_str().unwrap().lines().count(),
        native.lines.len()
    );
    view
}

#[test]
fn nested_store_preserves_both_indirections_and_the_store_width() {
    // mov rcx,[rdi] ; mov [rcx],esi ; ret (no implicit result in rax)
    let output = x64(&[0x48, 0x8b, 0x0f, 0x89, 0x31, 0xc3]);
    let native = output.decompilation.text();
    let view = read(&output);
    let text = view["text"].as_str().unwrap();
    assert!(
        text.contains("uint32_t **outputSlot") && text.contains("**outputSlot = "),
        "{view:#}"
    );
    assert_eq!(view["parameters"][0]["accesses"][1]["via_load"], "0x2000");
    assert_eq!(view["parameters"][0]["accesses"][1]["address"], "0x2003");
    assert_eq!(view["parameters"][1]["name"], "storedValue");
    assert_eq!(view["parameters"][1]["stored_values"][0]["write_bits"], 32);
    assert_eq!(output.decompilation.text(), native);
    assert!(native.contains("*(uint32_t*)(*(uint64_t*)rdi)"));
}

#[test]
fn explicit_word_load_needs_the_same_origins_and_no_other_uses() {
    let mut output = x64(&[0x48, 0x8b, 0x0f, 0x89, 0x31, 0xc3]);
    // The single read already has a cast and no declaration evidence.
    // Retain its provenance while testing a disagreeing inner width.
    output.decompilation.library_types = None;
    let view = read(&output);
    assert!(
        view["text"]
            .as_str()
            .unwrap()
            .contains("uint32_t **outputSlot"),
        "{view:#}"
    );
    assert!(view["text"].as_str().unwrap().contains("**outputSlot ="));
    for line in &mut output.decompilation.lines {
        line.text = line.text.replace("*(uint64_t*)rdi", "*(uint32_t*)rdi");
    }
    assert!(read(&output)["parameters"][0].get("display_type").is_none());
}

#[test]
fn two_widths_and_direct_word_reads_do_not_promote_a_pointer() {
    // mov rax,[rdi] ; mov [rax],esi ; mov rax,[rdi] ; mov [rax],dl ; ret
    let output = x64(&[
        0x48, 0x8b, 0x07, 0x89, 0x30, 0x48, 0x8b, 0x07, 0x88, 0x10, 0xc3,
    ]);
    let view = read(&output);
    assert!(
        view["parameters"][0].get("display_type").is_none(),
        "{view:#}"
    );
    let text = view["text"].as_str().unwrap();
    assert!(
        text.contains("uint32_t*") && text.contains("uint8_t*"),
        "{view:#}"
    );
    // mov rax,[rdi] ; mov [rax],esi ; mov rax,[rdi] ; ret
    let view = read(&x64(&[
        0x48, 0x8b, 0x07, 0x89, 0x30, 0x48, 0x8b, 0x07, 0xc3,
    ]));
    assert!(
        view["parameters"][0].get("display_type").is_none(),
        "{view:#}"
    );
}

#[test]
fn pointer_needs_matching_origins_and_uncontested_inferred_type() {
    let mut output = x64(&[0x48, 0x8b, 0x0f, 0x89, 0x31, 0xc3]);
    let mut damaged = output.clone();
    for line in &mut damaged.decompilation.lines {
        for t in &mut line.tokens {
            if t.kind == TokenKind::Operator {
                t.origin = 0;
            }
        }
    }
    assert!(
        read(&damaged)["parameters"][0]
            .get("display_type")
            .is_none()
    );
    output
        .decompilation
        .library_types
        .as_mut()
        .unwrap()
        .conflicts
        .push(TypeConflict {
            name: "rdi".into(),
            types: vec!["void *".into(), "uint64_t *".into()],
            via: vec![],
        });
    let view = read(&output);
    assert!(view["parameters"][0].get("type_conflict").is_some());
    assert!(view["parameters"][0].get("display_type").is_none());
    assert!(view["text"].as_str().unwrap().contains("uint64_t arg1"));
    assert!(view["text"].as_str().unwrap().contains("*(uint64_t*)arg1"));
}

#[test]
fn offsets_are_per_object_and_do_not_invent_fields() {
    // mov eax,[rdi+4] ; add eax,[rsi+8] ; mov [rdi+12],eax ; ret
    let view = read(&x64(&[
        0x8b, 0x47, 0x04, 0x03, 0x46, 0x08, 0x89, 0x47, 0x0c, 0xc3,
    ]));
    let a = &view["parameters"][0]["accesses"];
    let b = &view["parameters"][1]["accesses"];
    assert_eq!(a.as_array().unwrap().len(), 2, "{view:#}");
    assert_eq!(a[0]["offset"], 4);
    assert_eq!(a[1]["offset"], 12);
    assert_eq!(a[1]["operation"], "write");
    assert_eq!(b[0]["offset"], 8);
    assert_eq!(b.as_array().unwrap().len(), 1);
}

#[test]
fn forwarded_name_needs_both_prototype_and_exact_argument_slot() {
    use crate::decompile::{callees, protos};
    struct Direct;
    impl calls::CalleeSource for Direct {
        fn name(&self, address: u64) -> Option<String> {
            (address == 0x2105).then(|| "memcpy".to_owned())
        }
        fn prototype(&self, callee: &calls::Callee<'_>) -> Option<calls::Prototype> {
            let calls::Callee::Address(0x2105) = *callee else {
                return None;
            };
            let row = protos::lookup(protos::Family::Posix, None, "memcpy")?;
            callees::convert(row.prototype, "macho", "x86_64")
        }
    }
    let mut graph = crate::analysis::test_x64_graph(&[0xe8, 0, 1, 0, 0, 0xc3], 0x2000, 0x2000);
    graph.format = "macho".into();
    let output = pipeline::run_with(&graph, &pipeline::Context::current(), &Direct);
    let view = read(&output);
    let row = protos::lookup(protos::Family::Posix, None, "memcpy")
        .unwrap()
        .prototype;
    for (i, param) in row.params().enumerate().take(2) {
        let p = &view["parameters"][i];
        assert_eq!(p["calls"][0]["use"], "forwarded", "{view:#}");
        assert_eq!(p["calls"][0]["abi_slot"], i);
        assert_eq!(p["name"], param.name.unwrap(), "{view:#}");
    }
    let mut changed = output.clone();
    let call = changed
        .decompilation
        .lines
        .iter_mut()
        .find(|l| !l.call_sites.is_empty())
        .unwrap();
    call.tokens.retain(|t| t.kind != TokenKind::Param);
    let damaged = read(&changed);
    assert_eq!(damaged["parameters"][0]["calls"][0]["use"], "live_at_call");
}

#[test]
fn unknown_call_keeps_effects_and_never_proves_forwarding() {
    // push rbx ; mov rbx,rdi ; call opaque ; test eax,eax ; js done ; mov [rbx],eax ; done: pop rbx ; ret
    let view = read(&x64(&[
        0x53, 0x48, 0x89, 0xfb, 0xe8, 0x00, 0x01, 0x00, 0x00, 0x85, 0xc0, 0x78, 0x02, 0x89, 0x03,
        0x5b, 0xc3,
    ]));
    let text = view["text"].as_str().unwrap();
    assert_eq!(
        text.matches("/* unknown arguments */").count(),
        1,
        "{view:#}"
    );
    assert!(text.contains("callResult"), "{view:#}");
    assert!(!text.contains("rdi"));
    for c in view["parameters"][0]["calls"].as_array().unwrap() {
        assert_eq!(c["use"], "live_at_call");
    }
}

#[test]
fn comparison_links_the_flag_writer_without_losing_other_origins() {
    // cmp edi,5 ; jne done ; inc esi ; done: mov eax,esi ; ret
    let view = read(&x64(&[
        0x83, 0xff, 5, 0x75, 2, 0xff, 0xc6, 0x89, 0xf0, 0xc3,
    ]));
    let comparison = &view["parameters"][0]["comparisons"][0];
    assert_eq!(comparison["constant"], "0x5", "{view:#}");
    assert_eq!(comparison["address"], "0x2000", "{view:#}");
    assert!(
        comparison["sources"]
            .as_array()
            .unwrap()
            .contains(&json!("0x2000"))
    );
}

#[test]
fn typed_fields_link_to_their_base_and_access() {
    // movzx eax,byte ptr [rdi+1] ; add eax,[rdi+8] ; ret
    let output = x64(&[0x0f, 0xb6, 0x47, 0x01, 0x03, 0x47, 0x08, 0xc3]);
    let view = read(&output);
    let param = &view["parameters"][0];
    assert_eq!(param["role"], "record", "{view:#}");
    assert_eq!(param["accesses"][0]["field"], "field_1", "{view:#}");
    assert_eq!(param["accesses"][1]["field"], "field_8", "{view:#}");
    assert!(view["text"].as_str().unwrap().contains("record->field_8"));
}

#[test]
fn generated_names_avoid_collisions_and_leave_unrelated_tokens_alone() {
    let mut output = x64(&[0x8b, 0x07, 0xc3]);
    let mut comment = output.decompilation.lines.last().unwrap().clone();
    comment.text = "// existing input and rdi; λ".into();
    comment.tokens.clear();
    output.decompilation.lines.push(comment);
    let view = read(&output);
    let text = view["text"].as_str().unwrap();
    assert!(text.contains("input1"), "{view:#}");
    assert!(text.ends_with("// existing input and rdi; λ\n"));
}

#[test]
fn annotation_rewrites_and_brief_answers_drop_the_native_view() {
    use crate::onecall::{Detail, Tool, shaped};
    let output = x64(&[0x8b, 0x07, 0xc3]);
    let view = read(&output);
    let mut answer = json!({"status":"complete", "complete_text":true,
        "pseudocode":format!("{}\n",output.decompilation.text()), "readable_view":view});
    assert!(
        shaped(Tool::Decompile, Detail::Full, answer.clone(), false)
            .get("readable_view")
            .is_some()
    );
    assert!(
        shaped(Tool::Decompile, Detail::Brief, answer.clone(), false)
            .get("readable_view")
            .is_none()
    );
    answer["pseudocode"] = json!("user types");
    assert!(
        shaped(Tool::Decompile, Detail::Full, answer, false)
            .get("readable_view")
            .is_none()
    );
    let mut evidence = json!({"complete_text":true, "lines":[{"annotated_text":"new name"}], "readable_view":view});
    discard_if_rewritten(&mut evidence);
    assert!(evidence.get("readable_view").is_none());
}

#[test]
fn tokenless_headers_and_over_budget_views_are_skipped() {
    let mut output = x64(&[0x8b, 0x07, 0xc3]);
    let p = output.provenance.as_deref().unwrap();
    let native = &mut output.decompilation;
    assert!(
        render(
            &native.lines,
            &output.ir,
            p,
            native.library_types.as_ref(),
            1
        )
        .is_none()
    );
    for line in &mut native.lines {
        line.tokens.clear();
    }
    assert!(
        render(
            &native.lines,
            &output.ir,
            p,
            native.library_types.as_ref(),
            65536
        )
        .is_none()
    );
}
