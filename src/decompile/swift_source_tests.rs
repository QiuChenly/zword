//! Tests of the Swift-language pseudocode renderer.
//!
//! The names and addresses are synthetic (`FixtureApp`, `FixtureDelegate`,
//! `ExamplePanel`); nothing here is a real image's address or sample text.
//! The emitted C lines are built by hand with their tokens, as the
//! emitter's `SourceLine`s carry them, and the callee source answers the
//! function's own Swift symbol.

use super::*;
use super::super::calls::NoCallees;
use crate::analysis::BoundaryConfidence;
use crate::swift_names;
use crate::decompile::hir::Status;
use crate::decompile::DecompilationStatus;
use std::collections::{BTreeMap, BTreeSet};

const ENTRY: u64 = 0x1000;

static NO_CALLEES: NoCallees = NoCallees;

/// A callee source that names one function with one Swift entry symbol and
/// nothing else.
struct Names {
    entry: u64,
    name: &'static str,
}

impl CalleeSource for Names {
    fn defined_name(&self, address: u64) -> Option<String> {
        (address == self.entry).then(|| self.name.to_owned())
    }

    fn name(&self, address: u64) -> Option<String> {
        self.defined_name(address)
    }
}

/// A HIR function with `instructions` instructions, one origin set each
/// (id `i + 1` for instruction `i`), and nothing else.
fn hir(entry: u64, instructions: u32) -> HirFunction {
    let mut origins = OriginTable::new();
    for instruction in 0..instructions {
        origins.single(instruction);
    }
    HirFunction {
        entry,
        source_schema_version: 1,
        status: Status::Complete,
        boundary_confidence: BoundaryConfidence::Verified,
        insns: Vec::new(),
        blocks: Vec::new(),
        values: Vec::new(),
        vars: Vec::new(),
        intrinsics: Vec::new(),
        symbols: Vec::new(),
        imports: Vec::new(),
        origins,
        assumptions: Vec::new(),
        issues: Vec::new(),
        omitted_issues: 0,
        fragment_exits: Vec::new(),
        function_ends: Vec::new(),
        explicit_returns: false,
        explicit_entry_returns: false,
        void_leftovers: Vec::new(),
    }
}

/// A `SourceLine` with the listed tokens found in `text` in order.
fn source_line(text: &str, parts: &[(&str, TokenKind, OriginId)]) -> SourceLine {
    let mut tokens = Vec::new();
    let mut cursor = 0usize;
    for &(needle, kind, origin) in parts {
        let at = text[cursor..]
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} not in {text:?}"))
            + cursor;
        tokens.push(Token {
            start: at as u32,
            len: needle.len() as u16,
            kind,
            origin,
            basis: Basis::Derived,
            origin_truncated: false,
            entity: None,
            assumption: None,
        });
        cursor = at + needle.len();
    }
    SourceLine {
        text: text.to_owned(),
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens,
    }
}

fn decompilation(lines: Vec<SourceLine>) -> Decompilation {
    Decompilation {
        schema_version: 1,
        ir_schema_version: 1,
        ssa_schema_version: 1,
        entry: ENTRY,
        status: DecompilationStatus::Complete,
        boundary_confidence: BoundaryConfidence::Verified,
        coverage: Default::default(),
        lines,
        unknowns: Vec::new(),
        omitted_unknowns: 0,
        confidence: None,
        library_types: None,
    }
}

/// The entry of a Swift method `FixtureApp.AppDelegate.demoMethod`.
fn fixture_entry() -> Entry {
    let symbol = SwiftSymbol {
        kind: SwiftNameKind::Function,
        module: "FixtureApp".to_owned(),
        context: vec!["AppDelegate".to_owned()],
        name: "demoMethod".to_owned(),
        path: "AppDelegate.demoMethod".to_owned(),
        display: "AppDelegate.demoMethod()".to_owned(),
        c_name: "AppDelegate_demoMethod".to_owned(),
        parameters: Vec::new(),
        result: None,
        is_static: false,
        signature: String::new(),
    };
    Entry {
        symbol,
        raw: String::new(),
        stdlib: false,
    }
}

fn facts<'a>(entry: &'a Entry) -> Facts<'a> {
    Facts {
        entry,
        printed_name: "AppDelegate_demoMethod",
        abi_params: &[],
        self_register: "r13",
        self_spills: Vec::new(),
        self_copies: Vec::new(),
        sends: BTreeMap::new(),
        import_vars: BTreeMap::new(),
        reassigned: BTreeSet::new(),
        callees: &NO_CALLEES,
        send_facts: Vec::new(),
        class_vars: BTreeMap::new(),
        instance_vars: BTreeMap::new(),
        locals: BTreeMap::new(),
        line_sends: std::cell::RefCell::new(Vec::new()),
        param_decls: Vec::new(),
        param_names: BTreeMap::new(),
        module_name: String::new(),
    }
}

fn facts_with<'a>(entry: &'a Entry, callees: &'a dyn CalleeSource) -> Facts<'a> {
    Facts {
        entry,
        printed_name: "AppDelegate_demoMethod",
        abi_params: &[],
        self_register: "r13",
        self_spills: Vec::new(),
        self_copies: Vec::new(),
        sends: BTreeMap::new(),
        import_vars: BTreeMap::new(),
        reassigned: BTreeSet::new(),
        callees,
        send_facts: Vec::new(),
        class_vars: BTreeMap::new(),
        instance_vars: BTreeMap::new(),
        locals: BTreeMap::new(),
        line_sends: std::cell::RefCell::new(Vec::new()),
        param_decls: Vec::new(),
        param_names: BTreeMap::new(),
        module_name: String::new(),
    }
}

/// The layout offset identifier of `FixtureApp.AppDelegate.layout`.
const LAYOUT_OFFSET: &str = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_Layout";

#[test]
fn swift_header_locals_field_runtime_and_provenance() {
    let mut function = hir(ENTRY, 6);
    let names = Names {
        entry: ENTRY,
        name: "AppDelegate_demoMethod",
    };
    let calls = CallTable::default();
    let o = |instruction: u32| instruction + 1; // origin id of `origins.single(instruction)`
    let lines = vec![
        source_line("struct s_1000_1 {", &[("struct", TokenKind::Keyword, o(0))]),
        source_line("    uint64_t field_0;", &[("uint64_t", TokenKind::Type, o(0))]),
        source_line("};", &[]),
        source_line(
            "// assumes: sysv_amd64 at 3 calls with inferred arguments; saves of rbp not shown",
            &[],
        ),
        source_line(
            &format!("extern uint64_t {LAYOUT_OFFSET} /* 0x8010 */;"),
            &[("extern", TokenKind::Keyword, o(1))],
        ),
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[
                ("uint64_t", TokenKind::Type, o(1)),
                ("AppDelegate_demoMethod", TokenKind::Function, o(1)),
                ("struct s_1000_2 *", TokenKind::Type, o(1)),
                ("rdi", TokenKind::Param, o(1)),
            ],
        ),
        source_line(
            &format!("    uint64_t v5 = *(uint64_t*)&{LAYOUT_OFFSET} /* 0x8010 */ + r13;"),
            &[("direct_field_offset_for_", TokenKind::Global, o(2))],
        ),
        source_line(
            "    swift_bridgeObjectRetain(v5) /* arguments inferred */;",
            &[("swift_bridgeObjectRetain", TokenKind::Function, o(3))],
        ),
        source_line(
            "    if (v5 == 0) __trap();",
            &[("__trap", TokenKind::Intrinsic, o(4))],
        ),
        source_line("    return 0;", &[("return", TokenKind::Keyword, o(5))]),
        source_line("}", &[]),
    ];
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    let rendered = out.text();
    assert!(
        rendered.contains("func AppDelegate.demoMethod(rdi) {"),
        "{rendered}"
    );
    assert!(rendered.contains("let v5 = self.layout"), "{rendered}");
    assert!(
        rendered.contains("if v5 == 0 { fatalError() }"),
        "{rendered}"
    );
    assert!(rendered.contains("return 0"), "{rendered}");
    assert!(!rendered.contains("inferred arguments"), "{rendered}");
    for forbidden in [
        "direct_field_offset_for_",
        "uint64_t",
        "struct s_",
        "swift_bridgeObjectRetain",
        "__trap",
        "arguments inferred",
    ] {
        assert!(!rendered.contains(forbidden), "{forbidden} in {rendered}");
    }
    // Every instruction the C text cited stays cited by the Swift lines.
    let mut cited = vec![false; 6];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for instruction in 0..6 {
        assert!(cited[instruction], "instruction {instruction} uncited:\n{rendered}");
    }
}

#[test]
fn standard_library_names_and_hidden_strings() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let cases = [
        (
            "Swift_String_hasPrefix_Swift_String_Swift_Bool(0x753a7265646c6f66, 0xec0000003a726573, v1, v2)",
            "hasPrefix(\"folder:user:\", v1, v2)",
        ),
        (
            "_sSlsE9dropFirsty11SubSequenceQzSiFSS_Tg5Tf4ng_n(v4, v1, v2)",
            "dropFirst(v4, v1, v2)",
        ),
        (
            "_ss17_NativeDictionaryV8setValue_6forKey8isUniqueyq_n_xSbtFSS_SaySSGTg5(v11, v12)",
            "setValue(v11, v12)",
        ),
        (
            "_sSa15replaceSubrange_4withySnySiG_qd__nt7ElementQyd__RszSlRd__lFSS_s15EmptyCollectionVySSGTg5Tf4ndn_n(v49, v48)",
            "replaceSubrange(v49, v48)",
        ),
        (
            "Foundation_Data_write_to_Foundation_URL_options___C_NSDataWritingOptions_throws(v82, 1, v90)",
            "Data.write(v82, 1, v90)",
        ),
        (
            "lazy_protocol_witness_table_accessor_for_type_FixtureApp_Panel_and_conformance_FixtureApp_Panel_Swift_Encodable_in_FixtureApp()",
            "Panel.witnessTable()",
        ),
        (
            "type_metadata_for_FixtureApp_ExampleLayout",
            "ExampleLayout.self",
        ),
        (
            "__x86_cond_o(__flags_x86_add_add64(v38, v37))",
            "overflow_add64(v38, v37)",
        ),
        ("__result_rdx()", "result_rdx"),
        ("*(uint64_t*)(rsp - 0x68)", "(rsp - 0x68).pointee"),
        ("*v59", "v59.pointee"),
        ("(uint64_t)v10", "UInt64(v10)"),
        ("(struct s_1000_9 *)*(uint64_t*)v13", "v13.pointee"),
        ("AppDelegate_refreshGrid(0)", "Self.refreshGrid(0)"),
        ("ExamplePanel_applyFrame(v3, v4)", "ExamplePanel.applyFrame(v3, v4)"),
        (
            "*(uint64_t*)&direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_Layout + r13",
            "self.layout",
        ),
        (
            "*(uint64_t*)&direct_field_offset_for_FixtureApp_OtherView_title_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_View + r13",
            "offset_title + r13",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(rewrite_expression(input, &facts), expected, "input {input}");
    }
}

#[test]
fn reconstructed_value_witness_operation_names() {
    // A printed value-witness helper recovers its `_$s` mangling and names
    // the operation after the demangled text: `outlined init with copy of`
    // is `<Type>_copy`.
    assert_eq!(
        reconstructed_swift("_s10Foundation4DataV15_RepresentationOWOe").as_deref(),
        Some("Representation_consume")
    );
    assert_eq!(
        reconstructed_swift("_s10FixtureApp5PanelVWOc").as_deref(),
        Some("Panel_copy")
    );
}

#[test]
fn self_spill_and_stack_base() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts.self_spills = vec!["rsp - 0x68".to_owned()];
    let base = "direct_field_offset_for_FixtureApp_AppDelegate_baseFolderMembers_in__0123456789ABCDEF0123456789ABCDEF_Swift_Dictionary";
    assert_eq!(
        rewrite_expression(
            &format!("*(uint64_t*)&{base} + *(uint64_t*)(rsp - 0x68)"),
            &facts
        ),
        "self.baseFolderMembers"
    );
}

#[test]
fn self_copy_locals_and_runtime_renames() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts.self_spills = vec!["rsp - 0x68".to_owned()];
    facts.self_copies = vec!["v70".to_owned()];
    let layout = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_Layout";
    assert_eq!(
        rewrite_expression(&format!("*(uint64_t*)&{layout} + v70"), &facts),
        "self.layout"
    );
    assert_eq!(
        rewrite_expression(&format!("v70 + *(uint64_t*)&{layout}"), &facts),
        "self.layout"
    );
    assert_eq!(
        rewrite_expression("objc_retainAutoreleasedReturnValue(v16)", &facts),
        "v16"
    );
    assert_eq!(
        rewrite_expression("swift_isUniquelyReferenced_nonNull_native(v27)", &facts),
        "isKnownUniquelyReferenced(v27)"
    );
    assert_eq!(
        rewrite_expression("swift_allocObject(&g_1000, 0x18, 7)", &facts),
        "Swift.allocObject(&g_1000, 0x18, 7)"
    );
    assert_eq!(
        rewrite_expression("*(v72 - 8)", &facts),
        "(v72 - 8).pointee"
    );
    assert_eq!(
        rewrite_expression("(uint64_t (*)())v73[6]", &facts),
        "v73[6]"
    );
}

#[test]
fn descriptive_calls_labels_metadata_and_public_offsets() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // A descriptive callable with its module column: owner, member and
    // the labels the columns state; a closure argument is a pair.
    assert_eq!(
        rewrite_expression(
            "LaunchOS_HotKeyManager_register_keyCode_Swift_UInt32_modifiers_Swift_UInt32_action(v3, v4, UInt64(0x100), v5)",
            &facts
        ),
        "HotKeyManager.register(keyCode: v3, modifiers: v4, action: (UInt64(0x100), v5))"
    );
    assert_eq!(
        rewrite_expression("LaunchOS_AppScanner_scanApps_completion_Swift_Array_LaunchOS_AppItem(0x100, v9)", &facts),
        "AppScanner.scanApps(completion: (0x100, v9))"
    );
    assert_eq!(
        rewrite_expression("LaunchPanel_activeScreen_specialized()", &facts),
        "LaunchPanel.activeScreen()"
    );
    assert_eq!(
        rewrite_expression("AppDelegate_setupMainMenu_specialized()", &facts),
        "Self.setupMainMenu()"
    );
    // The metadata accessor's numeric argument is dropped: the value is the
    // metatype.
    assert_eq!(
        rewrite_expression("type_metadata_accessor_for_LaunchOS_AppItem(0)", &facts),
        "AppItem.self"
    );
    assert_eq!(
        rewrite_expression("type_metadata_accessor_for_LaunchOS_HotKeyManager(0)", &facts),
        "HotKeyManager.self"
    );
    // A public stored-property offset has no discriminator: the module,
    // capitalized owner and lowercase property columns are read.
    assert_eq!(
        rewrite_expression(
            "v4 + *(uint64_t*)&direct_field_offset_for_LaunchOS_LaunchPanel_onEscapePressed_Swift_Optional",
            &facts
        ),
        "v4 + offset_onEscapePressed"
    );
    assert_eq!(
        rewrite_expression(
            "v58 + *(uint64_t*)&direct_field_offset_for_LaunchOS_PersistenceStore_layoutURL_Foundation_URL",
            &facts
        ),
        "v58 + offset_layoutURL"
    );
    // A retroactive extension method and the remaining runtime names.
    assert_eq!(
        rewrite_expression(
            "_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString(\"transform.scale\")",
            &facts
        ),
        "\"transform.scale\""
    );
    assert_eq!(
        rewrite_expression("Swift.initStaticObject(type_metadata_accessor_for_LaunchOS_HotKeyManager(0), &g_100054cd0)", &facts),
        "Swift.initStaticObject(HotKeyManager.self, &g_100054cd0)"
    );
}

/// A callee source naming one synthetic global address as a Swift type
/// metadata accessor name.
struct Globals;

impl CalleeSource for Globals {
    fn data_name(&self, address: u64) -> Option<String> {
        (address == 0x1000_54cd0).then(|| "type_metadata_for_LaunchOS_HotKeyManager".to_owned())
    }
}

#[test]
fn synthetic_global_addresses_resolve_from_the_tables() {
    let entry = fixture_entry();
    let facts = facts_with(&entry, &Globals);
    assert_eq!(
        rewrite_expression(
            "Swift.initStaticObject(type_metadata_accessor_for_LaunchOS_HotKeyManager(0), &g_100054cd0)",
            &facts
        ),
        "Swift.initStaticObject(HotKeyManager.self, HotKeyManager.self)"
    );
    // An address the tables do not name stays as printed.
    let plain = rewrite_expression("&g_100999999", &facts);
    assert_eq!(plain, "&g_100999999");
}

#[test]
fn return_of_runtime_release_and_var_assignments() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    let line = source_line("return swift_release(v7);", &[]);
    let out = match rewrite_line_text(&line, "return swift_release(v7);", "", &facts) {
        LineOutcome::Drop => "<dropped>".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    assert_eq!(out, "return");
    facts.reassigned.insert("v9".to_owned());
    let line = source_line("uint64_t v9 = v0;", &[]);
    let out = match rewrite_line_text(&line, "uint64_t v9 = v0;", "", &facts) {
        LineOutcome::Drop => "<dropped>".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    assert_eq!(out, "var v9 = v0");
    // A variable assigned only once stays `let`.
    let line = source_line("uint64_t v8 = v0;", &[]);
    let out = match rewrite_line_text(&line, "uint64_t v8 = v0;", "", &facts) {
        LineOutcome::Drop => "<dropped>".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    assert_eq!(out, "let v8 = v0");
}

#[test]
fn imported_global_receiver_and_stub_arguments() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts
        .import_vars
        .insert("v1".to_owned(), "NSApplication".to_owned());
    assert_eq!(
        render_send("objc_msgSend", "v1, \"setActivationPolicy:\", 0", &facts).as_deref(),
        Some("v1.setActivationPolicy(0)")
    );
    // A selector stub whose trailing colon the identifier rules dropped,
    // with no argument recovered: the call names the missing argument.
    assert_eq!(
        render_send("objc_msgSend_setActivationPolicy", "v1", &facts).as_deref(),
        Some("v1.setActivationPolicy(/* arguments not recovered */)")
    );
    // A receiver expression that is the imported global itself.
    assert_eq!(
        render_send("objc_msgSend", "(&NSApp).pointee, \"setActivationPolicy:\", 0", &facts)
            .as_deref(),
        Some("NSApp.setActivationPolicy(0)")
    );
}

#[test]
fn pointee_parentheses_empty_collections_and_runtime_table() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // The address forms C lowering leaves around `.pointee` collapse to
    // the variable name; redundant parentheses around a chain drop.
    assert_eq!(rewrite_expression("(&NSApp).pointee", &facts), "NSApp");
    assert_eq!(rewrite_expression("*((uint64_t*)&NSApp)", &facts), "NSApp");
    assert_eq!(
        rewrite_expression("((uint64_t)&NSApp).pointee", &facts),
        "NSApp"
    );
    assert_eq!(rewrite_expression("(((NSApp))).pointee", &facts), "NSApp");
    assert_eq!(
        rewrite_expression("(v59).pointee", &facts),
        "v59.pointee"
    );
    assert_eq!(
        rewrite_expression("(rsp - 0x68).pointee", &facts),
        "(rsp - 0x68).pointee"
    );
    // Empty collection singletons become their Swift literals.
    assert_eq!(
        rewrite_expression("dictionaryLiteral(&_swiftEmptyArrayStorage)", &facts),
        "dictionaryLiteral([])"
    );
    assert_eq!(
        rewrite_expression("v15 = (uint64_t)&_swiftEmptySetSingleton", &facts),
        "v15 = Set()"
    );
    // The runtime table's implicit classification drops boxed-existential
    // destroy statements like the retain/release helpers.
    let line = source_line(
        "__swift_destroy_boxed_opaque_existential_0(rsp - 0x68);",
        &[],
    );
    let out = match rewrite_line_text(
        &line,
        "__swift_destroy_boxed_opaque_existential_0(rsp - 0x68);",
        "",
        &facts,
    ) {
        LineOutcome::Drop => "dropped".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    assert_eq!(out, "dropped");
    let line = source_line("swift_retain(v2);", &[]);
    assert!(matches!(
        rewrite_line_text(&line, "swift_retain(v2);", "", &facts),
        LineOutcome::Drop
    ));
}

#[test]
fn declarations_and_control_lines() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let rewrite = |text: &str| -> String {
        let line = source_line(text, &[]);
        let trimmed = text.trim();
        match rewrite_line_text(&line, trimmed, "", &facts) {
            LineOutcome::Drop => "<dropped>".to_owned(),
            LineOutcome::Keep(text) => text,
        }
    };
    assert_eq!(rewrite("uint64_t v9, v10;"), "var v9, v10: UInt64");
    assert_eq!(rewrite("uint64_t v1 = rdi->field_0;"), "let v1 = rdi.field_0");
    assert_eq!(rewrite("uint16_t v5 = *(uint64_t*)(rsp - 0x42);"), "let v5 = (rsp - 0x42).pointee");
    assert_eq!(rewrite("uint8_t v3 = Swift_String_hasPrefix_Swift_String_Swift_Bool(0x753a7265646c6f66, 0xec0000003a726573, v1, v2) /* arguments inferred */;"),
        "let v3 = hasPrefix(\"folder:user:\", v1, v2)");
    assert_eq!(rewrite("uint64_t v6 = __result_rdx();"), "let v6 = result_rdx");
    assert_eq!(rewrite("swift_bridgeObjectRetain(v2) /* arguments inferred */;"), "<dropped>");
    assert_eq!(rewrite("swift_beginAccess(v7, rsp - 0x170, 1, 0);"), "<dropped>");
    assert_eq!(rewrite("if ((v3 & 1) == 0) {"), "if (v3 & 1) == 0 {");
    assert_eq!(rewrite("if (v40 == 0 || x < v39) {"), "if v40 == 0 || x < v39 {");
    assert_eq!(rewrite("if ((int64_t)v38 > (int64_t)v37) __trap();"), "if Int64(v38) > Int64(v37) { fatalError() }");
    assert_eq!(rewrite("while (true) {"), "while true {");
    assert_eq!(rewrite("L_1000b069:"), "// L_1000b069:");
    assert_eq!(rewrite("goto L_1000b069;"), "// goto L_1000b069");
    assert_eq!(rewrite("return Self.refreshGrid(0);"), "return Self.refreshGrid(0)");
    assert_eq!(
        rewrite("*(uint64_t*)(rsp - 0x68) = r13;"),
        "(rsp - 0x68).pointee = r13"
    );
    assert_eq!(rewrite("v19->field_20 = v23;"), "v19.field_20 = v23");
    assert_eq!(rewrite("uint64_t *v15 = (uint64_t *)((uint64_t)v27 + v32);"), "let v15: UnsafeMutablePointer<UInt64> = (UInt64(v27) + v32)");
}

#[test]
fn objective_c_sends_with_sdk_labels() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts
        .sends
        .insert("run".to_owned(), vec![Some("NSApplication".to_owned())]);
    facts.sends.insert(
        "setDelegate:".to_owned(),
        vec![Some("NSApplication".to_owned())],
    );
    assert_eq!(
        render_send("objc_msgSend", "app, \"run\"", &facts).as_deref(),
        Some("app.run()")
    );
    assert_eq!(
        render_send("objc_msgSend", "app, \"setDelegate:\", delegate", &facts).as_deref(),
        Some("app.delegate = delegate")
    );
    assert_eq!(
        render_send("objc_msgSend_run", "app", &facts).as_deref(),
        Some("app.run()")
    );
    // An unknown receiver class keeps the printed call.
    let unknown = facts_unknown(&entry);
    assert_eq!(render_send("objc_msgSend", "app, \"run\"", &unknown), None);
    assert_eq!(
        rewrite_messages("x = objc_msgSend(app, \"run\");", &facts),
        "x = app.run();"
    );
    assert_eq!(
        rewrite_messages("objc_msgSend(v1, \"run\")", &unknown),
        "objc_msgSend(v1, \"run\")"
    );
}

#[test]
fn typed_parameters_and_results_from_the_symbol() {
    let symbol = SwiftSymbol {
        kind: SwiftNameKind::Function,
        module: "FixtureApp".to_owned(),
        context: vec!["Panel".to_owned()],
        name: "open".to_owned(),
        path: "Panel.open".to_owned(),
        display: String::new(),
        c_name: String::new(),
        parameters: vec![
            swift_names::SwiftParameter {
                label: None,
                ty: "Foundation.Notification".to_owned(),
            },
            swift_names::SwiftParameter {
                label: Some("animated".to_owned()),
                ty: "Swift.Bool".to_owned(),
            },
        ],
        result: Some("Swift.Bool".to_owned()),
        is_static: false,
        signature: String::new(),
    };
    let abi = vec!["rdi".to_owned(), "rsi".to_owned()];
    assert_eq!(
        swift_parameters(&symbol, &abi),
        vec![
            "_ arg0: Notification".to_owned(),
            "animated: Bool".to_owned()
        ]
    );
    assert_eq!(swift_result(&symbol).as_deref(), Some("Bool"));
    let void = SwiftSymbol {
        result: Some("()".to_owned()),
        ..symbol
    };
    assert_eq!(swift_result(&void), None);
    // A readable identifier the name layer printed carries no typed
    // parameters: the ABI register names stand without a type.
    let readable = readable_entry("FixturePanel_open").expect("readable entry");
    assert_eq!(readable.symbol.path, "FixturePanel.open");
    assert!(swift_parameters(&readable.symbol, &abi).is_empty() || readable.symbol.parameters.is_empty());
    assert_eq!(swift_parameters(&readable.symbol, &abi), abi);
}

#[test]
fn raw_symbol_entry_reads_the_application_module() {
    let entry = Entry::from_raw("_$s10FixtureApp0B8DelegateC9showPanellyyF").expect("applicable");
    assert_eq!(entry.symbol.module, "FixtureApp");
    assert_eq!(entry.symbol.path, "AppDelegate.showPanel");
    assert!(entry.owner_path().is_some());
    // Compiler-generated Swift code and framework Swift functions render as
    // Swift too: a value witness or metadata accessor of an imported C type
    // (`__C`) and a Foundation method.
    let ma = Entry::from_raw("_$sSo10CGImageRefaMa").expect("metadata accessor");
    assert_eq!(ma.symbol.path, "CGImageRef.typeMetadata");
    assert!(Entry::from_raw("_$sSo6CGRectVwst").is_some());
    assert!(Entry::from_raw("_$s10Foundation4DataV5write2to7optionsyAA3URLV_So20NSDataWritingOptionsVtKF").is_some());
    // A nominal type descriptor is data, not a function: refused.
    assert!(Entry::from_raw("_$s10FixtureApp0B8DelegateCMn").is_none());
}

#[test]
fn non_swift_and_headerless_functions_stay_untouched() {
    let mut function = hir(ENTRY, 1);
    let calls = CallTable::default();
    let lines = vec![
        source_line("uint64_t helper_add(uint64_t a, uint64_t b) {", &[]),
        source_line("    return a + b;", &[]),
        source_line("}", &[]),
    ];
    let original = decompilation(lines.clone());
    let mut out = original.clone();
    let names = Names {
        entry: ENTRY,
        name: "helper_add",
    };
    assert!(!render(&mut function, &calls, &names, &mut out));
    assert_eq!(out.text(), original.text());
    // No C header: left untouched even for a Swift name.
    let mut out = decompilation(vec![source_line("nonsense", &[])]);
    let swift = Names {
        entry: ENTRY,
        name: "AppDelegate_showPanel",
    };
    assert!(!render(&mut function, &calls, &swift, &mut out));
    assert_eq!(out.text(), "nonsense");
}

// A helper for the unknown-receiver test: facts with no sends recorded.
fn facts_unknown<'a>(entry: &'a Entry) -> Facts<'a> {
    Facts {
        entry,
        printed_name: "AppDelegate_demoMethod",
        abi_params: &[],
        self_register: "r13",
        self_spills: Vec::new(),
        self_copies: Vec::new(),
        sends: BTreeMap::new(),
        import_vars: BTreeMap::new(),
        reassigned: BTreeSet::new(),
        callees: &NO_CALLEES,
        send_facts: Vec::new(),
        class_vars: BTreeMap::new(),
        instance_vars: BTreeMap::new(),
        locals: BTreeMap::new(),
        line_sends: std::cell::RefCell::new(Vec::new()),
        param_decls: Vec::new(),
        param_names: BTreeMap::new(),
        module_name: String::new(),
    }
}
