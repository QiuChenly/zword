//! Read generated project declarations from a private, ephemeral workspace.
//! A renderer item carries a row key, never a filesystem path.
use crate::{
    engine::{Job, Result, io, text},
    state::{Prepared, Request, Target, hex, lock, rows, warnings},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path},
    sync::Arc,
};
use tempfile::TempDir;

pub struct Project {
    workspace: TempDir,
    index: Value,
    qt: bool,
}

/// Only project-issued IDs carry a declaration index and a method index.
/// Native C++ IDs use method:<address>:<name>, including names with `::`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MethodKey<'a> {
    pub group: &'a str,
    pub owner: &'a str,
    index: usize,
}

impl<'a> MethodKey<'a> {
    pub fn parse(id: &'a str) -> Option<Self> {
        let (owner, index) = id.strip_prefix("method:")?.rsplit_once(':')?;
        let (group, decl) = owner.split_once(':')?;
        if !matches!(group, "swift" | "objc" | "qt")
            || ![decl, index]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        decl.parse::<usize>().ok()?;
        Some(Self {
            group,
            owner,
            index: index.parse().ok()?,
        })
    }
}

#[test]
fn project_method_keys_require_a_known_group_and_two_indices() {
    for group in ["swift", "objc", "qt"] {
        let id = format!("method:{group}:20:7");
        let key = MethodKey::parse(&id).unwrap();
        assert_eq!(key.owner, format!("{group}:20"));
        assert_eq!(key.index, 7);
    }
    for id in [
        "method:0x1234:Demo::read",
        "method:-:foo",
        "method:objc:1:",
        "method:swift:1:2:3",
        "method:qt:1:-1",
        "method:cpp:1:2",
        "method:objc::2",
        "slot:0x111:0",
    ] {
        assert!(MethodKey::parse(id).is_none(), "{id}");
    }
}

#[test]
fn qt_links_keep_unresolved_methods_and_distinguish_shared_overloads() {
    let workspace = tempfile::tempdir().unwrap();
    let tree = workspace.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("Demo.hpp"), "struct Demo;\n").unwrap();
    let project = Project {
        workspace,
        qt: true,
        index: json!({"declarations":[{
            "name":"Demo", "path":"Demo.hpp", "dispatcher":"0x2000", "methods":[
                {"name":"select","arguments":[{"ty":"int"}], "target":"0x2000", "code_kind":"dispatcher"},
                {"name":"select","arguments":[{"ty":"QString"}], "target":"0x2000", "code_kind":"dispatcher"},
                {"name":"refresh","arguments":[]}
            ]
        }]}),
    };
    let data = project.declaration(&Target::default(), "qt:0").unwrap();
    let links = rows(&data["related"]);
    assert_eq!(links.len(), 3);
    for (i, ty) in ["int", "QString"].iter().enumerate() {
        let key = MethodKey::parse(links[i]["id"].as_str().unwrap()).unwrap();
        assert!(
            links[i]["detail"]
                .as_str()
                .unwrap()
                .contains(&format!("select({ty})"))
        );
        assert_eq!(
            project.method(key, "0x2000").unwrap().1["arguments"][0]["ty"],
            *ty
        );
        assert!(project.method(key, "0x2004").is_err());
    }
    assert_eq!(links[2]["name"], "refresh");
    assert!(links[2].get("address").is_none());
}

pub fn field_accesses(row: &Value) -> &[Value] {
    if let Some(all) = row["field_accesses"].as_array() {
        return all;
    }
    match row.get("field_access") {
        Some(first) if first.is_object() => std::slice::from_ref(first),
        _ => &[],
    }
}

fn declaration_methods(row: &Value) -> impl Iterator<Item = &Value> {
    let methods = &row["methods"];
    rows(&methods["instance"])
        .iter()
        .chain(rows(&methods["class"]))
        .chain(rows(methods))
}

fn belongs(row: &Value, section: &str) -> bool {
    let objc = row["kind"].as_str().is_some_and(|s| s.starts_with("objc_"));
    match section {
        "qt" => true,
        "objc" => objc,
        "swift" => !objc,
        _ => false,
    }
}

fn address(row: &Value) -> Option<String> {
    hex(&row["descriptor"]).or_else(|| hex(&row["address"]))
}

fn item(section: &str, i: usize, row: &Value) -> Value {
    let size = row["instance_size"]
        .as_u64()
        .or_else(|| row["value_layout"]["size"].as_u64());
    let mut desc = row["kind"].as_str().unwrap_or("QMetaObject").to_owned();
    if let Some(n) = size {
        desc.push_str(&format!(" · {n} B"));
    }
    json!({"id":format!("{section}:{i}"),"kind":section,"name":row["name"],"parent":row["swift_type"],"address":address(row),"size":size,"detail":desc})
}

impl Target {
    pub fn project(&self, job: &Job, prepared: &Prepared, qt: bool) -> Result<Arc<Project>> {
        if prepared.image["format"] != "macho" {
            return Err("该工程视图目前仅支持 Mach-O。".into());
        }
        let mut slot = lock(if qt { &self.qt } else { &self.swift });
        job.check()?;
        if let Some(p) = slot.as_ref() {
            return Ok(p.clone());
        }
        let p = Arc::new(Project::build(job, &prepared.id, qt, None)?);
        *slot = Some(p.clone());
        Ok(p)
    }
}

impl Project {
    fn build(job: &Job, id: &str, qt: bool, focus: Option<(&str, &str)>) -> Result<Self> {
        let workspace = tempfile::Builder::new()
            .prefix("project-")
            .tempdir_in(&job.engine.work)
            .map_err(io)?;
        let output = workspace.path().join("tree");
        let mut args = vec![
            id,
            "--output",
            text(&output)?,
            "--budget-ms",
            "180000",
            "--method-limit",
            if focus.is_some() {
                "8"
            } else if qt {
                "16"
            } else {
                "0"
            },
        ];
        let filter;
        let method;
        if let Some((name, selector)) = focus {
            filter = format!("--filter={name}");
            method = format!("--method={selector}");
            args.extend([filter.as_str(), method.as_str()]);
        }
        let summary = job.invoke(if qt { "qt-project" } else { "swift-project" }, &args)?;
        let path = output.join("index.json");
        if !path.is_file() {
            return Err(summary["message"]
                .as_str()
                .unwrap_or("未生成项目索引。请等待准备完成后重试。")
                .to_owned());
        }
        if path.metadata().map_err(io)?.len() > 96 * 1024 * 1024 {
            return Err("类型索引过大，请使用命令行过滤后导出。".into());
        }
        let index: Value = serde_json::from_slice(&fs::read(path).map_err(io)?).map_err(io)?;
        if index["binary_id"] != id || !index["declarations"].is_array() {
            return Err("工程索引与当前映像不匹配。".into());
        }
        job.check()?;
        Ok(Self {
            workspace,
            index,
            qt,
        })
    }

    fn file(&self, path: &str) -> Result<String> {
        let relative = Path::new(path);
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("工程记录路径无效".into());
        }
        let root = self
            .workspace
            .path()
            .join("tree")
            .canonicalize()
            .map_err(io)?;
        let file = root.join(relative).canonicalize().map_err(io)?;
        if !file.starts_with(root)
            || !file.is_file()
            || file.metadata().map_err(io)?.len() > 1024 * 1024
        {
            return Err("无法读取该工程片段".into());
        }
        fs::read_to_string(file).map_err(io)
    }

    fn declarations(&self) -> &[Value] {
        rows(&self.index["declarations"])
    }

    pub fn list(&self, r: &Request, limit: usize) -> Value {
        let needle = r.query.to_lowercase();
        let mut items = Vec::new();
        let mut total = 0;
        for (idx, row) in self.declarations().iter().enumerate() {
            if !belongs(row, &r.section) {
                continue;
            }
            if !needle.is_empty()
                && !["name", "runtime_name", "swift_type"].iter().any(|k| {
                    row[k]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase().contains(&needle))
                })
            {
                continue;
            }
            if total >= r.offset && items.len() < limit {
                items.push(item(&r.section, idx, row));
            }
            total += 1;
        }
        let end = r.offset + items.len();
        json!({"items":items,"total":total,"next":(end<total).then_some(end),"warnings":warnings(&self.index)})
    }

    fn get(&self, key: &str) -> Result<(&Value, usize)> {
        if let Some((section @ ("swift" | "objc"), owner)) =
            key.split_once("-owner:").filter(|_| !self.qt)
        {
            let mut matches = self.declarations().iter().enumerate().filter(|(_, c)| {
                let kind = if section == "swift" {
                    "class"
                } else {
                    "objc_class"
                };
                c["kind"] == kind && c["descriptor"] == owner
            });
            let (i, row) = matches.next().ok_or("当前切片没有该类声明")?;
            if matches.next().is_some() {
                return Err("同一地址有多条类声明".into());
            }
            return Ok((row, i));
        }
        let (section, index) = key.split_once(':').ok_or("缺少类型标识")?;
        let i: usize = index.parse().map_err(io)?;
        let row = self.declarations().get(i).ok_or("找不到声明")?;
        if (section == "qt") != self.qt || !belongs(row, section) {
            return Err("类型分组不符".into());
        }
        Ok((row, i))
    }

    pub fn declaration(&self, target: &Target, key: &str) -> Result<Value> {
        let (row, index) = self.get(key)?;
        let canonical;
        let key = if let Some((section, _)) = key.split_once("-owner:") {
            canonical = format!("{section}:{index}");
            canonical.as_str()
        } else {
            key
        };
        let content = self.file(row["path"].as_str().ok_or("声明路径缺失")?)?;
        let mut related = Vec::new();
        let mut fields = Vec::new();
        let mut notes = warnings(&self.index);
        let lang = if self.qt {
            "cpp"
        } else if belongs(row, "objc") {
            "objective-c"
        } else {
            "swift"
        };
        let methods: Vec<_> = declaration_methods(row).take(513).collect();
        let mut accessors = std::collections::HashMap::<String, Vec<Value>>::new();
        let observed = lock(&target.accesses);
        let descriptor = address(row).unwrap_or_default();
        for (j, m) in methods.iter().enumerate().take(512) {
            let name = m["selector"]
                .as_str()
                .or(m["synthetic_name"].as_str())
                .or(m["name"].as_str());
            let address = hex(&m["target"]).or_else(|| hex(&m["imp"]));
            if let Some(name) = name.filter(|s| !s.is_empty()) {
                let detail = if self.qt {
                    let args = rows(&m["arguments"])
                        .iter()
                        .map(|a| a["ty"].as_str().unwrap_or("?"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let kind = match m["code_kind"].as_str() {
                        Some("dispatcher") => "共享分发器",
                        Some("method") if m["target_basis"] == "moc_forwarder" => {
                            "按参数转发推断的入口"
                        }
                        Some("method") => "独立方法",
                        _ => "仅声明",
                    };
                    format!("{name}({args}) · {kind}")
                } else {
                    m["signature"]
                        .as_str()
                        .or(m["kind"].as_str())
                        .unwrap_or("method")
                        .to_owned()
                };
                let mut link = json!({"kind":"method","id":format!("method:{key}:{j}"),"name":name,"parent":row["name"],"detail":detail});
                let Some(pc) = address else {
                    link["detail"] = json!(format!("{detail} · 未定位入口"));
                    related.push(link);
                    continue;
                };
                link["address"] = json!(pc);
                if (row["kind"] == "objc_class" && j < rows(&row["methods"]["instance"]).len())
                    || (key.starts_with("swift:") && m["instance"] == true)
                {
                    let binding = m["backing_ivar"].as_str();
                    let accesses = observed
                        .get(&(descriptor.clone(), pc))
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or_else(|| field_accesses(m));
                    let mut seen = std::collections::HashSet::new();
                    for access in accesses {
                        let Some(field) = access["field"].as_str() else {
                            continue;
                        };
                        if !seen.insert(field) {
                            continue;
                        }
                        let op = if access["operation"] == "write" {
                            "写入"
                        } else {
                            "读取"
                        };
                        let site = access["instruction"].as_str().unwrap_or_default();
                        link["detail"] = json!(format!("{op} {field} @ {site} · {detail}"));
                        accessors
                            .entry(field.to_owned())
                            .or_default()
                            .push(link.clone());
                    }
                    if seen.len() > 1 {
                        link["detail"] = json!(format!("涉及 {} 个字段 · {detail}", seen.len()));
                    }
                    if let Some(field) = binding.filter(|f| !seen.contains(f)) {
                        if !seen.is_empty() {
                            notes
                                .push(format!("{name} 的声明存储和观察到的字段不同，请核对指令。"));
                        }
                        let mut declared = link.clone();
                        declared["detail"] = json!(format!("属性声明 · {detail}"));
                        accessors
                            .entry(field.to_owned())
                            .or_default()
                            .push(declared);
                    }
                }
                related.push(link);
            }
        }
        drop(observed);
        if methods.len() > 512 {
            notes.push("仅列出前 512 个方法链接。".into());
        }
        if self.qt
            && !related.iter().any(|m| m["address"].is_string())
            && let Some(pc) = hex(&row["dispatcher"])
        {
            related.push(json!({"name":"qt_static_metacall","id":pc,"address":pc,"kind":"method","parent":row["name"],"detail":"共享分发器"}));
        }
        let ivars = rows(&row["ivars"]);
        let alternate = if self.qt { "properties" } else { "fields" };
        let list = if ivars.is_empty() {
            rows(&row[alternate])
        } else {
            ivars
        };
        for (j, f) in list.iter().enumerate().take(512) {
            let ty = f["swift_type"]
                .as_str()
                .or(f["type_name"]["demangled"].as_str())
                .or(f["display_type"].as_str())
                .or(f["decoded_type"].as_str())
                .or(f["ty"].as_str())
                .or(f["storage"]["kind"].as_str())
                .unwrap_or("未解析");
            let mut detail = ty.to_owned();
            if let Some(offset) = f["offset"]
                .as_u64()
                .or_else(|| row["value_layout"]["offsets"][j].as_u64())
            {
                detail.push_str(&format!(" · +{offset:#x}"));
            }
            if let Some(size) = f["size"].as_u64() {
                detail.push_str(&format!(" · {size} B"));
            }
            let links = f["name"]
                .as_str()
                .and_then(|name| accessors.remove(name))
                .unwrap_or_default();
            fields.push(json!({"kind":"field","id":format!("field:{key}:{j}"),"name":f["name"],"detail":detail,"parent":row["name"],"address":hex(&f["offset_slot"]),"size":f["size"],"accessors":links}));
        }
        if list.len() > 512 {
            notes.push("仅列出前 512 个字段。".into());
        }
        // The runtime class and the Swift declaration can have different names.
        if !self.qt {
            for (j, other) in self.declarations().iter().enumerate() {
                if j == index {
                    continue;
                }
                let link = if row["swift_descriptor"].is_string()
                    && row["swift_descriptor"] == other["descriptor"]
                {
                    "swift"
                } else if other["swift_descriptor"].is_string()
                    && other["swift_descriptor"] == row["descriptor"]
                {
                    "objc"
                } else {
                    continue;
                };
                related.push(item(link, j, other));
                if related.len() > 520 {
                    break;
                }
            }
        }
        Ok(
            json!({"title":row["name"],"address":address(row),"text":content,"language":lang,"related":related,"fields":fields,"warnings":notes,"status":row["status"].as_str().unwrap_or("complete")}),
        )
    }

    // Check the exact row and target before attaching even the owner link.
    // A stale bookmark must not lend fields from a different declaration.
    pub fn method(&self, key: MethodKey<'_>, pc: &str) -> Result<(&Value, &Value)> {
        let (decl, _) = self.get(key.owner)?;
        let method = declaration_methods(decl)
            .nth(key.index)
            .filter(|m| hex(&m["target"]).or_else(|| hex(&m["imp"])).as_deref() == Some(pc))
            .ok_or("当前工程中方法与入口地址不匹配")?;
        Ok((decl, method))
    }

    // Only pass rows resolved by the host above, never renderer-supplied data.
    pub fn method_source(
        &self,
        job: &Job,
        prepared: &Prepared,
        pc: &str,
        (decl, method): (&Value, &Value),
    ) -> Result<Option<String>> {
        if self.qt {
            // Several methods can share the same dispatcher. The address
            // alone cannot identify which overload was selected.
            return method["body_path"]
                .as_str()
                .map(|path| self.file(path))
                .transpose();
        }
        let Some(name) = method["selector"]
            .as_str()
            .or(method["synthetic_name"].as_str())
        else {
            return Ok(None);
        };
        let Some(owner) = decl["name"].as_str() else {
            return Ok(None);
        };
        let focused = Project::build(job, &prepared.id, false, Some((owner, name)))?;
        let exact = rows(&focused.index["implementations"])
            .iter()
            .find(|m| m["target"] == pc && m["owner"] == owner && m["method"] == name);
        Ok(exact
            .and_then(|m| m["source_view"]["expression"].as_str())
            .map(str::to_owned))
    }
}
