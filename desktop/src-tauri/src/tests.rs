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
