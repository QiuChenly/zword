use super::*;
use serde_json::json;
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};

fn ipc(
    webview: &tauri::WebviewWindow<MockRuntime>,
    cmd: &str,
    body: Value,
) -> std::result::Result<Value, Value> {
    get_ipc_response(
        webview,
        tauri::webview::InvokeRequest {
            cmd: cmd.to_owned(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: tauri::ipc::InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.into(),
        },
    )
    .map(|v| v.deserialize::<Value>().unwrap())
}

#[test]
#[ignore = "requires opt-in self-built x86_64 program, Xcode and Unicorn"]
fn live_ipc() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = PathBuf::from(std::env::var_os("ZWORD_TEST_ENGINE").unwrap());
    let program = PathBuf::from(std::env::var_os("ZWORD_TEST_PROGRAM").unwrap());
    let host = Arc::new(Host::new(
        Engine::new(bin, scratch.path().join("engine")).unwrap(),
    ));
    let app = mock_builder()
        .manage(host.clone())
        .invoke_handler(tauri::generate_handler![open_input, analyze])
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "live", Default::default())
        .build()
        .unwrap();
    let open = |path: &PathBuf| {
        host.allow(path.clone());
        ipc(&window, "open_input", json!({"path":path})).unwrap()["id"].clone()
    };
    let analyze = |request: Value| ipc(&window, "analyze", json!({"request":request}));
    let file = open(&program);
    let summary = analyze(json!({"operation":"prepare","id":file})).unwrap();
    assert!(summary.get("liveEntry").is_none());
    assert!(summary.get("liveModel").is_none());
    assert!(summary.get("liveCases").is_none());
    assert_eq!(summary["traceBackend"], "Unicorn");

    // Walk the entry's call graph and pick the first function with a complete
    // static graph and no calls: the recorder stops at calls, and breakpoints
    // come from this graph's instruction listing, never from symbol names.
    let pick_target = |file: &Value, entry_point: &str| -> (String, Value) {
        let mut queue = std::collections::VecDeque::from([entry_point.to_owned()]);
        let mut seen = std::collections::HashSet::from([entry_point.to_owned()]);
        let mut visited = 0;
        while let Some(address) = queue.pop_front() {
            if address != entry_point {
                let view = analyze(json!({"operation":"view","id":file,"section":"functions","view":"decompile",
                    "item":{"kind":"function","address":address,"id":address}}));
                if let Ok(view) = view {
                    let graph = &view["graph"];
                    if graph["status"] == "complete"
                        && graph["instructions"].as_u64().is_some_and(|n| (8..=4096).contains(&n))
                    {
                        let listing = analyze(json!({"operation":"view","id":file,"section":"functions","view":"assembly",
                            "item":{"kind":"function","address":address,"id":address},"graph":graph.clone()}));
                        if let Ok(listing) = listing
                            && !listing["text"]
                                .as_str()
                                .unwrap_or_default()
                                .lines()
                                .any(|line| line.contains(" call ") || line.contains("\tcall "))
                        {
                            return (address, listing);
                        }
                    }
                }
            }
            if visited >= 48 {
                continue;
            }
            visited += 1;
            let callees = analyze(json!({"operation":"view","id":file,"section":"functions","view":"callees",
                "item":{"kind":"function","address":address,"id":address},"limit":128}));
            if let Ok(callees) = callees {
                for row in state::rows(&callees["related"]) {
                    if let Some(next) = row["address"].as_str()
                        && seen.insert(next.to_owned())
                    {
                        queue.push_back(next.to_owned());
                    }
                }
            }
        }
        panic!("a complete call-free function graph");
    };
    let entry_point = summary["entry"].as_str().unwrap_or_default().to_owned();
    let (entry, listing) = pick_target(&file, &entry_point);
    let sites: Vec<String> = state::rows(&listing["sites"])
        .iter()
        .filter_map(|row| row[0].as_str().map(str::to_owned))
        .collect();
    assert!(sites.len() >= 8, "{listing:#}");
    assert_eq!(sites[0], entry);
    // The target is a plain program: `main(argc, argv)` reads four numbers.
    let args = json!(["6","196610","327684","31"]);
    let debug = |id: &Value, query: Value| {
        analyze(json!({"operation":"debug","id":id,"item":{"address":entry},"query":query.to_string()}))
    };
    let call = |id: &Value, session: &str, action: &str, address: Option<&str>| {
        let mut query = json!({"session":session,"action":action});
        if let Some(address) = address {
            query["address"] = json!(address);
        }
        debug(id, query)
    };
    let launch = |id: &Value, session: &str, address: &str, recording: Option<&Value>, label: &str| {
        let mut query = json!({"session":session,"action":"launch","address":address,"args":args,"label":label});
        if let Some(recording) = recording {
            query["recording"] = recording.clone();
        }
        debug(id, query)
    };

    // No session yet: the saved-record listing is empty and an old session is gone.
    let empty = call(&file, "none", "snapshot", None).unwrap();
    assert_eq!(empty["state"], "exited");
    assert_eq!(state::rows(&empty["recordings"]).len(), 0);
    assert!(call(&file, "none", "record", None).is_err());
    assert!(call(&file, "none", "continue", Some(&sites[2])).is_err());

    // Record 1: interior breakpoint.
    let mid = &sites[sites.len() / 2];
    let ready = launch(&file, "a", &entry, None, "中段").unwrap();
    assert_eq!(ready["state"], "ready");
    assert!(ready["pid"].as_u64().is_some_and(|p| p > 0));
    assert!(ready["registers"].as_object().is_some_and(|m| !m.is_empty()));
    assert!(call(&file, "a", "record", None).is_err(), "record before a stop");
    assert!(call(&file, "stale", "continue", Some(mid.as_str())).is_err(), "another session cannot drive this one");
    let set = call(&file, "a", "breakpoint", Some(mid.as_str())).unwrap();
    assert_eq!(set["state"], "set");
    assert_eq!(set["address"], mid.as_str());
    assert!(set["locations"].as_u64().is_some_and(|n| n >= 1), "{set}");
    let stopped = call(&file, "a", "continue", None).unwrap();
    assert_eq!(stopped["state"], "stopped", "{stopped}");
    assert_eq!(stopped["pc"], mid.as_str());
    let snapshot = call(&file, "a", "snapshot", None).unwrap();
    assert_eq!(snapshot["state"], "stopped");
    assert_eq!(snapshot["pc"], mid.as_str());
    assert!(snapshot["registers"].as_object().is_some_and(|m| m.contains_key("rsp")));
    let regions = state::rows(&snapshot["regions"]);
    assert!(!regions.is_empty());
    assert!(regions.iter().all(|r| r["data"].as_str().is_some_and(|d| d.len() % 2 == 0)));
    assert!(snapshot["truncated"].is_boolean());
    let recorded = call(&file, "a", "record", None).unwrap();
    assert_eq!(recorded["state"], "recorded");
    assert_eq!(recorded["pc"], mid.as_str());
    assert_eq!(recorded["entry"], entry.as_str());
    assert_eq!(recorded["binaryId"], summary["binaryId"]);
    let steps = state::rows(&recorded["steps"]);
    assert!((1..=2048).contains(&steps.len()), "{}", steps.len());
    assert_eq!(steps[0]["pc"], mid.as_str());
    assert!(recorded["registers"].as_object().is_some_and(|m| !m.is_empty()));
    assert!(!state::rows(&recorded["regions"]).is_empty());
    assert_eq!(state::rows(&recorded["recordings"]).len(), 1);
    assert_eq!(recorded["label"], "中段");
    let first = recorded["recording"].clone();
    assert!(crate::recordings::valid_key(first.as_str().unwrap(), 32));
    // Recording ended the session: the worker is gone.
    assert!(call(&file, "a", "continue", None).is_err());
    let replay = debug(&file, json!({"action":"replay","session":"r","recording":first.clone()})).unwrap();
    assert_eq!(replay["replay"]["equal"], true, "{}", replay["replay"]["detail"]);
    assert_eq!(replay["replay"]["matched"], steps.len());
    assert_eq!(replay["replay"]["total"], steps.len());
    assert!(replay["replay"]["steps"].as_array().unwrap().len() == steps.len());
    let steps = state::rows(&recorded["steps"]);

    // Record 2: the function entry. A different breakpoint and label is a new
    // record even when the label matches an existing one.
    let ready = launch(&file, "b", &entry, None, "中段").unwrap();
    assert_eq!(ready["state"], "ready");
    call(&file, "b", "breakpoint", Some(&entry)).unwrap();
    let hit = call(&file, "b", "continue", None).unwrap();
    assert_eq!(hit["pc"], entry.as_str());
    let at_entry = call(&file, "b", "record", None).unwrap();
    assert_eq!(state::rows(&at_entry["recordings"]).len(), 2);
    assert_ne!(at_entry["recording"], first);
    assert_eq!(at_entry["label"], "中段");
    let replay_entry = debug(&file, json!({"action":"replay","session":"r","recording":at_entry["recording"].clone()})).unwrap();
    assert_eq!(replay_entry["replay"]["equal"], true, "{}", replay_entry["replay"]["detail"]);
    assert!(state::rows(&at_entry["steps"]).len() > steps.len());

    // Record 3: another interior breakpoint.
    let other = &sites[3];
    launch(&file, "c", &entry, None, "另一处").unwrap();
    call(&file, "c", "breakpoint", Some(other)).unwrap();
    assert_eq!(call(&file, "c", "continue", None).unwrap()["pc"], other.as_str());
    let third = call(&file, "c", "record", None).unwrap();
    assert_eq!(state::rows(&third["recordings"]).len(), 3);
    assert_ne!(third["recording"], first);
    let replay_third = debug(&file, json!({"action":"replay","session":"r","recording":third["recording"].clone()})).unwrap();
    assert_eq!(replay_third["replay"]["equal"], true, "{}", replay_third["replay"]["detail"]);
    println!(
        "entry {} steps, interior {} and {} steps replayed from saved snapshots",
        state::rows(&at_entry["steps"]).len(),
        steps.len(),
        state::rows(&third["steps"]).len()
    );

    // The list and get actions read the saved records; reopening the file
    // shows the same records because the store is keyed by the opened path.
    let list = debug(&file, json!({"action":"list","session":"x"})).unwrap();
    assert_eq!(state::rows(&list["recordings"]).len(), 3);
    assert!(state::rows(&list["recordings"]).iter().all(|r| r["compatible"] == true
        && r["entry"] == entry.as_str()
        && r["steps"].as_u64().is_some()));
    let reopened = open(&program);
    let got = debug(&reopened, json!({"action":"get","session":"x","recording":first.clone()})).unwrap();
    assert_eq!(got["recording"], first);
    assert_eq!(got["steps"], recorded["steps"]);
    let mount = call(&reopened, "fresh", "snapshot", None).unwrap();
    assert_eq!(mount["state"], "recorded");
    assert_eq!(state::rows(&mount["recordings"]).len(), 3);

    // Mutating one saved step is detected at that step.
    let project = std::fs::read_dir(host.engine.work.join("recordings"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = project.join(format!("{}.json", first.as_str().unwrap()));
    let mut edited: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let last = edited["steps"].as_array().unwrap().len() - 1;
    edited["steps"][last]["pc"] = json!(format!("{:#x}", 0xdead_beefu64));
    std::fs::write(&path, serde_json::to_vec(&edited).unwrap()).unwrap();
    let changed = debug(&file, json!({"action":"replay","session":"r","recording":first.clone()})).unwrap();
    assert_eq!(changed["replay"]["equal"], false);
    assert_eq!(changed["replay"]["matched"], last);
    assert!(changed["replay"]["detail"].as_str().unwrap_or_default().contains(&format!("第 {} 步", last + 1)), "{changed}");

    // Explicit re-record replaces only the selected record; the others stay.
    let launched = launch(&file, "replace", &entry, Some(&first), "再试一次").unwrap();
    assert_eq!(launched["state"], "ready");
    call(&file, "replace", "breakpoint", Some(other)).unwrap();
    assert_eq!(call(&file, "replace", "continue", None).unwrap()["pc"], other.as_str());
    let replaced = call(&file, "replace", "record", None).unwrap();
    assert_eq!(replaced["recording"], first);
    assert_eq!(replaced["label"], "再试一次");
    assert_eq!(state::rows(&replaced["recordings"]).len(), 3);
    assert_eq!(state::rows(&replaced["steps"]).len(), state::rows(&third["steps"]).len());
    assert_eq!(
        debug(&file, json!({"action":"replay","session":"r","recording":first.clone()})).unwrap()["replay"]["equal"],
        true
    );

    // Stop ends the session and drops the process; a stopped session is gone.
    assert_eq!(call(&file, "idle", "stop", None).unwrap()["state"], "exited");
    assert!(launch(&file, "idle", &entry, None, "").is_err());
    launch(&file, "e", &entry, None, "").unwrap();
    assert_eq!(call(&file, "e", "stop", None).unwrap()["state"], "exited");
    assert!(call(&file, "e", "continue", None).is_err());
    // The empty label defaults to a generated name; the name is not an identity.
    launch(&file, "f", &entry, None, "").unwrap();
    call(&file, "f", "breakpoint", Some(&entry)).unwrap();
    call(&file, "f", "continue", None).unwrap();
    let named = call(&file, "f", "record", None).unwrap();
    assert!(named["label"].as_str().unwrap().starts_with("录制 · "));
    assert_eq!(state::rows(&named["recordings"]).len(), 4);

    // A slice that is not x86_64 Mach-O cannot be debugged or replayed, but
    // its records list is still readable.
    let arm = scratch.path().join("arm64.dylib");
    assert!(
        std::process::Command::new("xcrun")
            .args(["clang", "-arch", "arm64", "-dynamiclib", "-o"])
            .arg(&arm)
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/assembly-fixture.S"))
            .status()
            .unwrap()
            .success()
    );
    let arm_id = open(&arm);
    let arm_summary = analyze(json!({"operation":"prepare","id":arm_id})).unwrap();
    assert!(arm_summary.get("traceBackend").is_none());
    let refused = debug(&arm_id, json!({"action":"launch","session":"arm","address":entry,"args":args.clone()}));
    let message = refused.expect_err("arm64 slice cannot be launched");
    assert!(message.as_str().is_some_and(|m| m.contains("x86_64")), "{message}");
    assert_eq!(state::rows(&debug(&arm_id, json!({"action":"list","session":"x"})).unwrap()["recordings"]).len(), 0);

    if let Some(other_program) = std::env::var_os("ZWORD_TEST_OTHER_PROGRAM").map(PathBuf::from) {
        let second = open(&other_program);
        let info = analyze(json!({"operation":"prepare","id":second})).unwrap();
        assert_ne!(info["binaryId"], summary["binaryId"]);
        let (entry_b, _) = pick_target(&second, info["entry"].as_str().unwrap_or_default());
        let b_call = |action: &str, recording: Option<&Value>, label: &str, address: Option<&str>| {
            let mut query = json!({"session":"project-b","action":action,"address":address.unwrap_or(&entry_b),
                "label":label,"args":args});
            if let Some(recording) = recording {
                query["recording"] = recording.clone();
            }
            analyze(json!({"operation":"debug","id":second,"item":{"address":entry_b},"query":query.to_string()}))
        };
        // Another project cannot read this project's record.
        assert!(b_call("get", Some(&first), "", None).is_err());
        assert!(b_call("replay", Some(&first), "", None).is_err());
        assert_eq!(state::rows(&b_call("list", None, "", None).unwrap()["recordings"]).len(), 0);
        assert_eq!(b_call("launch", None, "", None).unwrap()["state"], "ready");
        assert_eq!(b_call("breakpoint", None, "", Some(&entry_b)).unwrap()["state"], "set");
        assert_eq!(b_call("continue", None, "", None).unwrap()["pc"], entry_b.as_str());
        let b = b_call("record", None, "再试一次", None).unwrap();
        assert_eq!(state::rows(&b["recordings"]).len(), 1);
        assert_eq!(
            b_call("replay", Some(&b["recording"]), "", None).unwrap()["replay"]["equal"],
            true
        );
        // Project A's store is untouched.
        let again = debug(&file, json!({"action":"get","session":"x","recording":first.clone()})).unwrap();
        assert_eq!(again["label"], "再试一次");
        assert_eq!(state::rows(&again["recordings"]).len(), 4);
        println!("second program kept its own store; the first project still has 4 recordings");
    }
}

#[test]
fn addresses_are_lossless() {
    assert_eq!(
        state::hex(&json!(u64::MAX)),
        Some("0xffffffffffffffff".to_owned())
    );
    for invalid in [
        "--help",
        "0x1; echo bad",
        "../path",
        "-1",
        "0x10000000000000000",
    ] {
        assert!(state::hex(&json!(invalid)).is_none());
    }
}

#[test]
fn app_bundle_is_confined() {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("Demo.app");
    let mac = app.join("Contents/MacOS");
    std::fs::create_dir_all(&mac).unwrap();
    let info = app.join("Contents/Info.plist");
    std::fs::write(mac.join("Demo"), b"fixture").unwrap();
    for name in ["Demo", "../Demo", "/bin/sh"] {
        plist::to_file_xml(&info, &json!({"CFBundleExecutable":name})).unwrap();
        assert_eq!(engine::resolve_input(&app).is_ok(), name == "Demo");
    }
}

// Use the exact thin inputs from check_storage.py. Compare the interactive
// links with the independent, declarations-only exports from that run.
fn check_storage_links(
    window: &tauri::WebviewWindow<MockRuntime>,
    host: &Host,
    root: &std::path::Path,
) {
    let open = |path: PathBuf, section: &str, owner: &str| {
        host.allow(path.clone());
        let file = ipc(window, "open_input", json!({"path":path})).unwrap();
        let id = &file["id"];
        let list = ipc(
            window,
            "analyze",
            json!({"request":{"id":id,"operation":"list","section":section}}),
        )
        .unwrap();
        let item = state::rows(&list["items"])
            .iter()
            .find(|row| row["name"] == owner)
            .unwrap();
        let decl = ipc(window, "analyze", json!({"request":{"id":id,"operation":"view","view":"declaration","section":section,"item":item}})).unwrap();
        (id.clone(), decl)
    };
    for arch in ["x86_64", "arm64"] {
        for version in [13, 15] {
            let dir = root.join(format!("{arch}-{version}/Composite"));
            let owner = "RecordShapes.CompositeStorage";
            let (id, decl) = open(dir.join("Sample.dylib"), "swift", owner);
            let index: Value =
                serde_json::from_slice(&std::fs::read(dir.join("Project/index.json")).unwrap())
                    .unwrap();
            let class = state::rows(&index["declarations"])
                .iter()
                .find(|row| row["name"] == owner)
                .unwrap();
            let fields = state::rows(&decl["fields"]);
            assert_eq!(fields.len(), 4);
            for field in fields {
                let raw = state::rows(&class["fields"])
                    .iter()
                    .find(|f| f["name"] == field["name"])
                    .unwrap();
                let evidence = &raw["type_name"]["accessor"];
                let links = state::rows(&field["accessors"]);
                for (name, key) in [("类型访问器", "function"), ("元数据辅助函数", "helper")]
                {
                    let link = links.iter().find(|l| l["name"] == name).unwrap();
                    assert_eq!(link["kind"], "instruction");
                    assert_eq!(link["address"], state::hex(&evidence[key]).unwrap());
                    let asm = ipc(window, "analyze", json!({"request":{"id":id,"operation":"view","view":"assembly","section":"swift","item":link}})).unwrap();
                    assert_eq!(asm["address"], link["address"]);
                    assert!(
                        asm["text"]
                            .as_str()
                            .unwrap()
                            .contains(link["address"].as_str().unwrap())
                    );
                }
            }
            let (_, other) = open(dir.join("OtherProvider.dylib"), "swift", owner);
            assert_eq!(state::rows(&other["fields"]).len(), 4);
            assert!(state::rows(&other["fields"]).iter().all(|f| {
                state::rows(&f["accessors"])
                    .iter()
                    .all(|l| l["kind"] != "instruction")
            }));
        }
        let dir = root.join(format!("{arch}-callbacks"));
        let (id, decl) = open(dir.join("Callbacks.dylib"), "objc", "StoragePacket");
        let index: Value =
            serde_json::from_slice(&std::fs::read(dir.join("Project/index.json")).unwrap())
                .unwrap();
        assert_eq!(index["architecture"], arch);
        let (owner, class) = state::rows(&index["declarations"])
            .iter()
            .enumerate()
            .find(|(_, c)| c["kind"] == "objc_class" && c["name"] == "StoragePacket")
            .unwrap();
        for (field, selector, operation) in [
            ("header", "readRetain", "getter"),
            ("header", "writeRetain:", "setter"),
            ("_channels", "channels", "getter"),
        ] {
            let (ordinal, method) = state::rows(&class["methods"]["instance"])
                .iter()
                .enumerate()
                .find(|(_, m)| m["selector"] == selector)
                .unwrap();
            let raw = state::rows(&class["ivars"])
                .iter()
                .find(|f| f["name"] == field)
                .unwrap();
            let storage = &raw["storage"];
            let evidence = if field == "header" {
                state::rows(&storage["members"])
                    .iter()
                    .find(|m| m["name"] == "retain")
                    .unwrap()
            } else {
                storage
            };
            assert_eq!(evidence[operation], method["imp"]);
            let row = state::rows(&decl["fields"])
                .iter()
                .find(|f| f["name"] == field)
                .unwrap();
            let link = state::rows(&row["accessors"])
                .iter()
                .find(|l| l["name"] == selector)
                .unwrap();
            assert_eq!(link["kind"], "method");
            assert_eq!(link["id"], format!("method:objc:{owner}:{ordinal}"));
            assert_eq!(link["address"], state::hex(&method["imp"]).unwrap());
            let code = ipc(window, "analyze", json!({"request":{"id":id,"operation":"view","view":"decompile","section":"objc","item":link}})).unwrap();
            assert_eq!(code["address"], link["address"]);
            assert!(
                state::rows(&code["related"])
                    .iter()
                    .any(|m| m["kind"] == "objc"
                        && m["name"] == class["name"]
                        && m["id"] == format!("objc:{owner}"))
            );
            assert!(
                !state::rows(&code["warnings"])
                    .iter()
                    .any(|w| w.as_str().is_some_and(|s| s.contains("无法补充工程信息")))
            );
            assert!(!code["text"].as_str().unwrap().trim().is_empty());
        }
        println!(
            "{arch}: 16 Swift metadata links, 8 provider fallbacks and 3 storage method links OK"
        );
    }
}

#[test]
#[ignore = "requires ZWORD_TEST_ENGINE and Xcode cross compilers"]
fn assembly_ipc() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = PathBuf::from(std::env::var_os("ZWORD_TEST_ENGINE").unwrap())
        .canonicalize()
        .unwrap();
    let host = Arc::new(Host::new(
        Engine::new(bin, scratch.path().join("engine")).unwrap(),
    ));
    let app = mock_builder()
        .manage(host.clone())
        .invoke_handler(tauri::generate_handler![open_input, analyze])
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "assembly", Default::default())
        .build()
        .unwrap();
    let mut previous = None;
    for (arch, short, long) in [("x86_64", 5, 522), ("arm64", 4, 521)] {
        let path = scratch.path().join(format!("{arch}.dylib"));
        assert!(
            std::process::Command::new("xcrun")
                .args(["clang", "-arch", arch, "-dynamiclib", "-o"])
                .arg(&path)
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../tests/assembly-fixture.S"
                ))
                .status()
                .unwrap()
                .success()
        );
        let image = std::fs::read(&path).unwrap();
        let symbols = std::process::Command::new("xcrun")
            .args(["nm", "-nU"])
            .arg(&path)
            .output()
            .unwrap();
        let table = String::from_utf8(symbols.stdout).unwrap();
        let entry = |name: &str| {
            let row = table.lines().find(|s| s.ends_with(name)).unwrap();
            usize::from_str_radix(row.split_whitespace().next().unwrap(), 16).unwrap()
        };
        host.allow(path.clone());
        let file = ipc(&window, "open_input", json!({"path":path})).unwrap();
        let read = |address: usize, view: &str, pin: &Value| {
            ipc(
                &window,
                "analyze",
                json!({"request":{"id":file["id"],"operation":"view","section":"functions","view":view,
                "item":{"address":format!("{address:#x}"),"kind":"function"},"graph":pin}}),
            )
        };
        let pointer = read(entry("_store_indirect"), "decompile", &Value::Null).unwrap();
        assert_eq!(pointer["sourceBasis"], "readable_view", "{pointer:#}");
        let readable = pointer["source"].as_str().unwrap();
        assert!(
            readable.contains("uint32_t **outputSlot") && readable.contains("**outputSlot ="),
            "{pointer:#}"
        );
        assert!(pointer["text"].as_str().unwrap().contains("uint32_t*"));
        let facts = state::rows(&pointer["parameters"][0]["facts"]);
        assert_eq!(facts.len(), 2, "{pointer:#}");
        assert!(facts[0]["detail"].as_str().unwrap().contains("读取 64 位"));
        assert!(
            facts[1]["detail"]
                .as_str()
                .unwrap()
                .contains("间接写入 32 位")
        );
        assert_eq!(
            pointer["source"].as_str().unwrap().lines().count(),
            state::rows(&pointer["sites"]).len()
        );
        let pointer_asm = read(entry("_store_indirect"), "assembly", &pointer["graph"]).unwrap();
        assert_eq!(pointer_asm["sites"][0][0], facts[0]["address"]);
        assert_eq!(pointer_asm["sites"][1][0], facts[1]["address"]);
        for (name, next, count) in [
            ("_choose_value", "_many_blocks", short),
            ("_many_blocks", "_neighbor", long),
        ] {
            let address = entry(name);
            let code = read(address, "decompile", &Value::Null).unwrap();
            let pin = &code["graph"];
            assert_eq!(pin["instructions"], count);
            assert_eq!(
                state::rows(&code["sites"]).len(),
                code["text"].as_str().unwrap().lines().count()
            );
            if name == "_many_blocks" {
                assert_eq!(pin["blocks"], 261);
                assert!(
                    state::rows(&code["sites"])
                        .iter()
                        .any(|r| state::rows(r).len() == 2)
                );
            }
            let asm = read(address, "assembly", pin).unwrap();
            assert_eq!(&asm["graph"], pin);
            let lines = asm["text"].as_str().unwrap().lines().collect::<Vec<_>>();
            assert_eq!(lines.len(), count);
            let mut pc = address;
            // Thin test dylibs have __TEXT vmaddr and fileoff zero. Compare
            // every displayed byte to the original file, including Arm order.
            for (i, line) in lines.iter().enumerate() {
                let mut parts = line.split_whitespace();
                let addr = format!("{pc:#x}");
                assert_eq!(parts.next(), Some(addr.as_str()));
                assert_eq!(asm["sites"][i], json!([addr]));
                let mut length = 0;
                for byte in parts.by_ref() {
                    if byte.len() != 2
                        || !byte
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
                    {
                        break;
                    }
                    assert_eq!(byte, format!("{:02X}", image[pc]));
                    length += 1;
                    pc += 1;
                }
                assert!((1..=15).contains(&length));
                if arch == "arm64" {
                    assert_eq!(length, 4);
                }
            }
            assert!(lines.last().unwrap().ends_with("ret"));
            assert!(pc <= entry(next));
            assert!(read(entry(next), "assembly", pin).is_err());
            if let Some(old) = &previous {
                assert!(read(address, "assembly", old).is_err());
            }
            previous = Some(pin.clone());
            println!("{arch} {name}: {count} ASM rows agree with thin image bytes");
        }
    }
}

#[test]
#[ignore = "requires packaged CLI and optional x86_64 trace provider"]
fn trace_ipc() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = PathBuf::from(std::env::var_os("ZWORD_TEST_ENGINE").unwrap())
        .canonicalize()
        .unwrap();
    let host = Arc::new(Host::new(
        Engine::new(bin, scratch.path().join("engine")).unwrap(),
    ));
    let app = mock_builder()
        .manage(host.clone())
        .invoke_handler(tauri::generate_handler![open_input, analyze])
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "trace", Default::default())
        .build()
        .unwrap();
    let image = scratch.path().join("Trace.dylib");
    assert!(
        std::process::Command::new("xcrun")
            .args(["clang", "-arch", "x86_64", "-dynamiclib", "-o"])
            .arg(&image)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../tests/trace-fixture.s"
            ))
            .status()
            .unwrap()
            .success()
    );
    let symbols = std::process::Command::new("xcrun")
        .args(["nm", "-nU"])
        .arg(&image)
        .output()
        .unwrap();
    let table = String::from_utf8(symbols.stdout).unwrap();
    let entry = |name: &str| {
        let row = table.lines().find(|s| s.ends_with(name)).unwrap();
        format!(
            "0x{:x}",
            u64::from_str_radix(row.split_whitespace().next().unwrap(), 16).unwrap()
        )
    };
    host.allow(image.clone());
    let file = ipc(&window, "open_input", json!({"path":image})).unwrap();
    let overview = ipc(
        &window,
        "analyze",
        json!({"request":{"id":file["id"],"operation":"prepare"}}),
    )
    .unwrap();
    assert_eq!(overview["traceBackend"], "Unicorn");
    let run = |addr: &str, arg: &str, limit: usize| {
        let query = json!({"args":["0",arg,"0","0","0","0"],"steps":limit,"buffer":{"arg":0,"hex":"28 00"}});
        ipc(
            &window,
            "analyze",
            json!({"request":{"id":file["id"],"operation":"trace","item":{"address":addr},"query":query.to_string()}}),
        )
    };
    let pc = entry("_trace_accumulate");
    let start = std::time::Instant::now();
    let first = run(&pc, "2", 32).unwrap();
    let cold = start.elapsed();
    assert_eq!(first["stop"], "returned", "{first}");
    assert_eq!(first["final"]["rax"], "0x2a");
    assert_eq!(first["steps"][0]["memory"][0]["value"], "0x28");
    assert_eq!(first["steps"][2]["memory"][0]["value"], "0x2a");
    let start = std::time::Instant::now();
    for n in 0..20 {
        let next = run(&pc, &n.to_string(), 32).unwrap();
        assert_eq!(next["final"]["rax"], format!("{:#x}", 40 + n));
        assert_eq!(next["steps"][0]["memory"][0]["value"], "0x28");
    }
    println!(
        "x86_64 trace first {cold:?}, 20 repeats {:?}",
        start.elapsed()
    );
    // Kill only the worker started by this fixture. The next call must reload
    // the cached function even though the binary and address have not changed.
    for n in 1..=3 {
        host.engine.trace.stop_test_worker();
        let restarted = run(&pc, &n.to_string(), 32).unwrap();
        assert_eq!(restarted["steps"][0]["memory"][0]["value"], "0x28");
        assert_eq!(restarted["final"]["rax"], format!("{:#x}", 40 + n));
    }
    assert_eq!(run(&pc, "-1", 1).unwrap()["stop"], "limit");
    assert!(run(&pc, "18446744073709551616", 32).is_err());
    assert!(run(&pc, "0", 2049).is_err());
    assert!(run("0x0", "0", 32).is_err());
    let other = entry("_trace_choose");
    assert_eq!(
        run(&other, "0", 32).unwrap()["steps"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(
        run(&other, "3", 32).unwrap()["steps"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

// Uses the production invoke handlers on Tauri's mock runtime. There are no
// fake metadata records or subprocesses. Only the window system is mocked.
#[test]
#[ignore = "requires ZWORD_TEST_ENGINE and ZWORD_TEST_INPUT (a dual-arch TrailBook Mixed image)"]
fn real_ipc() {
    let scratch = tempfile::tempdir().unwrap();
    let bin = std::env::var_os("ZWORD_TEST_ENGINE")
        .map(PathBuf::from)
        .unwrap()
        .canonicalize()
        .unwrap();
    let file = std::env::var_os("ZWORD_TEST_INPUT")
        .map(PathBuf::from)
        .unwrap()
        .canonicalize()
        .unwrap();
    let host = Arc::new(Host::new(
        Engine::new(bin, scratch.path().join("engine")).unwrap(),
    ));
    let app = mock_builder()
        .manage(host.clone())
        .invoke_handler(tauri::generate_handler![
            open_input, analyze, type_help, type_packs
        ])
        .build(mock_context(noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    assert!(ipc(&window, "open_input", json!({"path":file})).is_err());
    assert!(
        ipc(
            &window,
            "type_help",
            json!({"name":"Swift.String","arch":"x86_64"})
        )
        .unwrap()
        .is_array()
    );
    let packs = ipc(&window, "type_packs", json!({})).unwrap();
    assert!(packs.is_array());
    if std::env::var_os("ZWORD_TEST_ASSETS").is_some() {
        let sdk = state::rows(&packs)
            .iter()
            .filter_map(Value::as_str)
            .find(|s| s.starts_with("SDKs/Apple/"))
            .unwrap();
        let matches = ipc(
            &window,
            "type_help",
            json!({"name":"Swift.String","arch":"arm64","pack":sdk}),
        )
        .unwrap();
        assert!(
            !state::rows(&matches).is_empty()
                && state::rows(&matches).iter().all(|v| v["pack_id"] == sdk)
        );
        let unknown = ipc(
            &window,
            "type_help",
            json!({"name":"Swift.String","arch":"arm64","pack":"missing"}),
        )
        .unwrap();
        assert_eq!(unknown, json!([]));
    }
    host.allow(file.clone());
    let opened = ipc(&window, "open_input", json!({"path":file})).unwrap();
    let id = &opened["id"];
    let slices = state::rows(&opened["slices"]);
    assert_eq!(slices.len(), 2);
    let mut ids = Vec::new();
    for slice in slices {
        let call = |mut q: Value| {
            q["id"] = id.clone();
            q["slice"] = slice["id"].clone();
            let resp = ipc(&window, "analyze", json!({"request":q}));
            resp.unwrap_or_else(|e| panic!("{q}: {e}"))
        };
        let overview = call(json!({"operation":"prepare"}));
        assert_eq!(overview["arch"], slice["name"]);
        ids.push(overview["binaryId"].clone());
        let list = |section: &str, query: &str, offset: usize| {
            call(
                json!({"operation":"list","section":section,"query":query,"offset":offset,"limit":2}),
            )
        };
        for section in [
            "strings",
            "functions",
            "segments",
            "swift",
            "objc",
            "imports",
        ] {
            let first = list(section, "", 0);
            let second = list(section, "", 2);
            assert_eq!(first["next"], 2, "{section}: {first}");
            assert_ne!(
                first["items"][0]["id"], second["items"][0]["id"],
                "{section}"
            );
            assert_eq!(first["total"], second["total"]);
        }
        let board = list("swift", "TrailBook.Board", 0);
        let decl = call(
            json!({"operation":"view","section":"swift","view":"declaration","item":board["items"][0]}),
        );
        let title = state::rows(&decl["related"])
            .iter()
            .find(|m| m["name"] == "getter_0")
            .unwrap();
        let accessor =
            call(json!({"operation":"view","section":"swift","view":"decompile","item":title}));
        assert!(
            accessor["source"]
                .as_str()
                .is_some_and(|s| s.contains("return self.title")),
            "{accessor}"
        );
        assert!(
            state::rows(&accessor["related"])
                .iter()
                .any(|v| v["name"] == "_swift_bridgeObjectRetain" && v["kind"] == "instruction")
        );
        let field = state::rows(&accessor["fields"])
            .iter()
            .find(|v| v["name"] == "title")
            .unwrap();
        assert_eq!(field["accessors"][0]["id"], title["id"]);
        // Direct function navigation has no project key. It must still return
        // to the Swift descriptor carrying the same field evidence.
        let getter = state::rows(&decl["related"])
            .iter()
            .find(|m| m["name"] == "getter_3")
            .unwrap();
        let raw = json!({"kind":"function","address":getter["address"],"id":getter["address"],"name":"entry"});
        let budget =
            call(json!({"operation":"view","section":"functions","view":"decompile","item":raw}));
        assert!(
            budget["source"]
                .as_str()
                .is_some_and(|s| s.contains("return self.budget")),
            "{budget}"
        );
        let owner = state::rows(&budget["related"])
            .iter()
            .find(|m| m["kind"] == "swift")
            .unwrap();
        assert_eq!(owner["address"], board["items"][0]["address"]);
        let back =
            call(json!({"operation":"view","section":"swift","view":"declaration","item":owner}));
        let field = state::rows(&back["fields"])
            .iter()
            .find(|v| v["name"] == "budget")
            .unwrap();
        assert_eq!(field["accessors"][0]["id"], getter["id"]);
        for (label, symbol) in [
            ("getter_9", "_swift_retain"),
            ("setter_10", "_swift_release"),
        ] {
            let method = state::rows(&decl["related"])
                .iter()
                .find(|m| m["name"] == label)
                .unwrap();
            let closure = call(
                json!({"operation":"view","section":"swift","view":"decompile","item":method}),
            );
            assert_eq!(closure["sourceBasis"], "swift_accessor_ir");
            assert!(
                closure["source"]
                    .as_str()
                    .is_some_and(|s| s.contains("self.onChange"))
            );
            for name in ["闭包引用计数调用", "闭包判空", "空闭包返回", symbol] {
                let site = state::rows(&closure["related"])
                    .iter()
                    .find(|m| m["name"] == name)
                    .unwrap();
                let asm = call(
                    json!({"operation":"view","section":"functions","view":"assembly","item":site}),
                );
                assert_eq!(asm["address"], site["address"]);
            }
        }
        let guarded = state::rows(&decl["related"])
            .iter()
            .find(|m| m["name"] == "method_13")
            .unwrap();
        let bound =
            call(json!({"operation":"view","section":"swift","view":"decompile","item":guarded}));
        assert_eq!(bound["sourceBasis"], "swift_integer_cfg");
        for name in ["限幅比较", "限幅选择", "条件跳转"] {
            let site = state::rows(&bound["related"])
                .iter()
                .find(|m| m["name"] == name)
                .unwrap();
            let asm = call(
                json!({"operation":"view","section":"functions","view":"assembly","item":site}),
            );
            assert_eq!(asm["address"], site["address"]);
        }
        let p = list("objc", "Presenter", 0);
        let c = call(
            json!({"operation":"view","section":"objc","view":"declaration","item":p["items"][0]}),
        );
        assert!(
            c["text"].as_str().unwrap().contains("Swift.String caption"),
            "{c}"
        );
        for (selector, source, access) in [
            ("caption", "get { return self.caption }", "读取 caption"),
            (
                "setCaption:",
                "set { self.caption = newValue }",
                "写入 caption",
            ),
        ] {
            let link = state::rows(&c["related"])
                .iter()
                .find(|m| m["name"] == selector)
                .unwrap();
            let view = call(
                json!({"operation":"view","section":"functions","view":"decompile","item":link}),
            );
            assert_eq!(view["sourceBasis"], "swift_string_bridge_ir");
            assert!(view["source"].as_str().unwrap().contains(source));
            let links = state::rows(&view["related"]);
            let transfer = links.iter().find(|r| r["name"] == access).unwrap();
            let asm = call(
                json!({"operation":"view","section":"functions","view":"assembly","item":transfer}),
            );
            assert_eq!(asm["address"], transfer["address"]);
            assert!(links.iter().any(|r| {
                r["detail"]
                    .as_str()
                    .is_some_and(|s| s.contains("Foundation.framework/"))
            }));
            let swift = links
                .iter()
                .find(|r| r["name"] == "TrailBook.Presenter" && r["kind"] == "swift")
                .unwrap();
            let declaration = call(
                json!({"operation":"view","section":"swift","view":"declaration","item":swift}),
            );
            assert!(
                declaration["text"]
                    .as_str()
                    .unwrap()
                    .contains("var caption: Swift.String")
            );
        }
        let updated = call(
            json!({"operation":"view","section":"objc","view":"declaration","item":p["items"][0]}),
        );
        let caption = state::rows(&updated["fields"])
            .iter()
            .find(|f| f["name"] == "caption")
            .unwrap();
        for name in ["caption", "setCaption:"] {
            assert!(
                state::rows(&caption["accessors"])
                    .iter()
                    .any(|m| m["name"] == name)
            );
        }
        let method = state::rows(&c["related"])
            .iter()
            .find(|m| m["name"] == "decorate:")
            .unwrap();
        for v in [
            "assembly",
            "bytes",
            "decompile",
            "ir",
            "callers",
            "callees",
            "references",
        ] {
            let content =
                call(json!({"operation":"view","section":"functions","view":v,"item":method}));
            assert!(!content["text"].as_str().unwrap().is_empty());
            if v == "decompile" {
                assert!(
                    content["source"]
                        .as_str()
                        .is_some_and(|s| s.contains("self.caption + arg1")),
                    "{content}"
                );
                assert_eq!(state::rows(&content["fields"]).len(), 2);
                assert_eq!(content["sourceBasis"], "swift_string_bridge_ir");
                let pin = &content["graph"];
                assert_eq!(pin["entry"], method["address"]);
                let asm = call(
                    json!({"operation":"view","section":"functions","view":"assembly","item":method,"graph":pin}),
                );
                let pcs: std::collections::BTreeSet<_> = state::rows(&asm["sites"])
                    .iter()
                    .map(|r| r[0].as_str().unwrap())
                    .collect();
                assert_eq!(pin["instructions"], pcs.len());
                assert!(
                    state::rows(&content["sites"])
                        .iter()
                        .flat_map(state::rows)
                        .all(|pc| pcs.contains(pc.as_str().unwrap()))
                );
                for name in [
                    "读取字段偏移",
                    "_swift_beginAccess",
                    "_objc_autoreleaseReturnValue",
                ] {
                    assert!(
                        state::rows(&content["related"])
                            .iter()
                            .any(|r| r["name"] == name)
                    );
                }
            }
            if v == "callees" {
                assert!(!state::rows(&content["related"]).is_empty());
                let first = call(
                    json!({"operation":"view","section":"functions","view":v,"item":method,"limit":1}),
                );
                let second = call(
                    json!({"operation":"view","section":"functions","view":v,"item":method,"limit":1,"offset":1}),
                );
                assert_eq!(first["next"], 1);
                assert_eq!(first["total"], second["total"]);
                assert_ne!(first["related"][0]["id"], second["related"][0]["id"]);
            }
        }
        assert_eq!(call(json!({"operation":"cancel"})), "cancelled");
        assert_eq!(
            call(json!({"operation":"prepare"}))["binaryId"],
            overview["binaryId"]
        );
        println!(
            "{} functions {}, typed ivars {}, all IPC views OK",
            slice["name"],
            overview["counts"]["functions"],
            state::rows(&c["fields"]).len()
        );
    }
    assert_ne!(ids[0], ids[1]);
    if let Some(path) = std::env::var_os("ZWORD_TEST_ACCESSORS").map(PathBuf::from) {
        host.allow(path.clone());
        let input = ipc(&window, "open_input", json!({"path":path})).unwrap();
        assert_eq!(state::rows(&input["slices"]).len(), 2);
        for slice in state::rows(&input["slices"]) {
            let call = |mut req: Value| {
                req["id"] = input["id"].clone();
                req["slice"] = slice["id"].clone();
                ipc(&window, "analyze", json!({"request":req})).unwrap()
            };
            call(json!({"operation":"prepare"}));
            let list = call(json!({"operation":"list","section":"objc","query":"Shelf"}));
            let inspect = |item: &Value| {
                call(json!({"operation":"view","section":"objc","view":"declaration","item":item}))
            };
            let decl = inspect(&list["items"][0]);
            let links = |view: &Value, name: &str| {
                state::rows(&view["fields"])
                    .iter()
                    .find(|f| f["name"] == name)
                    .unwrap()["accessors"]
                    .clone()
            };
            let ledger = call(json!({"operation":"list","section":"objc","query":"Ledger"}));
            let ledger_item = &ledger["items"][0];
            let ledger_decl = inspect(ledger_item);
            let charge = state::rows(&ledger_decl["related"])
                .iter()
                .find(|m| m["name"] == "charge:")
                .unwrap();
            let cost =
                call(json!({"operation":"view","section":"objc","view":"decompile","item":charge}));
            assert!(
                cost["source"]
                    .as_str()
                    .is_some_and(|s| s.contains("return self->_balance - (self->_fee + arg1);")),
                "{cost}"
            );
            assert_eq!(cost["sourceBasis"], "integer_ir");
            let back = inspect(ledger_item);
            for field in ["_balance", "_fee"] {
                assert_eq!(links(&back, field)[0]["id"], charge["id"]);
            }
            let plan = call(json!({"operation":"list","section":"objc","query":"Plan"}));
            let plan_item = &plan["items"][0];
            let plan_decl = inspect(plan_item);
            assert!(state::rows(&links(&plan_decl, "_balance")).is_empty());
            let quote = state::rows(&plan_decl["related"])
                .iter()
                .find(|m| m["name"] == "quote:limit:")
                .unwrap();
            let branch =
                call(json!({"operation":"view","section":"objc","view":"decompile","item":quote}));
            assert!(branch["source"].as_str().is_some_and(|s| s.contains("arg1 > arg2 ? self->_fee : self->_balance + arg1")), "{branch}");
            assert_eq!(branch["sourceBasis"], "integer_cfg");
            for name in ["比较操作数", "条件跳转", "条件成立", "条件不成立"] {
                let site = state::rows(&branch["related"])
                    .iter()
                    .find(|m| m["name"] == name)
                    .unwrap();
                let asm = call(
                    json!({"operation":"view","section":"functions","view":"assembly","item":site}),
                );
                assert_eq!(asm["address"], site["address"]);
            }
            for field in ["_balance", "_fee"] {
                assert_eq!(links(&inspect(plan_item), field)[0]["id"], quote["id"]);
                assert_eq!(links(&inspect(ledger_item), field)[0]["id"], charge["id"]);
            }
            let settle = state::rows(&plan_decl["related"])
                .iter()
                .find(|m| m["name"] == "settle:limit:")
                .unwrap();
            let joined =
                call(json!({"operation":"view","section":"objc","view":"decompile","item":settle}));
            assert_eq!(joined["sourceBasis"], "integer_cfg");
            assert!(
                joined["source"].as_str().is_some_and(
                    |s| s.contains("(arg1 > arg2 ? self->_fee : self->_balance) + arg1")
                ),
                "{joined}"
            );
            let merge = state::rows(&joined["related"])
                .iter()
                .find(|item| item["name"] == "分支合流")
                .unwrap();
            let asm = call(
                json!({"operation":"view","section":"functions","view":"assembly","item":merge}),
            );
            assert_eq!(asm["address"], merge["address"]);
            for field in ["_balance", "_fee"] {
                let readers = links(&inspect(plan_item), field);
                for method in [quote, settle] {
                    assert!(
                        state::rows(&readers)
                            .iter()
                            .any(|row| row["id"] == method["id"])
                    );
                }
            }
            let title = links(&decl, "_label");
            assert_eq!(state::rows(&title).len(), 2);
            assert!(state::rows(&links(&decl, "_contents")).is_empty());
            let getter = state::rows(&title)
                .iter()
                .find(|m| m["name"] == "caption")
                .unwrap();
            let code = call(
                json!({"operation":"view","section":"functions","view":"decompile","item":getter}),
            );
            assert!(
                code["source"]
                    .as_str()
                    .unwrap()
                    .contains("return self->_label;"),
                "{code}"
            );
            let evidence = state::rows(&code["related"])
                .iter()
                .find(|m| m["kind"] == "instruction")
                .unwrap();
            let asm = call(
                json!({"operation":"view","section":"functions","view":"assembly","item":evidence}),
            );
            assert_eq!(asm["address"], evidence["address"]);
            assert!(
                asm["text"]
                    .as_str()
                    .unwrap()
                    .contains(evidence["address"].as_str().unwrap())
            );
            let items = state::rows(&decl["related"])
                .iter()
                .find(|m| m["name"] == "items")
                .unwrap();
            let direct = call(
                json!({"operation":"view","section":"functions","view":"decompile","item":{"kind":"function","address":items["address"],"id":items["address"]}}),
            );
            let owner = state::rows(&direct["related"])
                .iter()
                .find(|m| m["kind"] == "objc")
                .unwrap();
            let back = inspect(owner);
            let readers = links(&back, "_contents");
            assert_eq!(readers[0]["address"], items["address"]);
            assert_eq!(readers[0]["id"], items["id"]);
            println!(
                "{} declaration → explicit accessor and observed read → owner OK",
                slice["name"]
            );
        }
    }
    if let Some(root) = std::env::var_os("ZWORD_TEST_STORAGE") {
        check_storage_links(&window, &host, &PathBuf::from(root));
    }
    for (key, section) in [("ZWORD_TEST_CPP", "classes"), ("ZWORD_TEST_QT", "qt")] {
        let Some(path) = std::env::var_os(key).map(PathBuf::from) else {
            continue;
        };
        host.allow(path.clone());
        let file = ipc(&window, "open_input", json!({"path":path})).unwrap();
        let list = ipc(
            &window,
            "analyze",
            json!({"request":{"id":file["id"],"operation":"list","section":section}}),
        )
        .unwrap();
        assert!(list["total"].as_u64().unwrap() > 0, "{section}: {list}");
        let mut methods = 0;
        let mut checked_cpp_method = false;
        let mut inferred_qt = std::collections::BTreeSet::new();
        let mut qt_signals = 0;
        for item in state::rows(&list["items"]) {
            let content=ipc(&window,"analyze",json!({"request":{"id":file["id"],"section":section,"operation":"view","view":"declaration","item":item}})).unwrap();
            methods += state::rows(&content["related"]).len();
            if section == "qt" && std::env::var_os("ZWORD_TEST_QT_CASES").is_some() {
                let mut branches = std::collections::BTreeSet::new();
                for link in state::rows(&content["related"]) {
                    let code = ipc(&window, "analyze", json!({"request":{"id":file["id"],"operation":"view","section":"qt","view":"decompile","item":link}})).unwrap();
                    let branch = state::rows(&code["related"])
                        .iter()
                        .find(|m| m["name"] == "Qt 方法分支")
                        .unwrap_or_else(|| panic!("{link}: {code}"));
                    let links = state::rows(&code["related"]);
                    let has = |name: &str| links.iter().any(|m| m["name"] == name);
                    if link["name"].as_str().unwrap().ends_with("Changed") {
                        qt_signals += 1;
                        assert!(link["detail"].as_str().unwrap().contains("共享分发器"));
                        assert!(!has("Qt 参数 1") && has("Qt 分支调用目标"));
                    } else {
                        assert!(inferred_qt.insert(link["address"].as_str().unwrap().to_owned()));
                        assert!(link["detail"].as_str().unwrap().contains("推断的入口"));
                        assert!(
                            has("Qt 参数 1") && has("Qt 共享分发器") && !has("Qt 分支调用目标")
                        );
                        assert_eq!(has("Qt 参数 2"), link["name"] == "scale");
                        assert_eq!(
                            has("Qt 返回值写回"),
                            matches!(link["name"].as_str(), Some("scale" | "bounded"))
                        );
                        for site in links.iter().filter(|m| {
                            m["name"]
                                .as_str()
                                .is_some_and(|s| s.starts_with("Qt 参数") || s == "Qt 返回值写回")
                        }) {
                            let asm = ipc(&window, "analyze", json!({"request":{"id":file["id"],"operation":"view","section":"functions","view":"assembly","item":site}})).unwrap();
                            assert_eq!(asm["address"], site["address"]);
                        }
                    }
                    assert_ne!(branch["address"], link["address"]);
                    assert!(branches.insert(branch["address"].as_str().unwrap().to_owned()));
                    let asm = ipc(&window, "analyze", json!({"request":{"id":file["id"],"operation":"view","section":"functions","view":"assembly","item":branch}})).unwrap();
                    assert_eq!(asm["address"], branch["address"]);
                }
            }
            if section == "classes"
                && !checked_cpp_method
                && let Some(link) = state::rows(&content["related"]).iter().find(|m| {
                    m["address"].is_string()
                        && matches!(m["kind"].as_str(), Some("slot" | "method"))
                })
            {
                // A stripped fixture may expose only slots. Exercise the ordinary
                // C++ method ID with the same proven target, including namespace separators.
                let pc = link["address"].as_str().unwrap();
                let method = json!({"id":format!("method:{pc}:Demo::value"),"name":"Demo::value","address":pc,"kind":"method"});
                let q = json!({"request":{"id":file["id"],"operation":"view","section":"classes","view":"decompile","item":method}});
                let code = ipc(&window, "analyze", q).unwrap();
                assert!(code["text"].as_str().is_some_and(|s| !s.trim().is_empty()));
                let input = host.session(file["id"].as_str().unwrap()).unwrap();
                let target = input.select(None).unwrap().1;
                assert!(state::lock(&target.swift).is_none() && state::lock(&target.qt).is_none());
                // Optional project enrichment can fail for a stale bookmark.
                // It must not consume the successfully decompiled native listing.
                let stale = json!({"id":"method:swift:0:0", "address":pc, "kind":"method", "name":"previous"});
                let q = json!({"request":{"id":file["id"],"operation":"view","section":"functions","view":"decompile","item":stale}});
                let fallback = ipc(&window, "analyze", q).unwrap();
                assert_eq!(fallback["text"], code["text"]);
                assert!(
                    state::rows(&fallback["warnings"])
                        .iter()
                        .any(|w| w.as_str().is_some_and(|s| s.contains("无法补充工程信息")))
                );
                checked_cpp_method = true;
            }
        }
        if section == "qt" && std::env::var_os("ZWORD_TEST_QT_CASES").is_some() {
            assert_eq!((inferred_qt.len(), qt_signals), (7, 3));
        }
        assert!(section != "classes" || checked_cpp_method);
        assert!(methods > 0);
        println!(
            "{section}: {} classes with {methods} method links",
            list["total"]
        );
    }
    if let Some(path) = std::env::var_os("ZWORD_TEST_LARGE").map(PathBuf::from) {
        host.allow(path.clone());
        let opened = ipc(&window, "open_input", json!({"path":path})).unwrap();
        let id = &opened["id"];
        let started = std::time::Instant::now();
        let request = json!({"request":{"id":id,"operation":"prepare"}});
        let cancel = std::thread::scope(|scope| {
            let work = scope.spawn(|| ipc(&window, "analyze", request.clone()));
            let input = host.session(id.as_str().unwrap()).unwrap();
            let target = input.select(None).unwrap().1;
            while target.prepared.try_lock().is_ok()
                && !work.is_finished()
                && started.elapsed().as_secs() < 5
            {
                std::thread::yield_now();
            }
            assert_eq!(
                ipc(
                    &window,
                    "analyze",
                    json!({"request":{"id":id,"operation":"cancel"}})
                )
                .unwrap(),
                "cancelled"
            );
            work.join().unwrap()
        });
        assert_eq!(cancel, Err(json!("cancelled")));
        let overview = ipc(&window, "analyze", request).unwrap();
        assert!(overview["counts"]["functions"].as_u64().unwrap() >= 9000);
        for (section, query, offset) in [
            ("functions", "panel_", 8925),
            ("strings", "Panel heading", 27925),
        ] {
            let page=ipc(&window,"analyze",json!({"request":{"id":id,"operation":"list","section":section,"limit":75,"query":query,"offset":offset}})).unwrap();
            assert_eq!(
                state::rows(&page["items"]).len(),
                75,
                "{} {}",
                section,
                page["total"]
            );
            assert!(page["next"].is_null());
            println!(
                "{section}: total {} at offset {offset} finished in {:?}",
                page["total"],
                started.elapsed()
            );
        }
    }
}
