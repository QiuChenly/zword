//! Map typed, paged UI requests to the public JSON CLI.
use crate::{
    engine::{Job, Result, io},
    project::MEMBER_LIMIT,
    state::{Prepared, Request, Target, hex, lock, rows, warnings},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::fmt::Write;

fn entry(row: &Value, kind: &str) -> Value {
    let address = hex(&row["address"])
        .or_else(|| hex(&row["type_info"]))
        .or_else(|| hex(&row["vtable_list"][0]["address"]))
        .or_else(|| {
            rows(&row["bindings"])
                .iter()
                .find_map(|v| hex(&v["address"]))
        });
    let name = row["display_name"]
        .as_str()
        .or(row["demangled"].as_str())
        .or(row["name"].as_str())
        .or(row["text"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            address
                .as_deref()
                .map(|s| format!("sub_{}", s.trim_start_matches("0x")))
                .unwrap_or_else(|| "未命名".into())
        });
    let closure = crate::cpp_view::title(row);
    let detail = match kind {
        "class" if closure.is_some() => "局部闭包 · RTTI".to_owned(),
        "class" => format!("{} 个虚表槽", row["slots"].as_u64().unwrap_or_default()),
        "segment" => format!(
            "{}{}{}",
            if row["readable"] == true { "r" } else { "-" },
            if row["writable"] == true { "w" } else { "-" },
            if row["executable"] == true { "x" } else { "-" }
        ),
        _ => [
            "section",
            "library",
            "confidence",
            "encoding",
            "kind",
            "via",
        ]
        .iter()
        .find_map(|k| row[k].as_str())
        .unwrap_or("")
        .to_owned(),
    };
    let id = format!(
        "{kind}:{}:{}",
        address.as_deref().unwrap_or("-"),
        row["index"]
            .as_u64()
            .or(row["ordinal"].as_u64())
            .map(|v| v.to_string())
            .unwrap_or_else(|| name.clone())
    );
    json!({"id":id,"address":address,"name":closure.unwrap_or(name),"kind":kind,"detail":detail,"size":row["file_size"].as_u64().or(row["byte_length"].as_u64())})
}

pub fn list(job: &Job, target: &Target, binary: &Prepared, r: &Request) -> Result<Value> {
    let id = binary.id.as_str();
    let limit = r.limit.unwrap_or(75).clamp(1, 128);
    let off = r.offset.to_string();
    let count = limit.to_string();
    let mut args = vec![id, "--offset", &off, "--limit", &count];
    let query;
    let sweep;
    let (verb, list_key, kind) = match r.section.as_str() {
        "swift" | "objc" | "qt" => {
            if binary.image["format"] != "macho" {
                return Ok(
                    json!({"items":[],"total":0,"status":"unsupported","warnings":["该视图仅支持 Mach-O。"]}),
                );
            }
            let project = match target.project(job, binary, r.section == "qt") {
                Err(e) if e.contains("no matching Swift or Objective-C descriptors") => {
                    return Ok(json!({"items":[],"total":0,"status":"complete"}));
                }
                other => other?,
            };
            return Ok(project.list(r, limit));
        }
        "segments" => {
            let query = r.query.to_lowercase();
            let items: Vec<_> = rows(&binary.image["segments"])
                .iter()
                .filter(|row| {
                    row["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query)
                })
                .collect();
            let total = items.len();
            let page: Vec<_> = items
                .into_iter()
                .skip(r.offset)
                .take(limit)
                .map(|row| entry(row, "segment"))
                .collect();
            let end = r.offset + page.len();
            return Ok(json!({"items":page,"total":total,"next":(end<total).then_some(end)}));
        }
        "functions" => {
            // A sweep inventory includes unnamed functions. Build its candidate
            // table once per slice, without launching a whole-image decompile.
            let mut slot = lock(&target.functions);
            if slot.is_none() {
                let data = job.invoke("sweep-prepare", &[id])?;
                *slot = Some(
                    data["sweep_id"]
                        .as_str()
                        .ok_or("函数清单尚不可用。")?
                        .to_owned(),
                );
            }
            sweep = slot.as_ref().unwrap().clone();
            args.extend(["--sweep-id", &sweep]);
            if !r.query.is_empty() {
                query = if r.query.starts_with("0x")
                    && let Some(addr) = hex(&Value::String(r.query.clone()))
                {
                    format!("--address={addr}")
                } else {
                    args.push("--ignore-case");
                    format!("--name-contains={}", r.query)
                };
                args.push(&query);
            }
            ("functions", "functions", "function")
        }
        "strings" | "imports" | "exports" | "classes" => {
            if !r.query.is_empty() {
                query = format!("--query={}", r.query);
                args.push(&query);
                if r.section != "classes" {
                    args.push("--ignore-case");
                }
            }
            match r.section.as_str() {
                "classes" => {
                    args.extend(["--detail", "full", "--budget-ms", "180000"]);
                    ("classes", "classes", "class")
                }
                "strings" => ("strings", "strings", "string"),
                _ => {
                    args.extend(["--view", &r.section]);
                    (
                        "symbols",
                        "symbols",
                        if r.section == "imports" {
                            "import"
                        } else {
                            "export"
                        },
                    )
                }
            }
        }
        _ => return Err("未知的列表类型".into()),
    };
    let data = job.invoke(verb, &args)?;
    let items: Vec<_> = rows(&data[list_key])
        .iter()
        .map(|v| entry(v, kind))
        .collect();
    let mut notes = warnings(&data);
    if items.is_empty()
        && let Some(note) = data["note"].as_str().or(data["message"].as_str())
    {
        notes.push(note.to_owned());
    }
    Ok(
        json!({"items":items,"total":data["total"].as_u64().unwrap_or(items.len() as u64),"next":data["next_offset"],"warnings":notes,"status":data["status"]}),
    )
}

fn cpp(job: &Job, id: &str, r: &Request) -> Result<Value> {
    let name = r.item["name"]
        .as_str()
        .filter(|n| n.len() <= 4096 && !n.contains('\0'))
        .ok_or("缺少类名称")?;
    let subject = hex(&r.item["address"]).unwrap_or_else(|| name.to_string());
    let result = job.invoke(
        "class",
        &[
            id,
            "--slot-limit",
            "256",
            "--budget-ms",
            "180000",
            "--",
            &subject,
        ],
    )?;
    let class = &result["class"];
    let label = class["name"].as_str().ok_or_else(|| {
        result["message"]
            .as_str()
            .unwrap_or("未找到 C++ 类")
            .to_owned()
    })?;
    if let Some(view) = crate::cpp_view::evidence(class, &r.item["address"]) {
        return Ok(view);
    }
    let bases = rows(&class["bases"])
        .iter()
        .filter(|b| b["direct"] != false)
        .filter_map(|b| b["name"].as_str())
        .collect::<Vec<_>>();
    let mut text = format!("class {label}");
    if !bases.is_empty() {
        text.push_str(" : ");
        text.push_str(&bases.join(", "));
    }
    text.push_str(" {\n");
    let mut related = Vec::new();
    let mut notes = warnings(&result);
    for table in rows(&class["vtables"]) {
        let _ = writeln!(
            text,
            "    // vtable {} · offset {}",
            table["address"].as_str().unwrap_or("?"),
            table["offset"]
        );
        for slot in rows(&table["slots"]) {
            let Some(address) = hex(&slot["target"]) else {
                continue;
            };
            let sym = slot["name"].as_str().unwrap_or("unknown");
            let _ = writeln!(
                text,
                "    virtual {sym}(...);  // {address} · slot {}",
                slot["index"]
            );
            related.push(json!({"id":format!("slot:{address}:{sym}"),"name":sym,"kind":"slot","address":address,"parent":label,"detail":slot["name_source"]}));
        }
        if table["next_slot_offset"].is_number() {
            notes.push("虚表较大，本视图仅展示前 256 个槽位。".into());
        }
    }
    for kind in ["constructors", "destructors", "methods"] {
        for method in rows(&class[kind]) {
            let item = entry(method, "method");
            let _ = writeln!(
                text,
                "    {}(...);  // {}",
                item["name"].as_str().unwrap_or("?"),
                item["address"].as_str().unwrap_or("?")
            );
            related.push(item);
        }
    }
    text.push_str("};\n");
    notes.push("虚表边界和无符号方法名为推断结果。".into());
    Ok(
        json!({"title":label,"text":text,"address":r.item["address"],"status":result["status"],"language":"cpp","related":related,"warnings":notes}),
    )
}

fn decode(data: &Value) -> Result<Vec<u8>> {
    STANDARD
        .decode(data["data_base64"].as_str().ok_or("没有可读字节。")?)
        .map_err(io)
}

fn ir(job: &Job, id: &str, pc: &str, data: &Value) -> Result<(String, bool)> {
    let artifact = data["decompilation"]["artifact_id"]
        .as_str()
        .ok_or("没有可用的中间表示。")?;
    let mut bytes = Vec::new();
    for _ in 0..8 {
        let part = job.invoke(
            "read-semantic-document",
            &[
                id,
                pc,
                artifact,
                "ir",
                "--limit",
                "65536",
                "--offset",
                &bytes.len().to_string(),
            ],
        )?;
        bytes.extend(decode(&part)?);
        if part["document_bytes"].as_u64() == Some(bytes.len() as u64) {
            let doc: Value = serde_json::from_slice(&bytes).map_err(io)?;
            let mut output = String::new();
            for block in rows(&doc["blocks"]) {
                let _ = writeln!(output, "block {}", hex(&block["start"]).unwrap_or_default());
                for i in rows(&block["instructions"]) {
                    let _ = writeln!(
                        output,
                        "  {}  {}",
                        hex(&i["address"]).unwrap_or_default(),
                        i["effects"]
                    );
                }
            }
            if output.is_empty() {
                output = serde_json::to_string_pretty(&doc).map_err(io)?;
            }
            return Ok((output, false));
        }
    }
    Ok((String::from_utf8_lossy(&bytes).to_string(), true))
}

fn bytes(data: &Value, pc: &str) -> Result<String> {
    let base = u64::from_str_radix(&pc[2..], 16).map_err(io)?;
    let mut output = String::new();
    for (i, line) in decode(data)?.chunks(16).enumerate() {
        let Some(addr) = base.checked_add((16 * i) as u64) else {
            break;
        };
        let raw = line
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let ascii: String = line
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() || *b == 32 {
                    *b as char
                } else {
                    '.'
                }
            })
            .collect();
        let _ = writeln!(output, "{addr:#018x}  {raw:47}  {ascii}");
    }
    Ok(output)
}

fn parameter_evidence(view: &Value) -> Vec<Value> {
    rows(&view["parameters"])
        .iter()
        .map(|p| {
            let mut facts = Vec::new();
            let mut add = |pc: &Value, detail: String| {
                facts.push(json!({"address":hex(pc), "detail":detail}));
            };
            for a in rows(&p["accesses"]) {
                let op = if a["operation"] == "write" {
                    "写入"
                } else {
                    "读取"
                };
                let offset = a["offset"].as_i64().unwrap_or_default();
                let sign = if offset < 0 { '-' } else { '+' };
                let via = hex(&a["via_load"]).map_or(String::new(), |s| format!("经 {s} 间接"));
                let field = a["field"]
                    .as_str()
                    .map_or(String::new(), |s| format!(" · {s}"));
                add(
                    &a["address"],
                    format!(
                        "{via}{op} {} 位{field} · 偏移 {sign}{:#x}",
                        a["bits"],
                        offset.unsigned_abs()
                    ),
                );
            }
            for value in rows(&p["stored_values"]) {
                add(
                    &value["address"],
                    format!(
                        "作为写入值 · 输入 {} 位 · 写入 {} 位",
                        value["input_bits"], value["write_bits"]
                    ),
                );
            }
            for c in rows(&p["comparisons"]) {
                if let Some(k) = c["constant"].as_str() {
                    add(
                        &c["address"],
                        format!("与 {k} 比较 · {} 位", c["input_bits"]),
                    );
                }
            }
            for c in rows(&p["calls"]) {
                let how = if c["use"] == "forwarded" {
                    "转发给"
                } else {
                    "调用时值仍在寄存器，传参未证实"
                };
                add(
                    &c["address"],
                    format!("{how} · {}", c["callee"].as_str().unwrap_or("未知调用")),
                );
            }
            for c in rows(&p["callers"]) {
                let from = if let Some(k) = c["constant"].as_str() {
                    k.to_owned()
                } else if let Some(slot) = c["caller_abi_slot"].as_u64() {
                    format!("ABI 槽 {slot}")
                } else {
                    "内存加载".to_owned()
                };
                add(
                    &c["site"],
                    format!(
                        "调用方 {} · {from}",
                        c["function"].as_str().unwrap_or("未知")
                    ),
                );
            }
            json!({"name":p["name"], "register":p["register"], "role":p["role"], "facts":facts,
            "type":p["display_type"].as_str().or_else(|| p["type_evidence"]["c_type"].as_str()),
            "conflict":p.get("type_conflict").is_some()})
        })
        .collect()
}

/// Function call links carried by the pseudocode's token entities: a token
/// whose entity is an image address (a direct callee, a named function)
/// links the printed name to that address, so a Swift-rendered call or a
/// renamed thunk still jumps to its target instead of searching by name.
fn token_links(data: &Value, pc: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in rows(&data["lines"]) {
        let Some(text) = line["text"].as_str() else {
            continue;
        };
        for token in rows(&line["tokens"]) {
            let Some(fields) = token.as_array() else {
                continue;
            };
            if fields.len() < 8 {
                continue;
            }
            // Token wire fields: start, len, kind, origin, basis, flags,
            // entity kind, entity value. Kind 4 is Function; entity kind 2
            // is Address; FLAG_ENTITY is 2.
            if fields[2].as_u64() != Some(4)
                || fields[5].as_u64().is_none_or(|flags| flags & 2 == 0)
                || fields[6].as_u64() != Some(2)
            {
                continue;
            }
            let Some(addr) = hex(&fields[7]) else {
                continue;
            };
            if addr == pc {
                continue;
            }
            let (Some(start), Some(len)) = (fields[0].as_u64(), fields[1].as_u64()) else {
                continue;
            };
            let (Ok(start), Ok(len)) = (usize::try_from(start), usize::try_from(len)) else {
                continue;
            };
            let Some(name) = text.get(start..start + len) else {
                continue;
            };
            if name.is_empty()
                || name.len() > 200
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
            {
                continue;
            }
            if !seen.insert((name.to_owned(), addr.clone())) {
                continue;
            }
            out.push(json!({"id":format!("token:{addr}:{name}"),"kind":"function","address":addr,"name":name,"detail":"调用的函数"}));
        }
    }
    out
}

/// The detail view of a string item: its decoded text, address and
/// attributes, then the functions whose instructions statically reference
/// it. A string in writable data may have no static reference; the view
/// says so instead of showing an empty page or trying to decompile data.
fn string_view(job: &Job, id: &str, r: &Request, pc: &str) -> Result<Value> {
    let data = job.invoke("strings", &[id, "--address", pc, "--limit", "1"])?;
    let row = rows(&data["strings"]).first().cloned().unwrap_or(Value::Null);
    let name = row["text"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| r.item["name"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let mut text = String::new();
    let _ = writeln!(text, "字符串: {name}");
    let _ = writeln!(text, "地址: {pc}");
    if let Some(length) = row["byte_length"].as_u64() {
        let _ = writeln!(text, "长度: {length} 字节");
    }
    if let Some(chars) = row["chars"].as_u64() {
        let _ = writeln!(text, "字符: {chars}");
    }
    if let Some(encoding) = row["encoding"].as_str() {
        let _ = writeln!(text, "编码: {encoding}");
    }
    if let Some(section) = row["section"].as_str() {
        let _ = writeln!(text, "区段: {section}");
    }
    if let Some(evidence) = row["evidence"].as_str() {
        let _ = writeln!(text, "来源: {evidence}");
    }
    let mut related = Vec::new();
    let mut notes = warnings(&data);
    let mut status = "complete".to_owned();
    match job.invoke(
        "xrefs",
        &[
            id,
            pc,
            "--limit",
            "128",
            "--offset",
            "0",
            "--budget-ms",
            "180000",
        ],
    ) {
        Ok(refs) => {
            status = refs["status"].as_str().unwrap_or("complete").to_owned();
            notes.extend(warnings(&refs));
            let rows = rows(&refs["references"]);
            if rows.is_empty() {
                text.push_str("\n交叉引用: 0\n");
                if let Some(note) = refs["note"].as_str() {
                    let _ = writeln!(text, "{note}");
                } else {
                    text.push_str("未发现静态交叉引用。\n");
                }
            } else {
                let _ = writeln!(text, "\n交叉引用: {}", refs["total"].as_u64().unwrap_or(rows.len() as u64));
                for row in rows {
                    let owner = if row["function"].is_object() {
                        &row["function"]
                    } else {
                        row
                    };
                    let Some(addr) = hex(&owner["address"]).or_else(|| hex(&row["source"])) else {
                        continue;
                    };
                    let name = owner["name"].as_str().unwrap_or(&addr);
                    let via = row["kind"]
                        .as_str()
                        .or(row["via"].as_str())
                        .unwrap_or("ref");
                    let site = hex(&row["source"])
                        .or_else(|| hex(&row["call_sites"][0]))
                        .unwrap_or_default();
                    let _ = writeln!(text, "{addr:<18} {via:<12} {name}  {site}");
                    related.push(json!({"id":format!("{addr}:{site}"),"name":name,"address":addr,"kind":"function","detail":format!("{via} {site}")}));
                }
            }
        }
        Err(error) => {
            notes.push(format!("无法读取交叉引用 · {error}"));
            text.push_str("\n交叉引用: 不可用\n");
        }
    }
    Ok(json!({"title":name,"address":pc,"text":text,"language":"text","status":status,"warnings":notes,"related":related}))
}

pub fn view(job: &Job, target: &Target, binary: &Prepared, r: &Request) -> Result<Value> {
    let id = binary.id.as_str();
    let name = r.item["name"].as_str().unwrap_or("");
    if r.view == "declaration" {
        if r.section == "classes" || r.item["kind"] == "class" {
            return cpp(job, id, r);
        }
        return target
            .project(job, binary, r.section == "qt" || r.item["kind"] == "qt")?
            .declaration(target, r.item["id"].as_str().ok_or("没有指定类型")?);
    }
    let pc = hex(&r.item["address"]).ok_or("该记录没有可定位的虚拟地址。")?;
    if r.item["kind"] == "string" {
        return string_view(job, id, r, &pc);
    }
    let mut related = Vec::new();
    let mut source = None;
    let mut source_basis = None;
    let (mut next, mut total) = (None, None);
    let mut fields = Vec::new();
    let mut notes = Vec::new();
    let mut status = "complete".to_owned();
    let mut text = String::new();
    let mut language = "text";
    let mut graph = None;
    let mut sites = Vec::new();
    let mut parameters = Vec::new();
    match r.view.as_str() {
        "decompile" | "ir" => {
            let mut args = vec![
                id,
                &pc,
                "--detail",
                "full",
                "--budget-ms",
                "180000",
                "--max-bytes",
            ];
            if r.view == "decompile" {
                // Evidence counts token and byte records against the page budget.
                args.extend(["1048576", "--evidence"]);
            } else {
                args.push("65536");
            }
            let data = job.invoke("decompile", &args)?;
            status = data["analysis_status"]
                .as_str()
                .or(data["status"].as_str())
                .unwrap_or("partial")
                .into();
            notes.extend(warnings(&data));
            if r.view == "ir" {
                let (output, cut) = ir(job, id, data["address"].as_str().unwrap_or(&pc), &data)?;
                text = output;
                language = "ir";
                if cut {
                    status = "partial".into();
                    notes.push("IR 仅显示前 512 KiB。".into());
                }
            } else {
                graph = crate::function_graph::Pin::from_view(id, &data);
                (text, sites) = crate::function_graph::native_lines(&data)?;
                language = "c";
                for link in token_links(&data, &pc) {
                    if !related.iter().any(|known: &Value| {
                        known["name"] == link["name"] && known["address"] == link["address"]
                    }) {
                        related.push(link);
                    }
                }
                if let Some(import) = data["import_view"]["text"].as_str() {
                    source = Some(import.to_owned());
                    notes.push(
                        "这是外部导入跳板。显示的是导入声明，函数实现在提供它的库中。".into(),
                    );
                }
                let method = &data["method_view"];
                let mut current = None;
                if let Some(rendered) = method["text"].as_str() {
                    if let (Some(owner), Some(entry)) =
                        (hex(&method["owner_address"]), hex(&method["entry"]))
                    {
                        // A bridge has an Objective-C IMP and a distinct Swift type.
                        // Record observations under the class that lists this IMP.
                        let (group, descriptor, label) = match hex(&method["swift_descriptor"]) {
                            Some(address) if method["basis"] == "swift_string_bridge_ir" => {
                                related.push(json!({"id":format!("swift-owner:{address}"),"kind":"swift","address":address,"name":method["swift_owner"],"detail":"桥接的 Swift 类型"}));
                                ("objc", owner, "所属 Objective-C 类型")
                            }
                            Some(address) => ("swift", address, "所属 Swift 类型"),
                            None => ("objc", owner, "所属 Objective-C 类型"),
                        };
                        if !r.item["id"]
                            .as_str()
                            .and_then(crate::project::MethodKey::parse)
                            .is_some_and(|key| key.group == group)
                        {
                            related.push(json!({"id":format!("{group}-owner:{descriptor}"),"kind":group,"address":descriptor,"name":method["display_owner"],"detail":label}));
                        }
                        let accesses = crate::project::field_accesses(method);
                        if !accesses.is_empty() {
                            if entry == pc {
                                current = Some((group, descriptor.clone(), accesses));
                            }
                            let mut known = lock(&target.accesses);
                            let key = (descriptor, entry);
                            if known.len() < 8192 || known.contains_key(&key) {
                                known.insert(key, Value::Array(accesses.to_vec()));
                            }
                        }
                        if accesses.len() > MEMBER_LIMIT {
                            notes.push(format!("仅列出前 {MEMBER_LIMIT} 条字段读写记录。"));
                        }
                        for (n, access) in accesses.iter().take(MEMBER_LIMIT).enumerate() {
                            let (Some(field), Some(site)) =
                                (access["field"].as_str(), hex(&access["instruction"]))
                            else {
                                continue;
                            };
                            let op = if access["operation"] == "write" {
                                "写入"
                            } else {
                                "读取"
                            };
                            related.push(json!({"id":format!("instruction:{site}:{n}"),"kind":"instruction","address":site,"name":format!("{op} {field}"),"detail":format!("查看汇编 · {site}")}));
                            let offset = access["offset"].as_u64().unwrap_or_default();
                            fields.push(json!({"id":format!("access:{site}:{n}"),"kind":"field","name":field,"detail":format!("{op} +{offset:#x} @ {site}"),"size":access["size"]}));
                        }
                    }
                    if matches!(
                        method["kind"].as_str(),
                        Some(
                            "objc_super_send"
                                | "objc_field_access"
                                | "swift_accessor"
                                | "swift_method"
                        )
                    ) {
                        source = Some(rendered.to_owned());
                        source_basis = method["basis"].as_str().map(str::to_owned);
                        for site in rows(&method["instructions"]).iter().skip(1).filter_map(hex) {
                            related.push(json!({"id":format!("word:{site}"),"kind":"instruction","address":site,"name":method["field"],"detail":format!("字段传送 · {site}")}));
                        }
                        for call in rows(&method["calls"]) {
                            if let (Some(addr), Some(symbol)) =
                                (hex(&call["instruction"]), call["symbol"].as_str())
                            {
                                let mut detail = format!("运行时调用 · {addr}");
                                if let Some(provider) = call["provider"].as_str() {
                                    detail.push_str(" · ");
                                    detail.push_str(provider);
                                }
                                related.push(json!({"id":format!("call:{addr}"),"kind":"instruction","address":addr,"name":symbol,"detail":detail}));
                            }
                        }
                        for (site, label) in [
                            (&method["branch"]["compare"], "比较操作数"),
                            (&method["branch"]["instruction"], "条件跳转"),
                            (&method["branch"]["taken"], "条件成立"),
                            (&method["branch"]["fallthrough"], "条件不成立"),
                            (&method["branch"]["merge"], "分支合流"),
                            (&method["branch"]["bound_compare"], "限幅比较"),
                            (&method["branch"]["select"], "限幅选择"),
                            (
                                &method["ownership_helper"]["instruction"],
                                "闭包引用计数调用",
                            ),
                            (&method["ownership_helper"]["entry"], "闭包判空"),
                            (&method["ownership_helper"]["nil_return"], "空闭包返回"),
                            (&method["offset_instruction"], "读取字段偏移"),
                            (&method["call_site"], "桥接调用"),
                            (&method["evidence"]["type_query"], "动态类型查询"),
                            (&method["evidence"]["send"], "父类消息发送"),
                        ] {
                            if let Some(addr) = hex(site) {
                                // AArch64 TBNZ both tests the sign and transfers control.
                                if label == "比较操作数" && method["branch"]["instruction"] == *site
                                {
                                    continue;
                                }
                                related.push(json!({"id":format!("instruction:{addr}"),"kind":"instruction","address":addr,"name":label,"detail":format!("查看汇编 · {addr}")}));
                            }
                        }
                        for (target, label) in [
                            ("entry", "Objective-C 方法入口"),
                            ("implementation", "Swift 实现"),
                        ] {
                            if let Some(addr) = hex(&method[target])
                                && addr != pc
                            {
                                related.push(json!({"kind":"function","id":addr,"address":addr,"name":method["name"],"detail":label}));
                            }
                        }
                    } else {
                        // Preserve all native operations when there is a signature only.
                        text = format!("{rendered}\n{text}");
                        sites.splice(0..0, rendered.split('\n').map(|_| Vec::new()));
                    }
                }
                if data["complete_text"] == false {
                    notes.push("伪代码已截断。".into());
                    status = "partial".into();
                }
                if let Some(key) = r.item["id"]
                    .as_str()
                    .and_then(crate::project::MethodKey::parse)
                {
                    // Project enrichment is optional. Never discard a usable
                    // listing if a declaration or the additional export fails.
                    let enrichment = (|| -> Result<()> {
                        let project = target.project(job, binary, key.group == "qt")?;
                        let selected = project.method(key, &pc)?;
                        if selected.1["code_kind"] == "dispatcher" {
                            notes.push("当前为 Qt 共享分发器，不能据此确定单独的方法实现。".into());
                        }
                        if key.group == "qt" {
                            let invoke = &selected.1["invoke"];
                            for (field, label) in
                                [("case_pc", "Qt 方法分支"), ("call_pc", "Qt 分支转移")]
                            {
                                if let Some(address) = hex(&invoke[field]) {
                                    related.push(json!({"id":format!("qt:{field}:{address}"), "kind":"instruction", "address":address, "name":label,"detail":format!("查看汇编 · {address}")}));
                                }
                            }
                            if selected.1["target_basis"] == "moc_forwarder" {
                                notes.push(
                                    "入口由 Qt 参数转发和函数起始表推断，原始 C++ 符号不可用。"
                                        .into(),
                                );
                                let proof = &selected.1["forwarding"];
                                if let Some(address) = hex(&selected.0["dispatcher"]) {
                                    related.push(json!({"id":address,"kind":"function","address":address,"name":"Qt 共享分发器","detail":"返回转发方法的分发器"}));
                                }
                                for arg in rows(&proof["arguments"]) {
                                    if let (Some(slot), Some(address)) =
                                        (arg["slot"].as_u64(), hex(&arg["instruction"]))
                                    {
                                        let mode = if arg["transfer"] == "value32" {
                                            "32 位值"
                                        } else {
                                            "间接传递"
                                        };
                                        related.push(json!({"id":format!("qt:arg:{slot}:{address}"),"kind":"instruction","address":address,"name":format!("Qt 参数 {slot}"),"detail":format!("{mode} · {address}")}));
                                    }
                                }
                                if let Some(address) = hex(&proof["result_store"]) {
                                    related.push(json!({"id":format!("qt:result:{address}"),"kind":"instruction","address":address,"name":"Qt 返回值写回","detail":format!("查看汇编 · {address}")}));
                                }
                            } else if let Some(address) = hex(&invoke["call_target"])
                                && address != pc
                            {
                                related.push(json!({"id":address, "kind":"function", "address":address,"name":"Qt 分支调用目标", "detail":"可能指向共享函数或导入跳板"}));
                            }
                        }
                        let links = project.method_links(target, key, selected, current, &fields);
                        fields = links.fields;
                        related.extend(links.related);
                        notes.extend(links.warnings);
                        if source.is_none()
                            && (key.group != "objc" || method["swift_class"] != false)
                        {
                            source = project.method_source(job, binary, &pc, selected)?;
                        }
                        Ok(())
                    })();
                    if let Err(e) = enrichment {
                        job.check()?;
                        notes.push(format!("无法补充工程信息 · {e}"));
                    }
                }
                // Verified language-specific methods and import declarations take precedence.
                if source.is_none()
                    && data.get("classes").is_none()
                    && data["complete_text"] == true
                    && let Some(readable) = data["readable_view"]["text"].as_str()
                    && !readable.trim().is_empty()
                    && readable.lines().count() == text.lines().count()
                    && !rows(&data["lines"]).iter().any(|row| {
                        row.get("class_text").is_some() || row.get("annotated_text").is_some()
                    })
                {
                    source = Some(readable.to_owned());
                    source_basis = Some("readable_view".into());
                    parameters = parameter_evidence(&data["readable_view"]);
                }
            }
        }
        "assembly" if r.graph.is_some() => {
            let pin = r.graph.as_ref().ok_or("缺少函数图")?;
            if pin.entry != pc {
                return Err("函数入口与指令图不匹配".into());
            }
            return pin.listing(job, id);
        }
        "assembly" => {
            let data = job.invoke("instructions-at", &[id, &pc, "--count", "64"])?;
            language = "asm";
            for instruction in rows(&data["instructions"]) {
                let _ = writeln!(
                    text,
                    "{:<18} {:<28} {}",
                    instruction["address"].as_str().unwrap_or(""),
                    instruction["bytes"].as_str().unwrap_or(""),
                    instruction["instruction"].as_str().unwrap_or("")
                );
            }
            status = data["status"].as_str().unwrap_or("partial").into();
            notes.extend(warnings(&data));
            if let Some(next) = hex(&data["next_address"]) {
                related.push(
                    json!({"name":"下一段指令","address":next,"kind":"instruction","id":next}),
                );
            }
            notes.push("从所选地址顺序解码，可能跨越函数边界。".into());
        }
        "bytes" if r.item["kind"] == "segment" && r.item["size"] == 0 => {
            text = "此段没有文件映射的字节。".into();
            status = "unsupported".into();
        }
        "bytes" => {
            let data = job.invoke(
                "read-native-bytes",
                &[id, &pc, "--length", "512", "--allow-short"],
            )?;
            text = bytes(&data, &pc)?;
            language = "hex";
        }
        "references" | "callers" | "callees" => {
            let (verb, key) = match r.view.as_str() {
                "callers" => ("callers", "callers"),
                "callees" => ("callees", "callees"),
                _ => ("xrefs", "references"),
            };
            let result = job.invoke(
                verb,
                &[
                    id,
                    &pc,
                    "--limit",
                    &r.limit.unwrap_or(128).clamp(1, 128).to_string(),
                    "--offset",
                    &r.offset.to_string(),
                    "--budget-ms",
                    "180000",
                ],
            )?;
            status = result["status"].as_str().unwrap_or("partial").into();
            notes.extend(warnings(&result));
            for row in rows(&result[key]) {
                let owner = if row["function"].is_object() {
                    &row["function"]
                } else {
                    row
                };
                let Some(addr) = hex(&owner["address"]).or_else(|| hex(&row["source"])) else {
                    continue;
                };
                let name = owner["name"].as_str().unwrap_or(&addr);
                let via = row["kind"]
                    .as_str()
                    .or(row["via"].as_str())
                    .unwrap_or("ref");
                let site = hex(&row["source"])
                    .or_else(|| hex(&row["call_sites"][0]))
                    .unwrap_or_default();
                let _ = writeln!(text, "{addr:<18} {via:<12} {name}  {site}");
                related.push(json!({"id":format!("{addr}:{site}"),"name":name,"address":addr,"kind":"function","detail":format!("{via} {site}")}));
            }
            if related.is_empty() {
                text = "未发现静态关联。".into();
            }
            next = result["next_offset"].as_u64();
            total = result["total"].as_u64();
        }
        _ => return Err("未知的代码视图。".into()),
    }
    Ok(
        json!({"title":name,"address":pc,"text":text,"language":language,"status":status,"warnings":notes,"related":related,"fields":fields,"source":source,"sourceBasis":source_basis,"next":next,"total":total,"graph":graph,"sites":sites,"parameters":parameters}),
    )
}
