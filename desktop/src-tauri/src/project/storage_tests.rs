use super::{MethodKey, Project, Target, fields::append_swift_type_links, lock, rows};
use serde_json::{Value, json};
use std::fs;

fn objc_project(ivars: Value, instance: Value) -> Project {
    let workspace = tempfile::tempdir().unwrap();
    let tree = workspace.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("Packet.h"), "@interface Packet\n@end\n").unwrap();
    Project {
        workspace,
        qt: false,
        index: json!({"declarations":[
            {"kind":"objc_class", "name":"Other", "methods":{"instance":[
                {"selector":"other", "imp":"0x1000"}, {"selector":"foreign", "imp":"0x2000"}
            ]}},
            {"kind":"objc_class", "name":"Packet", "descriptor":"0x4000", "path":"Packet.h",
             "ivars":ivars, "methods":{"instance":instance, "class":[
                {"selector":"shared", "imp":"0x1000"}, {"selector":"factory", "imp":"0x3000"}
             ]}}
        ]}),
    }
}

#[test]
fn objc_unverified_null_and_data_entries_are_declarations_only() {
    let project = objc_project(
        json!([
            {"name":"_x", "offset_slot":8192},
            {"name":"_y", "offset_slot":"0X002008", "storage":{"kind":"vector_register", "getter":8200}},
            {"name":"_ok"}
        ]),
        json!([
            {"selector":"x", "imp":8192, "body_status":"unverified", "backing_ivar":"_x"},
            {"selector":"null", "imp":0, "backing_ivar":"_x"},
            {"selector":"unverified", "imp":8208, "body_status":"unverified",
             "field_access":{"field":"_x", "operation":"read", "instruction":"0x2014"}},
            {"selector":"y", "imp":8200, "backing_ivar":"_y"},
            {"selector":"zeroWithTarget", "imp":"0X0000", "target":8224, "backing_ivar":"_y"},
            {"selector":"ok", "imp":4100, "body_status":"skipped", "backing_ivar":"_ok"},
            {"selector":"setOk:", "imp":4104, "body_status":"not_requested", "backing_ivar":"_ok"}
        ]),
    );
    let target = Target::default();
    lock(&target.accesses).insert(
        ("0x4000".into(), "0x2000".into()),
        json!([{"field":"_x", "operation":"read", "instruction":"0x2004"}]),
    );
    let data = project.declaration(&target, "objc:1").unwrap();
    let methods = rows(&data["related"]);
    for (i, pc) in [
        "0x2000", "0x0", "0x2010", "0x2008", "0x2020", "0x1004", "0x1008",
    ]
    .iter()
    .enumerate()
    {
        let link = &methods[i];
        assert_eq!(link["id"], format!("method:objc:1:{i}"));
        let key = MethodKey::parse(link["id"].as_str().unwrap()).unwrap();
        if i < 5 {
            assert!(project.method(key, pc).is_err(), "{link}");
            assert!(link.get("address").is_none(), "{link}");
            assert!(link["detail"].as_str().unwrap().contains("仅声明"));
        } else {
            assert_eq!(link["address"], *pc);
            assert_eq!(project.method(key, pc).unwrap().1["selector"], link["name"]);
            assert_eq!(data["fields"][2]["accessors"][i - 5]["id"], link["id"]);
        }
    }
    assert_eq!(data["fields"][0]["address"], "0x2000");
    assert_eq!(data["fields"][0]["accessors"], json!([]));
    assert_eq!(data["fields"][1]["accessors"], json!([]));
}

#[test]
fn objc_storage_links_reuse_instance_rows_and_leave_types_partial() {
    let project = objc_project(
        json!([
            {"name":"notify", "offset":8, "size":8, "storage":{"kind":"opaque_pointer"}},
            {"name":"bits", "offset":16, "size":16, "storage":{
                "kind":"vector_register", "register":"q0", "getter":"0X001000"}},
            {"name":"header", "offset":32, "size":16, "storage":{"kind":"anonymous_record", "members":[
                {"name":"flag", "offset":0, "size":1},
                {"name":"retain", "offset":8, "size":8, "spelling":"opaque_pointer",
                 "getter":4100, "setter":4104}
            ]}},
            {"name":"typed", "swift_type":"Swift.Int", "storage":{"kind":"opaque_pointer"}}
        ]),
        json!([
            {"imp":4092},
            {"selector":"channels", "imp":4096},
            {"selector":"readRetain", "imp":"0x1004"},
            {"selector":"writeRetain:", "imp":"0x1008"},
            {"selector":"readNotify", "imp":4108, "backing_ivar":"notify"}
        ]),
    );
    let target = Target::default();
    let cold = project.declaration(&target, "objc:1").unwrap();
    assert_eq!(cold["fields"][1]["accessors"][0]["id"], "method:objc:1:1");
    lock(&target.accesses).insert(
        ("0x4000".into(), "0x1000".into()),
        json!([{"field":"bits", "operation":"read", "instruction":"0x1000"}]),
    );
    let data = project.declaration(&target, "objc-owner:0x4000").unwrap();
    let fields = rows(&data["fields"]);
    let details: Vec<_> = fields
        .iter()
        .map(|f| f["detail"].as_str().unwrap())
        .collect();
    assert!(details[0].contains("原型未知"));
    assert_eq!(fields[0]["accessors"][0]["name"], "readNotify");
    assert!(details[1].contains("向量寄存器 q0") && details[1].contains("元素类型未知"));
    for part in [
        "匿名结构体",
        "2 个成员",
        "flag +0x0",
        "retain +0x8",
        "原型未知",
        "+0x20",
        "16 B",
    ] {
        assert!(details[2].contains(part), "{}", details[2]);
    }
    assert_eq!(details[3], "Swift.Int");
    assert_eq!(rows(&fields[1]["accessors"]).len(), 1);
    assert_eq!(rows(&fields[2]["accessors"]).len(), 2);
    for (field, n, index, detail) in [
        (1, 0, 1, "读取 bits @ 0x1000"),
        (2, 0, 2, "读取 header.retain"),
        (2, 1, 3, "写入 header.retain"),
    ] {
        let link = &fields[field]["accessors"][n];
        assert_eq!(link["id"], format!("method:objc:1:{index}"));
        assert!(link["detail"].as_str().unwrap().contains(detail));
        assert!(rows(&data["related"]).contains(link));
        let key = MethodKey::parse(link["id"].as_str().unwrap()).unwrap();
        let (owner, method) = project
            .method(key, link["address"].as_str().unwrap())
            .unwrap();
        assert_eq!(owner["name"], "Packet");
        assert_eq!(method["selector"], link["name"]);
    }
}

#[test]
fn objc_storage_rejects_conflicting_or_non_instance_evidence() {
    let project = objc_project(
        json!([
            {"name":"raw", "storage":{"kind":"anonymous_record", "members":[
                {"name":"other", "getter":"0x2000", "setter":"0x3000"},
                {"name":"conflict", "getter":4096, "setter":"0x1000"},
                {"name":"bound", "getter":4100, "setter":4104},
                {"name":"invalid", "getter":0, "setter":4108}
            ]}},
            {"name":"known", "decoded_type":"int"},
            {"name":"typed", "decoded_type":"double", "storage":{"kind":"vector_register", "getter":4112}},
            {"name":"duplicate"},
            {"name":"duplicate", "storage":{"kind":"vector_register", "getter":4116}}
        ]),
        json!([
            {"selector":"both", "imp":4096},
            {"selector":"bound", "imp":4100, "backing_ivar":"known"},
            {"selector":"observed:", "imp":4104, "field_access":{"field":"known", "operation":"write"}},
            {"selector":"null", "imp":0},
            {"selector":"mismatch:", "imp":4108, "target":"0x9999"},
            {"selector":"typed", "imp":4112},
            {"selector":"duplicate", "imp":4116}
        ]),
    );
    let data = project.declaration(&Target::default(), "objc:1").unwrap();
    let fields = rows(&data["fields"]);
    assert_eq!(fields[0]["accessors"], json!([]));
    assert_eq!(rows(&fields[1]["accessors"]).len(), 2);
    assert_eq!(fields[2]["accessors"], json!([]));
    assert_eq!(fields[2]["detail"], "double");
    assert_eq!(fields[3]["accessors"], json!([]));
    assert_eq!(fields[4]["accessors"], json!([]));
}

#[test]
fn objc_storage_does_not_override_incompatible_member_observations() {
    let project = objc_project(
        json!([{"name":"header", "offset":32, "size":16, "storage":{
            "kind":"anonymous_record", "members":[{"name":"slot", "offset":8, "size":8, "getter":4096}]
        }}]),
        json!([{"selector":"readSlot", "imp":4096}]),
    );
    let target = Target::default();
    for (operation, offset, size, matches) in [
        ("read", 40, 8, true),
        ("read", 32, 8, false),
        ("read", 40, 4, false),
        ("write", 40, 8, false),
    ] {
        lock(&target.accesses).insert(
            ("0x4000".into(), "0x1000".into()),
            json!([{"field":"header", "operation":operation, "offset":offset, "size":size, "instruction":"0x1004"}]),
        );
        let data = project.declaration(&target, "objc:1").unwrap();
        let links = rows(&data["fields"][0]["accessors"]);
        assert_eq!(links.len(), 1);
        let detail = links[0]["detail"].as_str().unwrap();
        assert!(detail.contains("@ 0x1004"));
        assert_eq!(detail.contains("header.slot"), matches);
    }
}

#[test]
fn objc_storage_checks_hidden_imp_aliases_but_keeps_distinct_property_links() {
    let mut methods = vec![
        json!({"selector":"one", "imp":4096, "backing_ivar":"ptr"}),
        json!({"selector":"two", "imp":"0x1000", "backing_ivar":"ptr"}),
        json!({"selector":"visible", "imp":4100}),
    ];
    methods.resize(512, Value::Null);
    methods.push(json!({"selector":"hidden", "imp":"0x1004"}));
    let project = objc_project(
        json!([
            {"name":"ptr", "storage":{"kind":"opaque_pointer"}},
            {"name":"bits", "storage":{"kind":"vector_register", "register":"xmm0", "getter":4100}}
        ]),
        Value::Array(methods),
    );
    let data = project.declaration(&Target::default(), "objc:1").unwrap();
    let fields = rows(&data["fields"]);
    let links = rows(&fields[0]["accessors"]);
    assert_eq!(links.len(), 2);
    assert_ne!(links[0]["id"], links[1]["id"]);
    assert_eq!(links[0]["address"], links[1]["address"]);
    assert!(fields[1]["detail"].as_str().unwrap().contains("xmm0"));
    assert_eq!(fields[1]["accessors"], json!([]));
}

fn large_packet(bound: bool) -> Project {
    let mut fields = Vec::new();
    let mut methods = Vec::new();
    for i in 0..512 {
        let name = format!("word{i}");
        fields.push(json!({"name":name}));
        let mut m = json!({"selector":name, "imp":0x5000 + 4 * i});
        if bound {
            m["backing_ivar"] = json!(name);
        }
        methods.push(m);
    }
    fields.push(json!({"name":"bits", "offset":4096, "size":16,
        "storage":{"kind":"vector_register", "register":"xmm0", "getter":"0X001000"}}));
    methods.push(json!({"selector":"readBits", "imp":4096}));
    objc_project(Value::Array(fields), Value::Array(methods))
}

#[test]
fn objc_late_storage_field_and_method_keep_original_indices_and_limits() {
    let project = large_packet(false);
    let target = Target::default();
    let decl = project.declaration(&target, "objc-owner:0x4000").unwrap();
    assert_eq!(rows(&decl["related"]).len(), 512);
    assert_eq!(decl["related"][511]["id"], "method:objc:1:511");
    assert_eq!(rows(&decl["fields"]).len(), 512);
    let bits = &decl["fields"][511];
    assert_eq!(bits["id"], "field:objc:1:512");
    let links = rows(&bits["accessors"]);
    assert_eq!(links.len(), 1);
    let link = &links[0];
    assert_eq!(link["id"], "method:objc:1:512");
    assert_eq!(link["name"], "readBits");
    assert_eq!(link["address"], "0x1000");
    assert!(link["detail"].as_str().unwrap().contains("存储证据"));
    let key = MethodKey::parse(link["id"].as_str().unwrap()).unwrap();
    assert!(project.method(key, "0x1004").is_err());
    let selected = project.method(key, "0x1000").unwrap();
    let method = project.method_links(&target, key, selected, None, &[]);
    assert_eq!(method.fields.len(), 512);
    assert_eq!(method.fields[511], *bits);
    assert_eq!(method.related[0]["id"], "objc:1");
    assert_eq!(json!(method.warnings), decl["warnings"]);
}

#[test]
fn objc_hidden_aliases_and_conflicting_fields_do_not_create_backlinks() {
    let mut project = large_packet(false);
    let target = Target::default();
    let access = json!([{"field":"bits", "operation":"read", "instruction":"0x1004"}]);
    lock(&target.accesses).insert(("0x4000".into(), "0x1000".into()), access.clone());
    let hits = json!([{"name":"bits", "id":"access:0x1004:0"}]);
    let method = |project: &Project| {
        let key = MethodKey::parse("method:objc:1:512").unwrap();
        project.method_links(
            &target,
            key,
            project.method(key, "0x1000").unwrap(),
            Some(("objc", "0x4000".into(), rows(&access))),
            rows(&hits),
        )
    };
    let bits = |project: &Project| method(project).fields.pop().unwrap();
    assert_eq!(bits(&project)["accessors"][0]["id"], "method:objc:1:512");
    project.index["declarations"][1]["methods"]["instance"][0]["imp"] = json!("0X001000");
    assert_eq!(bits(&project)["accessors"], json!([]));
    let decl = project.declaration(&target, "objc:1").unwrap();
    assert!(
        rows(&decl["fields"])
            .iter()
            .all(|f| rows(&f["accessors"]).is_empty())
    );
    project.index["declarations"][1]["methods"]["instance"][0]["imp"] = json!(8192);
    project.index["declarations"][1]["ivars"][0]["name"] = json!("bits");
    let page = method(&project);
    assert_eq!(page.fields.len(), 512);
    assert_eq!(page.fields[0], hits[0]);
    assert!(page.fields.iter().all(|f| rows(&f["accessors"]).is_empty()));
}

#[test]
fn objc_method_page_keeps_selected_backlink_when_one_field_has_513_methods() {
    let methods: Vec<_> = (0..513)
        .map(|i| {
            json!({
                "selector":format!("read{i}"), "imp":0x1000 + 4 * i, "backing_ivar":"word"
            })
        })
        .collect();
    let project = objc_project(json!([{"name":"word"}]), Value::Array(methods));
    let key = MethodKey::parse("method:objc:1:512").unwrap();
    let selected = project.method(key, "0x1800").unwrap();
    let page = project.method_links(&Target::default(), key, selected, None, &[]);
    let links = rows(&page.fields[0]["accessors"]);
    assert_eq!(links.len(), 512);
    assert_eq!(links[0]["id"], "method:objc:1:512");
    assert_eq!(links[0]["address"], "0x1800");
    assert!(page.warnings.iter().any(|w| w.contains("512 个访问方法")));
}

#[cfg(unix)]
#[test]
fn query_keeps_live_hits_and_project_warnings_with_full_lists_and_cache() {
    use crate::{
        engine::{Engine, Job},
        query,
        state::Prepared,
    };
    use std::{os::unix::fs::PermissionsExt, sync::Arc};

    let mut project = large_packet(true);
    project.index["warnings"] = json!((0..8).map(|n| format!("index {n}")).collect::<Vec<_>>());
    // Leave all 512 earlier fields linked. Only the current query identifies bits.
    project.index["declarations"][1]["ivars"][512]["storage"] = Value::Null;
    let target = Target::default();
    *lock(&target.swift) = Some(Arc::new(project));
    lock(&target.accesses)
        .extend((0..8192).map(|n| (("0x8000".into(), format!("{n:#x}")), json!([]))));
    let work = tempfile::tempdir().unwrap();
    let bin = work.path().join("fixture");
    // Exercise query::view with a fixed decompile response and no target binary.
    fs::write(&bin, r#"#!/bin/sh
[ "$1" = decompile ] || exit 1
printf '%s\n' '{"pseudocode":"return bits;", "warnings":["native note"], "method_view":{
    "kind":"objc_field_access", "text":"return self.bits;", "owner_address":16384, "entry":4096,
    "field_accesses":[{"field":"bits", "operation":"read", "instruction":"0x1004", "offset":4096},
                      {"field":"absent", "operation":"write", "instruction":"0x1008", "offset":4112}]}}'
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let engine = Engine::new(bin, work.path().to_owned()).unwrap();
    let job = Job::new(&engine, Default::default());
    let binary = Prepared {
        id: "fixture".into(),
        image: json!({"format":"macho"}),
        overview: Value::Null,
    };
    let request = serde_json::from_value(
        json!({"id":"fixture", "operation":"view", "view":"decompile",
        "item":{"kind":"method", "id":"method:objc:1:512", "address":"0x1000"}}),
    )
    .unwrap();
    let view = query::view(&job, &target, &binary, &request).unwrap();
    assert_eq!(rows(&view["fields"]).len(), 512);
    assert_eq!(view["fields"][0]["id"], "access:0x1008:1");
    let bits = &view["fields"][511];
    assert_eq!(bits["id"], "field:objc:1:512");
    assert_eq!(bits["accessors"][0]["id"], "method:objc:1:512");
    assert!(
        bits["accessors"][0]["detail"]
            .as_str()
            .unwrap()
            .contains("读取 bits @ 0x1004")
    );
    assert_eq!(lock(&target.accesses).len(), 8192);
    for note in ["native note", "index 7", "512 个方法", "512 个字段"] {
        assert!(
            rows(&view["warnings"])
                .iter()
                .any(|w| w.as_str().unwrap().contains(note)),
            "{note}"
        );
    }
}

#[test]
fn swift_late_field_uses_original_layout_and_only_this_owners_observations() {
    let mut fields: Vec<_> = (0..512)
        .map(|i| json!({"name":format!("item{i}")}))
        .collect();
    fields.push(json!({"name":"pair", "offset_slot":12288, "type_name":{
        "state":"swift", "demangled":"Box.Pair", "accessor":{"function":4128}
    }}));
    let offsets: Vec<_> = (0..513).map(|i| 8 * i).collect();
    let project = Project {
        workspace: tempfile::tempdir().unwrap(),
        qt: false,
        index: json!({"declarations":[{
            "name":"Box", "kind":"class", "descriptor":"0x4000", "fields":fields,
            "value_layout":{"offsets":offsets}, "methods":[
                {"synthetic_name":"getter_0", "instance":true, "target":"0x1100"}
            ]
        }]}),
    };
    let target = Target::default();
    let key = MethodKey::parse("method:swift:0:0").unwrap();
    let selected = project.method(key, "0x1100").unwrap();
    let access = json!([{"field":"pair", "operation":"read", "instruction":"0x1104"}]);
    let hits = json!([{"name":"pair", "id":"access:0x1104:0"}]);
    let for_owner = |owner: &str| {
        project.method_links(
            &target,
            key,
            selected,
            Some(("swift", owner.to_owned(), rows(&access))),
            rows(&hits),
        )
    };
    let page = for_owner("0x4000");
    assert_eq!(page.fields.len(), 512);
    let pair = &page.fields[511];
    assert_eq!(pair["id"], "field:swift:0:512");
    assert_eq!(pair["detail"], "Box.Pair · +0x1000");
    assert_eq!(pair["accessors"][0]["id"], "method:swift:0:0");
    assert_eq!(pair["accessors"][1]["address"], "0x1020");
    let other = for_owner("0x4004");
    assert_eq!(other.fields, rows(&hits));
    assert!(other.warnings.iter().any(|w| w.contains("不匹配")));
}

#[test]
fn swift_fields_append_proven_code_links_after_methods() {
    let workspace = tempfile::tempdir().unwrap();
    let tree = workspace.path().join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("Box.swift"), "class Box {}\n").unwrap();
    let project = Project {
        workspace,
        qt: false,
        index: json!({"declarations":[{
            "kind":"class", "name":"Box", "path":"Box.swift", "descriptor":"0x4000",
            "fields":[
                {"name":"pair", "offset_slot":12288, "type_name":{
                    "state":"swift", "demangled":"Box.Pair", "accessor":{
                        "function":4096, "helper":"0X001020", "type_ref":8192, "record":8200
                    }
                }},
                {"name":"other", "type_name":{"state":"swift", "accessor":{
                    "function":4160, "helper":4128, "type_ref":8216
                }}}
            ],
            "methods":[{"synthetic_name":"getter_0", "instance":true, "target":"0x1100",
                "field_access":{"field":"pair", "operation":"read", "instruction":"0x1104"}}]
        }]}),
    };
    let data = project
        .declaration(&Target::default(), "swift-owner:0x4000")
        .unwrap();
    let field = &data["fields"][0];
    assert_eq!(field["detail"], "Box.Pair");
    assert_eq!(field["address"], "0x3000");
    let links = rows(&field["accessors"]);
    assert_eq!(links.len(), 3);
    assert_eq!(links[0]["kind"], "method");
    assert_eq!(links[0]["id"], "method:swift:0:0");
    assert_eq!(links[0], data["related"][0]);
    for (link, name, address) in [
        (&links[1], "类型访问器", "0x1000"),
        (&links[2], "元数据辅助函数", "0x1020"),
    ] {
        assert_eq!(link["kind"], "instruction");
        assert_eq!(link["name"], name);
        assert_eq!(link["address"], address);
        assert!(MethodKey::parse(link["id"].as_str().unwrap()).is_none());
    }
    assert_ne!(links[1]["id"], links[2]["id"]);
    // Two different fields may legitimately use the same helper.
    let other = rows(&data["fields"][1]["accessors"]);
    assert_eq!(other.len(), 2);
    assert_eq!(other[1]["address"], links[2]["address"]);
}

#[test]
fn swift_type_links_exclude_partial_invalid_and_data_addresses() {
    let links = |state: &str, function: Value, helper: Value| {
        let field = json!({"offset_slot":12288, "type_name":{"state":state, "accessor":{
            "function":function, "helper":helper, "type_ref":"0x2000", "record":8200
        }}});
        let mut result = Vec::new();
        append_swift_type_links(&field, &mut result);
        result
    };
    for state in ["swift_partial", "unknown", ""] {
        assert!(links(state, json!(4096), json!(4128)).is_empty());
    }
    for invalid in [
        json!(null),
        json!(0),
        json!("0x0"),
        json!(-1),
        json!("0x10000000000000000"),
        json!("invalid"),
        json!(8192),
        json!("0x2008"),
        json!("0x3000"),
    ] {
        assert!(links("swift", invalid.clone(), json!(4128)).is_empty());
        let only = links("swift", json!(4096), invalid);
        assert_eq!(only.len(), 1);
        assert_eq!(only[0]["name"], "类型访问器");
    }
    assert_eq!(links("swift", json!(4096), json!("0X001000")).len(), 1);
    let project = objc_project(
        json!([{"name":"slot", "type_name":{"state":"swift", "accessor":{"function":4096}}}]),
        json!([]),
    );
    let data = project.declaration(&Target::default(), "objc:1").unwrap();
    assert_eq!(data["fields"][0]["accessors"], json!([]));
}
