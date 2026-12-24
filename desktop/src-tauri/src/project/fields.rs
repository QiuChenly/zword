//! Field layout descriptions and links supported by the project index.
use super::MEMBER_LIMIT;
use crate::state::{hex, rows};
use serde_json::{Value, json};
use std::collections::HashMap;

fn field_type(field: &Value) -> Option<&str> {
    [
        &field["swift_type"],
        &field["type_name"]["demangled"],
        &field["display_type"],
        &field["decoded_type"],
        &field["ty"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|ty| !field["storage"].is_object() || !ty.is_empty() && *ty != "?")
}

pub(super) fn field_detail(field: &Value, offset: Option<u64>) -> String {
    let storage = &field["storage"];
    let mut members = &[][..];
    let mut detail = match (field_type(field), storage["kind"].as_str()) {
        (Some(ty), _) => ty.to_owned(),
        (_, Some("opaque_pointer")) => "仅存储证据 · 指针，指向类型与原型未知".into(),
        (_, Some("vector_register")) => {
            let reg = storage["register"].as_str().unwrap_or("未知");
            format!("仅存储证据 · 向量寄存器 {reg}，元素类型未知")
        }
        (_, Some("anonymous_record")) => {
            members = rows(&storage["members"]);
            format!("仅存储证据 · 匿名结构体（{} 个成员）", members.len())
        }
        _ => "未解析".into(),
    };
    if let Some(offset) = offset {
        detail.push_str(&format!(" · +{offset:#x}"));
    }
    if let Some(size) = field["size"].as_u64() {
        detail.push_str(&format!(" · {size} B"));
    }
    if members.iter().any(|m| m["spelling"] == "opaque_pointer") {
        detail.push_str(" · 指针原型未知");
    }
    if !members.is_empty() {
        detail.push_str(" · 成员相对偏移");
    }
    for member in members {
        if let (Some(name), Some(offset), Some(size)) = (
            member["name"].as_str(),
            member["offset"].as_u64(),
            member["size"].as_u64(),
        ) {
            detail.push_str(&format!(" · {name} +{offset:#x}（{size} B）"));
        }
    }
    detail
}

pub(super) fn append_swift_type_links(field: &Value, links: &mut Vec<Value>) {
    let ty = &field["type_name"];
    if ty["state"] != "swift" || !ty["accessor"].is_object() {
        return;
    }
    // The engine proves the accessor and optionally its metadata helper.
    // Neither the type reference nor its record or field offset slot is code.
    let proof = &ty["accessor"];
    let data = [
        hex(&proof["type_ref"]),
        hex(&proof["record"]),
        hex(&field["offset_slot"]),
    ];
    let code = |value: &Value| {
        hex(value).filter(|pc| pc != "0x0" && !data.iter().flatten().any(|addr| addr == pc))
    };
    let Some(function) = code(&proof["function"]) else {
        return;
    };
    let helper = code(&proof["helper"]).filter(|pc| pc != &function);
    for (name, pc) in [("类型访问器", Some(function)), ("元数据辅助函数", helper)] {
        if let Some(pc) = pc {
            links.push(
                json!({"kind":"instruction", "id":format!("metadata:{pc}"), "name":name,
                "address":pc, "detail":format!("查看汇编 · {pc}")}),
            );
        }
    }
}

// Reserve space for the current method first, then other linked fields.
// Keep original indices for IDs, value-layout offsets and declaration order.
pub(super) struct FieldPage<'a> {
    list: &'a [Value],
    pub(super) names: HashMap<&'a str, Option<usize>>,
    links: HashMap<usize, Vec<Value>>,
    unmatched: Vec<Value>,
    links_cut: bool,
}

impl<'a> FieldPage<'a> {
    pub(super) fn new(list: &'a [Value], hits: &[Value]) -> Self {
        let names =
            unique_indices(list.iter().enumerate().filter_map(|(j, field)| {
                Some((j, field["name"].as_str().filter(|s| !s.is_empty())?))
            }));
        let mut links = HashMap::new();
        let mut unmatched = Vec::new();
        for hit in hits.iter().take(MEMBER_LIMIT) {
            if let Some(&Some(j)) = hit["name"].as_str().and_then(|n| names.get(n)) {
                links.entry(j).or_default();
            } else {
                // An access can lack a corresponding unique declaration.
                unmatched.push(hit.clone());
            }
        }
        Self {
            list,
            names,
            links,
            unmatched,
            links_cut: false,
        }
    }

    pub(super) fn add(&mut self, field: &str, link: &Value) {
        let Some(&Some(j)) = self.names.get(field) else {
            return;
        };
        if self.links.len() + self.unmatched.len() >= MEMBER_LIMIT && !self.links.contains_key(&j) {
            return;
        }
        let links = self.links.entry(j).or_default();
        if links.len() < MEMBER_LIMIT {
            links.push(link.clone());
        } else {
            self.links_cut = true;
        }
    }

    pub(super) fn render(mut self, row: &Value, key: &str, notes: &mut Vec<String>) -> Vec<Value> {
        let mut fields = self.unmatched;
        if self.list.len() + fields.len() > MEMBER_LIMIT {
            notes.push(format!(
                "仅列出 {MEMBER_LIMIT} 个字段，优先显示当前方法涉及的字段和有关联的字段。"
            ));
        }
        if self.links_cut {
            notes.push(format!("每个字段最多列出 {MEMBER_LIMIT} 个访问方法。"));
        }
        let mut remaining = MEMBER_LIMIT - fields.len() - self.links.len();
        for (j, f) in self.list.iter().enumerate() {
            if fields.len() == MEMBER_LIMIT {
                break;
            }
            let mut links = if let Some(links) = self.links.remove(&j) {
                links
            } else if remaining > 0 {
                remaining -= 1;
                Vec::new()
            } else {
                continue;
            };
            let offset = f["offset"]
                .as_u64()
                .or_else(|| row["value_layout"]["offsets"][j].as_u64());
            let detail = field_detail(f, offset);
            if key.starts_with("swift:") && rows(&row["ivars"]).is_empty() {
                append_swift_type_links(f, &mut links);
            }
            fields.push(json!({"kind":"field","id":format!("field:{key}:{j}"),"name":f["name"],"detail":detail,"parent":row["name"],"address":hex(&f["offset_slot"]),"size":f["size"],"accessors":links}));
        }
        fields
    }
}

pub(super) struct StorageAccess<'a> {
    pub(super) field: &'a str,
    member: Option<&'a str>,
    operation: &'static str,
    offset: Option<u64>,
    size: Option<u64>,
}

impl StorageAccess<'_> {
    pub(super) fn detail(&self, m: &Value, accesses: &[Value]) -> String {
        let op = if self.operation == "write" {
            "写入"
        } else {
            "读取"
        };
        let field = self.field;
        let member = self.member.map(|s| format!(".{s}")).unwrap_or_default();
        let site = accesses
            .first()
            .and_then(|v| v["instruction"].as_str())
            .map(|s| format!(" @ {s}"))
            .unwrap_or_default();
        let mut label = format!("{op} {field}{member}{site} · 存储证据");
        if let Some(signature) = m["signature"].as_str() {
            label.push_str(" · ");
            label.push_str(signature);
        }
        label
    }

    pub(super) fn agrees_with(&self, access: &Value) -> bool {
        access["field"] == self.field
            && access["operation"] == self.operation
            && self
                .offset
                .zip(access["offset"].as_u64())
                .is_none_or(|(a, b)| a == b)
            && self
                .size
                .zip(access["size"].as_u64())
                .is_none_or(|(a, b)| a == b)
    }
}

// Both address-only observations and storage proofs need a unique instance
// entry. Explicit property bindings, in contrast, already identify a row.
pub(super) fn unique_indices<K: std::hash::Hash + Eq>(
    entries: impl Iterator<Item = (usize, K)>,
) -> HashMap<K, Option<usize>> {
    let mut indices = HashMap::new();
    for (index, key) in entries {
        indices
            .entry(key)
            .and_modify(|i| *i = None)
            .or_insert(Some(index));
    }
    indices
}

pub(super) fn storage_accesses<'a>(
    row: &'a Value,
    names: &HashMap<&str, Option<usize>>,
    imps: &HashMap<String, Option<usize>>,
) -> HashMap<usize, Option<StorageAccess<'a>>> {
    let mut result = HashMap::new();
    if row["kind"] != "objc_class" || imps.is_empty() {
        return result;
    }
    for f in rows(&row["ivars"]) {
        let Some(field) = f["name"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if !matches!(names.get(field), Some(Some(_))) || field_type(f).is_some() {
            continue;
        }
        let base = f["offset"].as_u64();
        let mut add = |site: &Value, member, operation, offset, size| {
            let Some(pc) = hex(site) else { return };
            let Some(&Some(index)) = imps.get(&pc) else {
                return;
            };
            // A single transfer cannot identify two slots or both directions.
            result
                .entry(index)
                .and_modify(|a| *a = None)
                .or_insert(Some(StorageAccess {
                    field,
                    member,
                    operation,
                    offset,
                    size,
                }));
        };
        let storage = &f["storage"];
        match storage["kind"].as_str() {
            Some("vector_register") => {
                add(&storage["getter"], None, "read", base, f["size"].as_u64())
            }
            Some("anonymous_record") => {
                for member in rows(&storage["members"]) {
                    if let Some(name) = member["name"].as_str().filter(|s| !s.is_empty()) {
                        let offset =
                            base.and_then(|start| start.checked_add(member["offset"].as_u64()?));
                        let size = member["size"].as_u64();
                        add(&member["getter"], Some(name), "read", offset, size);
                        add(&member["setter"], Some(name), "write", offset, size);
                    }
                }
            }
            _ => {}
        }
    }
    result
}
