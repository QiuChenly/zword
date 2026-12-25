//! Tests of the Swift-language pseudocode renderer.
//!
//! The names and addresses are synthetic (`FixtureApp`, `FixtureDelegate`,
//! `ExamplePanel`); nothing here is a real image's address or sample text.
//! The emitted C lines are built by hand with their tokens, as the
//! emitter's `SourceLine`s carry them, and the callee source answers the
//! function's own Swift symbol.

use super::super::calls::NoCallees;
use super::*;
use crate::analysis::BoundaryConfidence;
use crate::decompile::DecompilationStatus;
use crate::decompile::hir::Status;
use crate::swift_names;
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
        objc_thunk: false,
        params_known: false,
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
        suppress_globals: BTreeSet::new(),
        raw_callees: BTreeMap::new(),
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
        suppress_globals: BTreeSet::new(),
        raw_callees: BTreeMap::new(),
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
        source_line(
            "    uint64_t field_0;",
            &[("uint64_t", TokenKind::Type, o(0))],
        ),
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
        rendered.contains("func AppDelegate.demoMethod(_ arg0: /* unknown */) {"),
        "{rendered}"
    );
    assert!(rendered.contains("let v5 = self.layout"), "{rendered}");
    assert!(
        rendered.contains("if v5 == 0 { fatalError() }"),
        "{rendered}"
    );
    // A Void function returns no value: `return 0` prints `return`.
    assert!(
        rendered.lines().any(|line| line.trim() == "return"),
        "{rendered}"
    );
    assert!(!rendered.contains("return 0"), "{rendered}");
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
        assert!(
            cited[instruction],
            "instruction {instruction} uncited:\n{rendered}"
        );
    }
}

#[test]
fn standard_library_names_and_hidden_strings() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let cases = [
        (
            "Swift_String_hasPrefix_Swift_String_Swift_Bool(0x753a7265646c6f66, 0xec0000003a726573, v1, v2)",
            "String.hasPrefix(\"folder:user:\", v1, v2)",
        ),
        (
            "_sSlsE9dropFirsty11SubSequenceQzSiFSS_Tg5Tf4ng_n(v4, v1, v2)",
            "Collection.dropFirst(v4, v1, v2)",
        ),
        (
            "_ss17_NativeDictionaryV8setValue_6forKey8isUniqueyq_n_xSbtFSS_SaySSGTg5(v11, v12)",
            "_NativeDictionary.setValue(v11, v12)",
        ),
        (
            "_sSa15replaceSubrange_4withySnySiG_qd__nt7ElementQyd__RszSlRd__lFSS_s15EmptyCollectionVySSGTg5Tf4ndn_n(v49, v48)",
            "Array.replaceSubrange(v49, with: v48)",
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
        (
            "ExamplePanel_applyFrame(v3, v4)",
            "ExamplePanel.applyFrame(v3, v4)",
        ),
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
            "FixtureApp_HotKeyManager_register_keyCode_Swift_UInt32_modifiers_Swift_UInt32_action(v3, v4, UInt64(0x100), v5)",
            &facts
        ),
        "HotKeyManager.register(keyCode: v3, modifiers: v4, action: (UInt64(0x100), v5))"
    );
    assert_eq!(
        rewrite_expression(
            "FixtureApp_AppScanner_scanApps_completion_Swift_Array_FixtureApp_AppItem(0x100, v9)",
            &facts
        ),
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
        rewrite_expression("type_metadata_accessor_for_FixtureApp_AppItem(0)", &facts),
        "AppItem.self"
    );
    assert_eq!(
        rewrite_expression(
            "type_metadata_accessor_for_FixtureApp_HotKeyManager(0)",
            &facts
        ),
        "HotKeyManager.self"
    );
    // A public stored-property offset has no discriminator: the module,
    // capitalized owner and lowercase property columns are read.
    assert_eq!(
        rewrite_expression(
            "v4 + *(uint64_t*)&direct_field_offset_for_FixtureApp_LaunchPanel_onEscapePressed_Swift_Optional",
            &facts
        ),
        "v4 + offset_onEscapePressed"
    );
    assert_eq!(
        rewrite_expression(
            "v58 + *(uint64_t*)&direct_field_offset_for_FixtureApp_PersistenceStore_layoutURL_Foundation_URL",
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
        rewrite_expression(
            "Swift.initStaticObject(type_metadata_accessor_for_FixtureApp_HotKeyManager(0), &g_100054cd0)",
            &facts
        ),
        "Swift.initStaticObject(HotKeyManager.self, &g_100054cd0)"
    );
}

/// A callee source naming one synthetic global address as a Swift type
/// metadata accessor name.
struct Globals;

impl CalleeSource for Globals {
    fn data_name(&self, address: u64) -> Option<String> {
        (address == 0x1000_54cd0).then(|| "type_metadata_for_FixtureApp_HotKeyManager".to_owned())
    }
}

#[test]
fn synthetic_global_addresses_resolve_from_the_tables() {
    let entry = fixture_entry();
    let facts = facts_with(&entry, &Globals);
    assert_eq!(
        rewrite_expression(
            "Swift.initStaticObject(type_metadata_accessor_for_FixtureApp_HotKeyManager(0), &g_100054cd0)",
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
        render_send(
            "objc_msgSend",
            "(&NSApp).pointee, \"setActivationPolicy:\", 0",
            &facts
        )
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
    assert_eq!(rewrite_expression("(v59).pointee", &facts), "v59.pointee");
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
    assert_eq!(
        rewrite("uint64_t v1 = rdi->field_0;"),
        "let v1 = rdi.field_0"
    );
    assert_eq!(
        rewrite("uint16_t v5 = *(uint64_t*)(rsp - 0x42);"),
        "let v5 = (rsp - 0x42).pointee"
    );
    assert_eq!(
        rewrite(
            "uint8_t v3 = Swift_String_hasPrefix_Swift_String_Swift_Bool(0x753a7265646c6f66, 0xec0000003a726573, v1, v2) /* arguments inferred */;"
        ),
        "let v3 = String.hasPrefix(\"folder:user:\", v1, v2)"
    );
    assert_eq!(
        rewrite("uint64_t v6 = __result_rdx();"),
        "let v6 = result_rdx"
    );
    assert_eq!(
        rewrite("swift_bridgeObjectRetain(v2) /* arguments inferred */;"),
        "<dropped>"
    );
    assert_eq!(
        rewrite("swift_beginAccess(v7, rsp - 0x170, 1, 0);"),
        "<dropped>"
    );
    // Swift's dictionary key hashable precondition helper reports and
    // traps; the following `fatalError()` is the trap itself.
    assert_eq!(
        rewrite("KEY_TYPE_OF_DICTIONARY_VIOLATES_HASHABLE_REQUIREMENTS(String.self);"),
        "<dropped>"
    );
    assert_eq!(
        rewrite(
            "Swift_KEY_TYPE_OF_DICTIONARY_VIOLATES_HASHABLE_REQUIREMENTS_Any_Type_Swift_Never(String.self);"
        ),
        "<dropped>"
    );
    assert_eq!(
        rewrite("KEY_TYPE_OF_DICTIONARY_VIOLATES_HASHABLE_REQUIREMENTS(String.self) + 1;"),
        "KEY_TYPE_OF_DICTIONARY_VIOLATES_HASHABLE_REQUIREMENTS(String.self) + 1"
    );
    // Stack-allocation alignment masks read as the bitwise complement of
    // the low zero bits: `&`-right masks with all-ones high bits, in any
    // width, whatever the operand to the left.
    assert_eq!(
        rewrite("uint64_t v1 = rsp - 0x258 - ((__chkstk_darwin() + 0xf) & 0xfffffffffffffff0);"),
        "let v1 = rsp - 0x258 - ((__chkstk_darwin() + 0xf) & ~0xf)"
    );
    assert_eq!(
        rewrite("uint64_t v2 = (v1 + 0x7) & 0xfffffffffffffff8;"),
        "let v2 = (v1 + 0x7) & ~0x7"
    );
    assert_eq!(
        rewrite("uint64_t v3 = v2 & 0xffffffffff000000;"),
        "let v3 = v2 & ~0xffffff"
    );
    // Negative cases: a mask literal outside the right operand of a
    // bitwise `&` (addition, comparison, logical and, other bitwise
    // operators, call argument) and values that are not a complement mask
    // (`0xfffffffffffffff1`, a 32-bit-masked value) stay as the emitter
    // printed them.
    assert_eq!(
        rewrite_compiler_helpers("v0 + 0xfffffffffffffff0"),
        "v0 + 0xfffffffffffffff0"
    );
    assert_eq!(
        rewrite_compiler_helpers("v0 == 0xfffffffffffffff0"),
        "v0 == 0xfffffffffffffff0"
    );
    assert_eq!(
        rewrite_compiler_helpers("v0 | 0xfffffffffffffff0"),
        "v0 | 0xfffffffffffffff0"
    );
    assert_eq!(
        rewrite_compiler_helpers("v0 && 0xfffffffffffffff0"),
        "v0 && 0xfffffffffffffff0"
    );
    assert_eq!(
        rewrite_compiler_helpers("foo(v0, 0xfffffffffffffff0)"),
        "foo(v0, 0xfffffffffffffff0)"
    );
    assert_eq!(
        rewrite_compiler_helpers("v0 & 0xfffffffffffffff1"),
        "v0 & 0xfffffffffffffff1"
    );
    assert_eq!(
        rewrite_compiler_helpers("v0 & 0x00000000fffffff0"),
        "v0 & 0x00000000fffffff0"
    );
    // Two masks on one line each rewrite at their own `&`.
    assert_eq!(
        rewrite_compiler_helpers("(v0 & 0xfffffffffffffff0) + (v1 & 0xffffffffff000000)"),
        "(v0 & ~0xf) + (v1 & ~0xffffff)"
    );
    assert_eq!(
        rewrite_compiler_helpers("v0 + 0xfffffffffffffff0 & 0xfffffffffffffff8"),
        "v0 + 0xfffffffffffffff0 & ~0x7"
    );
    assert_eq!(rewrite("if ((v3 & 1) == 0) {"), "if (v3 & 1) == 0 {");
    assert_eq!(
        rewrite("if (v40 == 0 || x < v39) {"),
        "if v40 == 0 || x < v39 {"
    );
    assert_eq!(
        rewrite("if ((int64_t)v38 > (int64_t)v37) __trap();"),
        "if Int64(v38) > Int64(v37) { fatalError() }"
    );
    assert_eq!(rewrite("while (true) {"), "while true {");
    assert_eq!(rewrite("L_1000b069:"), "// L_1000b069:");
    assert_eq!(rewrite("goto L_1000b069;"), "// goto L_1000b069");
    assert_eq!(
        rewrite("return Self.refreshGrid(0);"),
        "return Self.refreshGrid(0)"
    );
    assert_eq!(
        rewrite("*(uint64_t*)(rsp - 0x68) = r13;"),
        "(rsp - 0x68).pointee = r13"
    );
    assert_eq!(rewrite("v19->field_20 = v23;"), "v19.field_20 = v23");
    assert_eq!(
        rewrite("uint64_t *v15 = (uint64_t *)((uint64_t)v27 + v32);"),
        "let v15: UnsafeMutablePointer<UInt64> = (UInt64(v27) + v32)"
    );
    // A pointer-typed binding's RHS integer cast is only the emitter's
    // width conversion: the Swift value is the pointer itself.
    assert_eq!(
        rewrite("void *v234 = (uint64_t)v206;"),
        "let v234: UnsafeMutableRawPointer = v206"
    );
    // The cast stays on a non-pointer declaration.
    assert_eq!(
        rewrite("uint64_t v235 = (uint64_t)v206;"),
        "let v235 = UInt64(v206)"
    );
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
    // A zero-argument selector on a plain receiver still spells the
    // member; a call with no receiver text keeps the printed call.
    let unknown = facts_unknown(&entry);
    assert_eq!(
        render_send("objc_msgSend", "app, \"run\"", &unknown).as_deref(),
        Some("app.run")
    );
    assert_eq!(
        rewrite_messages("x = objc_msgSend(app, \"run\");", &facts),
        "x = app.run();"
    );
    // Any non-empty receiver takes the member spelling, even an unknown
    // one; a call with no receiver argument keeps the printed call.
    assert_eq!(
        rewrite_messages("objc_msgSend(v1, \"run\")", &unknown),
        "v1.run"
    );
    assert_eq!(
        rewrite_messages("objc_msgSend()", &unknown),
        "objc_msgSend()"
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
    // parameters: each printed ABI argument slot is a labelled-unknown
    // placeholder, never a register name.
    let readable = readable_entry("FixturePanel_open").expect("readable entry");
    assert_eq!(readable.symbol.path, "FixturePanel.open");
    assert_eq!(
        swift_parameters(&readable.symbol, &abi),
        vec![
            "_ arg0: /* unknown */".to_owned(),
            "_ arg1: /* unknown */".to_owned()
        ]
    );
    // No ABI slots printed: an empty parameter list.
    assert!(swift_parameters(&readable.symbol, &[]).is_empty());
}

#[test]
fn raw_symbol_entry_reads_the_application_module() {
    let entry = Entry::from_raw("_$s10FixtureApp0B8DelegateC9showPanelyyF").expect("applicable");
    assert_eq!(entry.symbol.module, "FixtureApp");
    assert_eq!(entry.symbol.path, "AppDelegate.showPanel");
    assert!(entry.owner_path().is_some());
    // Compiler-generated Swift code and framework Swift functions render as
    // Swift too: a value witness or metadata accessor of an imported C type
    // (`__C`) and a Foundation method.
    let ma = Entry::from_raw("_$sSo10CGImageRefaMa").expect("metadata accessor");
    assert_eq!(ma.symbol.path, "CGImageRef.typeMetadata");
    assert!(Entry::from_raw("_$sSo6CGRectVwst").is_some());
    assert!(
        Entry::from_raw(
            "_$s10Foundation4DataV5write2to7optionsyAA3URLV_So20NSDataWritingOptionsVtKF"
        )
        .is_some()
    );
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
        suppress_globals: BTreeSet::new(),
        raw_callees: BTreeMap::new(),
    }
}

#[test]
fn merged_metadata_accessor_and_lazy_cache_variable_calls() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // A merged type metadata accessor: the type's metatype, the fixed
    // accessor arguments (context `0`, lazy cache variable, descriptor
    // address) not shown.
    assert_eq!(
        rewrite_expression(
            "merged_type_metadata_accessor_for___C_NSView(0, &lazy_cache_variable_for_type_metadata_for___C_NSView, &g_100010010)",
            &facts
        ),
        "NSView.self"
    );
    assert_eq!(
        rewrite_expression(
            "merged_type_metadata_accessor_for_FixtureApp_HotKeyManager(0, &lazy_cache_variable_for_type_metadata_for_FixtureApp_HotKeyManager, &g_100010010)",
            &facts
        ),
        "HotKeyManager.self"
    );
    // The cache variable with the emitter's address comment and the cache
    // variable's address literal with the symbol comment both name the
    // accessor's type.
    assert_eq!(
        rewrite_expression(
            "merged_type_metadata_accessor_for___C_NSView(0, &lazy_cache_variable_for_type_metadata_for___C_NSView /* 0x1000a000 */, &g_100010010)",
            &facts
        ),
        "NSView.self"
    );
    assert_eq!(
        rewrite_expression(
            "merged_type_metadata_accessor_for___C_NSView(0, 0x1000a000 /* &lazy_cache_variable_for_type_metadata_for___C_NSView */, 0x1000b000)",
            &facts
        ),
        "NSView.self"
    );
    // The lazy cache variable on its own is the metatype too.
    assert_eq!(
        rewrite_expression(
            "&lazy_cache_variable_for_type_metadata_for___C_NSLayoutConstraint",
            &facts
        ),
        "NSLayoutConstraint.self"
    );
    assert_eq!(
        rewrite_expression(
            "&lazy_cache_variable_for_type_metadata_for_FixtureApp_Panel",
            &facts
        ),
        "Panel.self"
    );
    // A merged accessor that takes a dynamic argument beyond its fixed
    // identity keeps that argument.
    assert_eq!(
        rewrite_expression(
            "merged_type_metadata_accessor_for_FixtureApp_HotKeyManager(0, 0x1000a000, 0x1000b000, v9)",
            &facts
        ),
        "HotKeyManager.self(v9)"
    );
    // A non-type argument is not swallowed.
    assert_eq!(
        rewrite_expression(
            "merged_type_metadata_accessor_for_FixtureApp_HotKeyManager(v9)",
            &facts
        ),
        "HotKeyManager.self(v9)"
    );
}

#[test]
fn protocol_conformance_descriptor_spelling_from_columns() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // A non-call argument: the runtime table's `<Type>.<Protocol>.conformance`
    // path; the `&` of a descriptor reference stays (as on a witness table
    // reference).
    assert_eq!(
        rewrite_expression(
            "protocol_conformance_descriptor_for_Dispatch_DispatchWorkItemFlags_Swift_SetAlgebra_in_Dispatch",
            &facts
        ),
        "DispatchWorkItemFlags.SetAlgebra.conformance"
    );
    assert_eq!(
        rewrite_expression(
            "&protocol_conformance_descriptor_for_FixtureApp_Entry_FixtureApp_Decodable_in_FixtureApp",
            &facts
        ),
        "&Entry.Decodable.conformance"
    );
    assert_eq!(
        rewrite_expression(
            "protocol_conformance_descriptor_for_FixtureApp_Item_Swift_Encodable_in_Swift",
            &facts
        ),
        "Item.Encodable.conformance"
    );
    // The merged descriptor record decodes to the same conformance.
    assert_eq!(
        rewrite_expression(
            "merged_protocol_conformance_descriptor_for_FixtureApp_Item_Swift_Encodable_in_Swift",
            &facts
        ),
        "Item.Encodable.conformance"
    );
    // Nested type context: the last type column is the displayed type.
    assert_eq!(
        rewrite_expression(
            "protocol_conformance_descriptor_for_FixtureApp_Outer_Inner_FixtureApp_Codable_in_FixtureApp",
            &facts
        ),
        "Inner.Codable.conformance"
    );
    // Ambiguous columns keep the printed name instead of inventing a split.
    for name in [
        "protocol_conformance_descriptor_for_FixtureApp_Entry_in_FixtureApp",
        "protocol_conformance_descriptor_for_FixtureApp_in_FixtureApp",
        "protocol_conformance_descriptor_for_FixtureApp_Entry_Decodable",
    ] {
        assert_eq!(rewrite_expression(name, &facts), name, "{name}");
    }
}

#[test]
fn arc_retainer_wrappers_cover_nested_and_assigned_expressions() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // The wrapper covers the whole expression even with nested calls and
    // commas inside: the wrapper is stripped and the inner call stays.
    assert_eq!(
        rewrite_expression(
            "objc_retainAutoreleasedReturnValue(objc_msgSend(v1, \"labelColor\"))",
            &facts
        ),
        "v1.labelColor"
    );
    assert_eq!(
        rewrite_expression("objc_retainAutoreleasedReturnValue(foo(v1, v2))", &facts),
        "foo(v1, v2)"
    );
    // The Mach-O spelling with a leading underscore.
    assert_eq!(
        rewrite_expression("_objc_retainAutoreleasedReturnValue(v9)", &facts),
        "v9"
    );
    // A pass-through wrapper around a simple value inside a larger
    // expression is unwrapped to the value (`Swift.retain` renames the C
    // call and the ARC wrapper pass shows the object it passes through).
    assert_eq!(
        rewrite_expression("objc_retain(v1) + v2", &facts),
        "v1 + v2"
    );
    // `lhs = wrapper(...)`: the wrapper covers the whole right-hand side.
    assert_eq!(
        rewrite_expression(
            "v4 = objc_retainAutoreleasedReturnValue(objc_msgSend(v1, \"labelColor\"))",
            &facts
        ),
        "v4 = v1.labelColor"
    );
    // A declaration's right-hand side is the whole expression.
    let line = source_line(
        "uint64_t v4 = objc_retainAutoreleasedReturnValue(objc_msgSend(v1, \"labelColor\"));",
        &[],
    );
    let text = line.text.trim().to_owned();
    let out = match rewrite_line_text(&line, &text, "", &facts) {
        LineOutcome::Drop => "<dropped>".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    assert_eq!(out, "let v4 = v1.labelColor");
}

#[test]
fn implicit_runtime_statements_are_dropped_only_as_whole_statements() {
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
    for statement in [
        "Swift.beginAccess(v7, rsp - 0x170, 1, 0);",
        "Swift.endAccess(rsp - 0x170);",
        "Swift.retain(v3);",
        "Swift.release(v3);",
        "Swift.bridgeObjectRetain(v2);",
        "Swift.bridgeObjectRelease(v2);",
    ] {
        assert_eq!(rewrite(statement), "<dropped>", "{statement}");
    }
    // A used or assigned result is not a bare statement: the statement is
    // kept, and a retain wrapper around a simple value unwraps to the
    // value (the pass-through ARC wrapper hides ownership).
    assert_eq!(rewrite("Swift.retain(v3) + v4;"), "v3 + v4");
    assert_eq!(rewrite("x = Swift.retain(v3);"), "x = v3");
    // A declaration keeps the assigned call until result-assigned forms are
    // handled.
    assert_eq!(
        rewrite("uint64_t v2 = swift_beginAccess(v7, rsp - 0x170, 1, 0);"),
        "let v2 = Swift.beginAccess(v7, rsp - 0x170, 1, 0)"
    );
    assert_eq!(
        rewrite("uint64_t v2 = swift_bridgeObjectRetain(v2);"),
        "let v2 = Swift.bridgeObjectRetain(v2)"
    );
}

#[test]
fn self_field_in_cast_parenthesised_operand_keeps_balanced_parentheses() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts.self_spills = vec!["rsp - 0x68".to_owned()];
    let settings = "direct_field_offset_for_FixtureApp_AppDelegate_settings_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_PanelSettings";
    let line = source_line(
        &format!("uint64_t *v4 = (uint64_t *)(*(uint64_t*)&{settings} /* 0x8010 */ + r13);"),
        &[],
    );
    let text = line.text.trim().to_owned();
    let out = match rewrite_line_text(&line, &text, "", &facts) {
        LineOutcome::Drop => "<dropped>".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    // Balanced parentheses; a field read from `self` drops the pointer
    // type annotation (`let v14 = self.modeControl`).
    assert_eq!(out, "let v4 = self.settings");
    assert_eq!(out.matches('(').count(), out.matches(')').count(), "{out}");
    assert_eq!(
        rewrite_expression(&format!("*(uint64_t*)&{settings} + r13"), &facts),
        "self.settings"
    );
    // A cast parenthesised operand: balanced, and the cast is stripped.
    assert_eq!(
        rewrite_expression(
            &format!("(uint64_t *)(*(uint64_t*)&{settings} + r13)"),
            &facts
        ),
        "self.settings"
    );
    assert_eq!(
        rewrite_expression(
            &format!("(uint64_t *)(*(uint64_t *)&{settings} + r13)"),
            &facts
        ),
        "self.settings"
    );
    // A load inside a call argument keeps the call's parentheses.
    assert_eq!(
        rewrite_expression(&format!("retain(*(uint64_t*)&{settings} + r13)"), &facts),
        "retain(self.settings)"
    );
    // The public stored-property spelling (no discriminator) behaves the
    // same way.
    let public = "direct_field_offset_for_FixtureApp_AppDelegate_settings_FixtureApp_PanelSettings";
    let line = source_line(
        &format!("uint64_t *v4 = (uint64_t *)(*(uint64_t*)&{public} /* 0x8010 */ + r13);"),
        &[],
    );
    let text = line.text.trim().to_owned();
    let out = match rewrite_line_text(&line, &text, "", &facts) {
        LineOutcome::Drop => "<dropped>".to_owned(),
        LineOutcome::Keep(text) => text,
    };
    assert_eq!(out, "let v4 = self.settings");
}

#[test]
fn zero_parameter_swift_entry_prints_empty_parentheses() {
    // A parsed raw Swift symbol with no parameters states an empty
    // parameter list: the C header's ABI register names are not Swift
    // parameters.
    let entry = Entry::from_raw("_$s10FixtureApp0B8DelegateC9showPanelyyF").expect("entry");
    assert!(entry.params_known);
    assert!(entry.symbol.parameters.is_empty());
    let mut function = hir(ENTRY, 2);
    let calls = CallTable::default();
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_showPanel(uint64_t rdi, uint64_t rsi) {",
            &[("AppDelegate_showPanel", TokenKind::Function, 1)],
        ),
        source_line("    return 0;", &[("return", TokenKind::Keyword, 2)]),
        source_line("}", &[]),
    ];
    // The raw symbol spelling reaches the parsed entry.
    let names = Names {
        entry: ENTRY,
        name: "_$s10FixtureApp0B8DelegateC9showPanelyyF",
    };
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    assert!(
        out.text().contains("func AppDelegate.showPanel() {"),
        "{}",
        out.text()
    );
    // Unknown arity (a readable identifier without a parsed mangling):
    // the printed ABI registers stand in.
    let readable = readable_entry("AppDelegate_showPanel").expect("readable entry");
    assert!(!readable.params_known);
    let mut function = hir(ENTRY, 2);
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_showPanel(uint64_t rdi, uint64_t rsi) {",
            &[("AppDelegate_showPanel", TokenKind::Function, 1)],
        ),
        source_line("    return 0;", &[("return", TokenKind::Keyword, 2)]),
        source_line("}", &[]),
    ];
    let names = Names {
        entry: ENTRY,
        name: "AppDelegate_showPanel",
    };
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    assert!(
        out.text()
            .contains("func AppDelegate.showPanel(_ arg0: /* unknown */, _ arg1: /* unknown */) {"),
        "{}",
        out.text()
    );
}

#[test]
fn zero_argument_sends_through_stack_slot_receivers() {
    let entry = fixture_entry();
    let facts = facts_unknown(&entry);
    // The emitted C receiver reads a stack slot: the `objc_msgSend` call is
    // rewritten as a member call on the slot read.
    assert_eq!(
        rewrite_expression(
            "objc_msgSend(*(uint64_t*)(rsp - 0x68), \"labelColor\")",
            &facts
        ),
        "(rsp - 0x68).pointee.labelColor"
    );
    // The already simplified receiver spelling works the same way.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "(rsp - 0x68).pointee, \"labelColor\"",
            &facts
        )
        .as_deref(),
        Some("(rsp - 0x68).pointee.labelColor")
    );
    // A receiver with arguments still takes the bridging method form.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "*(uint64_t*)(rsp - 0x40), \"addRowWithViews:\", v3",
            &facts
        )
        .as_deref(),
        Some("(rsp - 0x40).pointee.add(rowWithViews: v3)")
    );
}

/// A callee source answering the function's own Swift entry name, raw
/// Swift symbols for call addresses and stored-property field offsets.
struct RawCallees {
    entry: u64,
    name: &'static str,
    raws: &'static [(u64, &'static str)],
    fields: &'static [(u64, &'static str)],
}

impl CalleeSource for RawCallees {
    fn defined_name(&self, address: u64) -> Option<String> {
        (address == self.entry).then(|| self.name.to_owned())
    }

    fn name(&self, address: u64) -> Option<String> {
        self.defined_name(address)
    }

    fn swift_raw_name(&self, which: TableName) -> Option<String> {
        match which {
            TableName::Function(address) => self
                .raws
                .iter()
                .find(|(at, _)| *at == address)
                .map(|(_, raw)| (*raw).to_owned()),
            _ => None,
        }
    }

    fn data_swift_field(&self, address: u64) -> Option<swift_names::SwiftFieldOffset> {
        let (_, raw) = self.fields.iter().find(|(at, _)| *at == address)?;
        swift_names::field_offset(raw)
    }
}

/// A source line whose `Function` token carries the call target's address.
fn callee_line(text: &str, callee: &str, address: u64, origin: OriginId) -> SourceLine {
    let mut line = source_line(text, &[(callee, TokenKind::Function, origin)]);
    line.tokens[0].entity = Some(EntityRef::Address { address });
    line
}

#[test]
fn raw_callee_mangling_names_dispatch_extension_calls() {
    const GLOBAL_RAW: &str =
        "_$sSo17OS_dispatch_queueC8DispatchE6global3qosAbC0D3QoSV0G6SClassO_tFZ";
    const ASYNC_AFTER_RAW: &str = "_$sSo17OS_dispatch_queueC8DispatchE10asyncAfter8deadline3qos5flags7executeyAC0D4TimeV_AC0D3QoSVAC0D13WorkItemFlagsVyyXBtF";
    let global = "static_extension_in_Dispatch___C_OS_dispatch_queue_global_qos_Dispatch_DispatchQoS_QoSClass___C_OS_dispatch_queue";
    let async_after =
        "_extension_in_Dispatch___C_OS_dispatch_queue_asyncAfter_deadline_qos_flags_execute";
    let callees = RawCallees {
        entry: ENTRY,
        name: "AppDelegate_demoMethod",
        raws: &[(0x2000, GLOBAL_RAW), (0x2010, ASYNC_AFTER_RAW)],
        fields: &[],
    };
    let global_line = callee_line(
        &format!("    uint64_t v1 = {global}(v7);"),
        global,
        0x2000,
        2,
    );
    let async_line = callee_line(
        &format!("    uint64_t v2 = {async_after}(0, v4, v14, v16);"),
        async_after,
        0x2010,
        3,
    );
    let entry = fixture_entry();
    let mut facts = facts_with(&entry, &callees);
    facts.raw_callees = callee_raw_names(&[global_line.clone(), async_line.clone()], &callees);
    assert_eq!(
        facts.raw_callees.get(global).map(String::as_str),
        Some(GLOBAL_RAW)
    );
    assert_eq!(
        rewrite_expression(&format!("{global}(v7)"), &facts),
        "OS_dispatch_queue.global(qos: v7)"
    );
    assert_eq!(
        rewrite_expression(&format!("{async_after}(0, v4, v14, v16)"), &facts),
        "OS_dispatch_queue.asyncAfter(deadline: 0, qos: v4, flags: v14, execute: v16)"
    );
    // A label count that does not pair with the arguments keeps them
    // unlabeled; a name with no raw mangling stays as printed.
    assert_eq!(
        rewrite_expression(&format!("{async_after}(v1)"), &facts),
        "OS_dispatch_queue.asyncAfter(v1)"
    );
    assert_eq!(
        rewrite_expression(
            "_extension_in_Fixture___C_OS_dispatch_queue_unparsed(v1)",
            &facts
        ),
        "_extension_in_Fixture___C_OS_dispatch_queue_unparsed(v1)"
    );
    // The renderer builds the same map from the emitted lines' tokens.
    let mut function = hir(ENTRY, 3);
    let calls = CallTable::default();
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[("AppDelegate_demoMethod", TokenKind::Function, 1)],
        ),
        global_line,
        async_line,
        source_line("}", &[]),
    ];
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &callees, &mut out));
    let rendered = out.text();
    assert!(
        rendered.contains("let v1 = OS_dispatch_queue.global(qos: v7)"),
        "{rendered}"
    );
    assert!(
        rendered.contains(
            "let v2 = OS_dispatch_queue.asyncAfter(deadline: 0, qos: v4, flags: v14, execute: v16)"
        ),
        "{rendered}"
    );
    assert!(!rendered.contains("_extension_in_"), "{rendered}");
}

#[test]
fn stored_property_offset_globals_resolve_to_self_or_offset_field() {
    let callees = RawCallees {
        entry: ENTRY,
        name: "AppDelegate_demoMethod",
        raws: &[],
        fields: &[
            (
                0x10002000,
                "$s10FixtureApp11AppDelegateC6layout10FixtureApp12LaunchLayoutVvpWvd",
            ),
            (0x10002008, "_$s4Zeta6WidgetC5panelAA13PanelSettingsCvpWvd"),
            (0x10002010, "_$s4Zeta3BoxC5valuexSgvpWvd"),
        ],
    };
    let entry = fixture_entry();
    let facts = facts_with(&entry, &callees);
    // A stored-property offset of the function's own class is `self.field`.
    assert_eq!(rewrite_expression("g_10002000", &facts), "self.layout");
    assert_eq!(
        rewrite_expression("g_10002000 + r13", &facts),
        "self.layout"
    );
    // Another class's offset is `offset_<field>`, never `self.`.
    assert_eq!(rewrite_expression("g_10002008", &facts), "offset_panel");
    // A generic instantiation's offset is not the class's own field.
    assert_eq!(rewrite_expression("g_10002010", &facts), "offset_value");
    // The address is replaced inside expressions as well.
    assert_eq!(
        rewrite_expression("(v106 + g_10002000).pointee", &facts),
        "(v106 + self.layout).pointee"
    );
    // An address the callee source does not name stays as printed.
    assert_eq!(rewrite_expression("g_10002018", &facts), "g_10002018");
}

#[test]
fn void_functions_drop_simple_return_values() {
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
    assert_eq!(rewrite("return v3;"), "return");
    assert_eq!(rewrite("return 0;"), "return");
    assert_eq!(rewrite("return 1;"), "return");
    assert_eq!(rewrite("return 0x10;"), "return");
    assert_eq!(rewrite("return nil;"), "return");
    // A single-statement `if` keeps the bare return inside the braces.
    assert_eq!(rewrite("if (v3 == 0) return v3;"), "if v3 == 0 { return }");
    // A call, compound expression or member access is not a plain value.
    assert_eq!(rewrite("return foo();"), "return foo()");
    assert_eq!(rewrite("return v3 + 1;"), "return v3 + 1");
    assert_eq!(rewrite("return v3.field;"), "return v3.field");
    // A non-Void function keeps its returned value.
    let mut valued = fixture_entry();
    valued.symbol.result = Some("Swift.Int".to_owned());
    let valued_facts = self::facts(&valued);
    let line = source_line("return v3;", &[]);
    match rewrite_line_text(&line, "return v3;", "", &valued_facts) {
        LineOutcome::Keep(text) => assert_eq!(text, "return v3"),
        LineOutcome::Drop => panic!("non-Void return dropped"),
    }
    let line = source_line("if (v3 == 0) return v3;", &[]);
    match rewrite_line_text(&line, "if (v3 == 0) return v3;", "", &valued_facts) {
        LineOutcome::Keep(text) => assert_eq!(text, "if v3 == 0 { return v3 }"),
        LineOutcome::Drop => panic!("non-Void return dropped"),
    }
}

#[test]
fn dead_selector_bindings_are_dropped_with_origins_kept() {
    let mut function = hir(ENTRY, 6);
    let calls = CallTable::default();
    let o = |instruction: u32| instruction + 1;
    let globals = SelectorGlobals;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        // Dead selector-ref global load: rewritten to
        // `Selector("addSubview:")` and never used again, so the binding
        // is dropped.
        source_line(
            "    uint64_t v12 = g_100050000;",
            &[("g_100050000", TokenKind::Global, o(1))],
        ),
        // A selector-ref binding a later line uses stays.
        source_line(
            "    uint64_t v3 = g_100050010;",
            &[("g_100050010", TokenKind::Global, o(2))],
        ),
        source_line(
            "    objc_msgSend(v1, \"setAction:\", v3);",
            &[("objc_msgSend", TokenKind::Function, o(3))],
        ),
        source_line("    return 0;", &[("return", TokenKind::Keyword, o(4))]),
        source_line("}", &[("}", TokenKind::Punct, o(5))]),
    ];
    let mut out = decompilation(lines);
    // The fixture's own symbol name is the readable identifier; the
    // selector globals answer through the callee source.
    assert!(render(&mut function, &calls, &globals, &mut out));
    let rendered = out.text();
    let texts: Vec<&str> = out.lines.iter().map(|line| line.text.trim()).collect();
    assert!(
        texts
            .iter()
            .any(|text| *text == "let v3 = Selector(\"setAction:\")"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("addSubview"),
        "dead selector binding kept:\n{rendered}"
    );
    // Every instruction the C text cited stays cited by the Swift lines,
    // including the dropped selector-binding line's instruction.
    let mut cited = vec![false; 6];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for instruction in 0..6 {
        assert!(
            cited[instruction],
            "instruction {instruction} uncited:\n{rendered}"
        );
    }
}

/// A callee source naming the function's own readable entry and
/// selector-reference globals.
struct SelectorGlobals;

impl CalleeSource for SelectorGlobals {
    fn defined_name(&self, address: u64) -> Option<String> {
        (address == ENTRY).then(|| "AppDelegate_demoMethod".to_owned())
    }

    fn name(&self, address: u64) -> Option<String> {
        self.defined_name(address)
    }

    fn objc_selector(&self, address: u64) -> Option<String> {
        match address {
            0x100050000 => Some("addSubview:".to_owned()),
            0x100050010 => Some("setAction:".to_owned()),
            0x100050020 => Some("openSettings".to_owned()),
            0x100050030 => Some("doThing:with:".to_owned()),
            _ => None,
        }
    }
}

#[test]
fn selector_global_spelling_follows_selector_shape() {
    let entry = fixture_entry();
    let globals = SelectorGlobals;
    let facts = facts_with(&entry, &globals);
    // One rule for a selector-ref global: a no-argument selector (no
    // colon) is `#selector(name)`; a selector with arguments keeps the
    // `Selector("name:...")` string spelling.
    assert_eq!(
        rewrite_expression("g_100050020", &facts),
        "#selector(openSettings)"
    );
    assert_eq!(
        rewrite_expression("g_100050010", &facts),
        "Selector(\"setAction:\")"
    );
    assert_eq!(
        rewrite_expression("g_100050030", &facts),
        "Selector(\"doThing:with:\")"
    );
}

#[test]
fn selector_binding_used_before_its_declaration_is_dead() {
    let mut function = hir(ENTRY, 5);
    let calls = CallTable::default();
    let o = |instruction: u32| instruction + 1;
    let globals = SelectorGlobals;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        // The only mention of `v12` precedes its selector binding: a
        // mention before the declaration is not a use of this binding.
        source_line("    v11 = v12;", &[("v12", TokenKind::Local, o(1))]),
        source_line(
            "    uint64_t v12 = g_100050010;",
            &[("g_100050010", TokenKind::Global, o(2))],
        ),
        source_line("    return 0;", &[("return", TokenKind::Keyword, o(3))]),
        source_line("}", &[("}", TokenKind::Punct, o(4))]),
    ];
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &globals, &mut out));
    let rendered = out.text();
    assert!(
        !texts_contain(&out, "Selector(\"setAction:\")"),
        "dead selector binding kept:\n{rendered}"
    );
    let mut cited = vec![false; 5];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for instruction in 0..5 {
        assert!(
            cited[instruction],
            "instruction {instruction} uncited:\n{rendered}"
        );
    }
}

/// Whether any surviving line of `out` contains `needle`.
fn texts_contain(out: &Decompilation, needle: &str) -> bool {
    out.lines.iter().any(|line| line.text.contains(needle))
}

#[test]
fn arc_noise_statements_and_wrappers() {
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
    // A self-assignment release is ARC bookkeeping: dropped.
    assert_eq!(rewrite("v3 = Swift.release(v3);"), "<dropped>");
    assert_eq!(rewrite("swift_release(v3);"), "<dropped>");
    assert_eq!(rewrite("Swift.retain(v3);"), "<dropped>");
    assert_eq!(
        rewrite("Swift.retainAutoreleasedReturnValue(v3);"),
        "<dropped>"
    );
    // A release through a call dropped completely: the statement is gone.
    assert_eq!(rewrite("Swift.bridgeObjectRelease(v3);"), "<dropped>");
    // A wrapper around a simple value inside an expression unwraps to the
    // value (the pass-through ARC wrapper hides ownership).
    assert_eq!(
        rewrite("return Self.foo(Swift.release(v140));"),
        "return Self.foo(v140)"
    );
    assert_eq!(
        rewrite("let v10 = Double._bridgeToObjectiveC(Swift.release(v7));"),
        "let v10 = Double._bridgeToObjectiveC(v7)"
    );
    // A wrapper around a compound argument or in the middle of an
    // expression keeps its shape when the argument is not simple.
    assert_eq!(
        rewrite_expression("Self.foo(Swift.release(v1 + v2))", &facts),
        "Self.foo(Swift.release(v1 + v2))"
    );
    assert_eq!(
        rewrite_expression("Self.foo(Swift.release(v140), v2)", &facts),
        "Self.foo(v140, v2)"
    );
    assert_eq!(
        rewrite_expression("Swift.retain(v1) + v2", &facts),
        "v1 + v2"
    );
    // A release of an object inside a call argument: the ownership call is
    // stripped, the object stays.
    assert_eq!(
        rewrite_expression("Self.foo(Swift.release(v140))", &facts),
        "Self.foo(v140)"
    );
}

#[test]
fn throwing_functions_render_throws_in_the_header() {
    // A throwing method from its raw symbol (`() throws -> Swift.Int`).
    let render_header = |raw: &'static str, abi: &'static str| -> String {
        let names = Names {
            entry: ENTRY,
            name: raw,
        };
        let calls = CallTable::default();
        let header = format!("uint64_t Entry_{abi}(uint64_t rdi, uint64_t rsi) {{");
        let lines = vec![
            source_line(&header, &[("Entry_", TokenKind::Function, 1)]),
            source_line("    return 0;", &[("return", TokenKind::Keyword, 2)]),
            source_line("}", &[]),
        ];
        let mut function = hir(ENTRY, 2);
        let mut out = decompilation(lines);
        assert!(render(&mut function, &calls, &names, &mut out));
        out.lines[0].text.clone()
    };
    assert_eq!(
        render_header("_$s10FixtureApp0A7ScannerC10throwsOnlySiyKF", "throwsOnly"),
        "func FixtureScanner.throwsOnly() throws -> Int {"
    );
    // An async throwing function prints its `throws` clause (async
    // scheduling is not otherwise rendered).
    assert_eq!(
        render_header(
            "_$s10FixtureApp0A7ScannerC11asyncThrowsSiyYaKF",
            "asyncThrows"
        ),
        "func FixtureScanner.asyncThrows() async throws -> Int {"
    );
    // The effect clause keeps `async` on its own.
    assert_eq!(
        render_header("_$s10FixtureKit5PanelC7compute1x1ySbSi_SitYaKF", "compute"),
        "func Panel.compute(x: Int, y: Int) async throws -> Bool {"
    );
    // A closure-typed parameter is typed from the symbol (label and type).
    assert_eq!(
        render_header(
            "_$s10FixtureApp0A7ScannerC8scanApps10completionyySayAA0B4ItemVGXE_tF",
            "scanApps"
        ),
        "func FixtureScanner.scanApps(completion: ([FixtureApp.AppItem]) -> ()) {"
    );
}

#[test]
fn mangled_metadata_records_spell_the_type() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // A printed mangled metadata record (`_s...Md` cache variable,
    // `_s...MR` mangled-name reference, merged `Tm`): the type's metatype;
    // a reference's `&` drops with it.
    assert_eq!(
        rewrite_expression("&_sShySSGMd", &facts),
        "Set<String>.self"
    );
    assert_eq!(rewrite_expression("_sShySSGMR", &facts), "Set<String>.self");
    assert_eq!(
        rewrite_expression("&_sShySSGMdTm", &facts),
        "Set<String>.self"
    );
    assert_eq!(
        rewrite_expression("&_sSDySSSiGMd", &facts),
        "Dictionary<String, Int>.self"
    );
    assert_eq!(
        rewrite_expression("&_s10Foundation4DataVMd", &facts),
        "Data.self"
    );
}

#[test]
fn mangled_name_instantiation_spells_the_metatype() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts.module_name = "FixtureApp".to_owned();
    // A printed mangled metadata record (`&_s...Md`): the call takes the
    // type's metatype and the metadata-record arguments are dropped.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&_sShySSGMd, UInt64(0x100046220) /* _sShySSGMR */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(Set<String>.self)"
    );
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&_sSDySSSiGMd, UInt64(0x100046228) /* _sSDySSSiGMR */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(Dictionary<String, Int>.self)"
    );
    // The plain runtime spelling the emitter prints (no module alias):
    // the metadata record is still read from its mangling.
    assert_eq!(
        rewrite_expression(
            "instantiateConcreteTypeFromMangledNameV2(&_sShySSGMd, UInt64(0x100046220) /* _sShySSGMR */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(Set<String>.self)"
    );
    assert_eq!(
        rewrite_expression(
            "__swift_instantiateConcreteTypeFromMangledNameV2(&NSView, UInt64(0x100047390) /* NSView */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(NSView.self)"
    );
    // A named type path: its metatype, the context address dropped.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&NSView, UInt64(0x100047390) /* NSView */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(NSView.self)"
    );
    // The module name the emitter prints for a nominal type (`&FixtureApp`,
    // `&Dispatch`) is not a Swift type: the call stays as printed.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&Dispatch, UInt64(0x100046cc0) /* Dispatch */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(&Dispatch, UInt64(0x100046cc0) /* Dispatch */)"
    );
    // An argument the tables do not name keeps the call as printed.
    assert_eq!(
        rewrite_expression("FixtureApp(&_sBogusMd, UInt64(0x1000))", &facts),
        "Swift.instantiateConcreteTypeFromMangledName(&_sBogusMd, UInt64(0x1000))"
    );
    // The emitted C prints the metadata address as a C cast
    // (`(uint64_t)0x... /* symbol */`): the tail still drops for a mangled
    // metadata record and for a plain named type path.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&_sShySSGMd, (uint64_t)0x100046220 /* _sShySSGMR */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(Set<String>.self)"
    );
    // A symbol comment spelling the type with `.self` is stripped before
    // the address is read.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&_sShySSGMd, (uint64_t)0x100046220 /* Set<String>.self */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(Set<String>.self)"
    );
    // A symbol comment with a comma inside a generic type does not split
    // the metadata address argument.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&_sSDySSSiGMd, (uint64_t)0x100046228 /* Dictionary<String, Int>.self */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(Dictionary<String, Int>.self)"
    );
    // A plain named path without `.self` (`&KeyedEncodingContainer`) is a
    // metatype too; the metadata address tail drops.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&KeyedEncodingContainer, (uint64_t)0x100046248 /* KeyedEncodingContainer */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(KeyedEncodingContainer.self)"
    );
    assert_eq!(
        rewrite_expression(
            "__swift_instantiateConcreteTypeFromMangledNameV2(&NSView, (uint64_t)0x100047390 /* NSView */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(NSView.self)"
    );
    // A module name (`&Dispatch`) keeps the printed arguments; the C
    // address cast is spelled as Swift `UInt64(...)`.
    assert_eq!(
        rewrite_expression(
            "FixtureApp(&Dispatch, (uint64_t)0x100046cc0 /* Dispatch */)",
            &facts
        ),
        "Swift.instantiateConcreteTypeFromMangledName(&Dispatch, UInt64(0x100046cc0) /* Dispatch */)"
    );
}

#[test]
fn arm64_hex_offset_literals_are_not_register_names() {
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    // The arm64 self register is `x20`; parameter registers are `x0`..`x7`.
    // A hex offset literal must keep its digits (`0x20` is not `0` + self).
    facts.self_register = "x20";
    facts
        .param_names
        .insert("x20".to_owned(), "self".to_owned());
    facts.param_names.insert("x0".to_owned(), "arg0".to_owned());
    facts.param_names.insert("x1".to_owned(), "to".to_owned());
    assert_eq!(
        rewrite_names_and_fields("*(uint64_t*)(v17 + 0x20)", &facts),
        "*(uint64_t*)(v17 + 0x20)"
    );
    // The parameter registers `x0` and `x1` are not rewritten inside the
    // hex literals `0x0` and `0x1` either.
    assert_eq!(rewrite_names_and_fields("0x0", &facts), "0x0");
    assert_eq!(rewrite_names_and_fields("0x1", &facts), "0x1");
    assert_eq!(
        rewrite_expression("*(uint64_t*)(v17 + 0x20)", &facts),
        "(v17 + 0x20).pointee"
    );
    assert_eq!(
        rewrite_expression("(self + 0x20).pointee", &facts),
        "(self + 0x20).pointee"
    );
    // A bare register token still maps to its Swift name.
    assert_eq!(
        rewrite_names_and_fields("self + x20", &facts),
        "self + self"
    );
    // The exact residual `self + 0self` zero offset is just `self`.
    assert_eq!(rewrite_expression("self + 0self", &facts), "self");
}

/// A `SendFact` for a synthetic message send (the per-call receiver class
/// facts the renderer receives from the Objective-C source layer).
fn send_fact(
    selector: &str,
    class: Option<&str>,
    class_method: bool,
) -> crate::decompile::objc_messages::SendFact {
    crate::decompile::objc_messages::SendFact {
        instruction: 0,
        class: class.map(str::to_owned),
        class_method,
        selector: selector.to_owned(),
        super_send: false,
    }
}

/// Rewrite lines through the whole `rewrite_all` pass (line fact matching,
/// declaration/expression passes and the alloc/init fold) and return their
/// trimmed texts.
fn rewrite_lines(lines: Vec<SourceLine>, facts: &Facts<'_>, instructions: u32) -> Vec<String> {
    let mut origins = OriginTable::new();
    for instruction in 0..instructions {
        origins.single(instruction);
    }
    let out = rewrite_all(&lines, 0, facts, &mut origins, instructions).expect("rewritten");
    out.iter().map(|line| line.text.trim().to_owned()).collect()
}

#[test]
fn arm64_selector_stub_identifier_reconstructs_selectors() {
    // The arm64 `objc_msgSend$<selector>` stub is printed as an identifier:
    // colons become underscores and the printer drops the trailing
    // underscore; a table name may keep it. Internal underscores are the
    // colon segments and the trailing underscore, when present, is the
    // selector's last colon.
    for stub in [
        "initWithTitle_action_keyEquivalent_",
        "initWithTitle_action_keyEquivalent",
    ] {
        let candidates = stub_selector_candidates(stub);
        assert_eq!(
            candidates.first().map(String::as_str),
            Some("initWithTitle:action:keyEquivalent:"),
            "{stub}: {candidates:?}"
        );
        assert_eq!(
            crate::decompile::swift_expr::swift_labels(&candidates[0]),
            vec!["title", "action", "keyEquivalent"],
            "{stub}"
        );
    }
    assert_eq!(
        stub_selector_candidates("setRowSpacing_"),
        vec!["setRowSpacing:"]
    );
    assert_eq!(stub_selector_candidates("setAction_"), vec!["setAction:"]);
    // A setter whose trailing underscore the printer dropped keeps its
    // colon: a zero-argument selector without "set<Upper>" stays bare.
    assert_eq!(
        stub_selector_candidates("setRowSpacing")
            .first()
            .map(String::as_str),
        Some("setRowSpacing:")
    );
    assert_eq!(
        stub_selector_candidates("locationInWindow")
            .first()
            .map(String::as_str),
        Some("locationInWindow")
    );
    assert_eq!(stub_selector_candidates(""), Vec::<String>::new());
    assert_eq!(stub_selector_candidates("_"), Vec::<String>::new());
    // A recovered selector matches the stub identifier in either spelling.
    assert!(stub_names_selector("setRowSpacing", "setRowSpacing:"));
    assert!(stub_names_selector("setRowSpacing_", "setRowSpacing:"));
    assert!(stub_names_selector(
        "initWithTitle_action_keyEquivalent",
        "initWithTitle:action:keyEquivalent:"
    ));
    assert!(stub_names_selector("locationInWindow", "locationInWindow"));
    assert!(!stub_names_selector("setRowSpacing", "setTitle:"));
    // The line matcher offers the reconstructed selector, so the recovered
    // send fact attaches whether the printer kept the trailing underscore or
    // dropped it.
    for stub in [
        "objc_msgSend_initWithTitle_action_keyEquivalent_",
        "objc_msgSend_initWithTitle_action_keyEquivalent",
    ] {
        let printed = printed_message_selectors(&format!("{stub}(v1, v2, v3, v4)"));
        assert_eq!(
            printed
                .first()
                .and_then(|candidates| candidates.first())
                .map(String::as_str),
            Some("initWithTitle:action:keyEquivalent:"),
            "{stub}: {printed:?}"
        );
        assert!(stub_selector_matches(
            "initWithTitle:action:keyEquivalent:",
            &printed[0][0]
        ));
    }
}

#[test]
fn arm64_selector_stub_initializer_keeps_arguments_and_receiver_class() {
    // `NSMenuItem(title:action:keyEquivalent:)` on arm64: the stub name is
    // the selector with its colons as underscores (with or without the
    // trailing underscore the printer drops). The per-call class fact
    // (`send_facts`) names the receiver class, the printed arguments after
    // the receiver stay labelled, and the alloc/init pair folds to the
    // Swift initializer call.
    for stub in [
        "objc_msgSend_initWithTitle_action_keyEquivalent_",
        "objc_msgSend_initWithTitle_action_keyEquivalent",
    ] {
        let entry = fixture_entry();
        let mut facts = facts(&entry);
        facts.send_facts = vec![send_fact(
            "initWithTitle:action:keyEquivalent:",
            Some("NSMenuItem"),
            false,
        )];
        let o = |instruction: u32| instruction + 1;
        let lines = vec![
            source_line(
                "uint64_t AppDelegate_demoMethod() {",
                &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
            ),
            source_line(
                "    uint64_t v1 = objc_allocWithZone(g_100000010 /* NSMenuItem */);",
                &[("objc_allocWithZone", TokenKind::Function, o(1))],
            ),
            source_line(
                &format!("    uint64_t v6 = {stub}(v1, v2, v3, v4);"),
                &[(stub, TokenKind::Function, o(2))],
            ),
            source_line("    return v6;", &[("return", TokenKind::Keyword, o(3))]),
            source_line("}", &[("}", TokenKind::Punct, o(4))]),
        ];
        let texts = rewrite_lines(lines, &facts, 5);
        assert!(
            texts
                .iter()
                .any(|text| text == "let v6 = NSMenuItem(title: v2, action: v3, keyEquivalent: v4)"),
            "{stub}: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains("v1.init")),
            "{stub}: {texts:?}"
        );
    }
}

#[test]
fn arm64_selector_stub_notes_strip_and_arm64_arguments_stay() {
    // The emitter's notes around the receiver and arguments are comments,
    // not arguments: the arm64 register arguments after the receiver are the
    // initializer's arguments, and `self` is the self register `x20`.
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts.self_register = "x20";
    facts.send_facts = vec![send_fact(
        "initWithTitle:action:keyEquivalent:",
        Some("NSMenuItem"),
        false,
    )];
    assert_eq!(
        render_send(
            "objc_msgSend_initWithTitle_action_keyEquivalent_",
            "x20 /* inferred receiver */, x23, x20, x24",
            &facts
        )
        .as_deref(),
        Some("self.init(title: x23, action: x20, keyEquivalent: x24)")
    );
    // The receiver-only call (no arguments printed) keeps the placeholders
    // for the selector's colons instead of dropping them.
    assert_eq!(
        render_send(
            "objc_msgSend_initWithTitle_action_keyEquivalent",
            "x20 /* inferred receiver */",
            &facts
        )
        .as_deref(),
        Some(
            "self.init(title: /* arguments not recovered */, action: /* arguments not recovered */, keyEquivalent: /* arguments not recovered */)"
        )
    );
}

#[test]
fn arm64_selector_stub_setter_arguments_and_sdk_mapping() {
    let entry = fixture_entry();
    let plain_facts = facts(&entry);
    // Without a receiver class the selector's own colons give the bridging
    // member call with the printed argument (both stub spellings).
    let rewrite = |text: &str, facts: &Facts<'_>| -> String {
        let line = source_line(text, &[]);
        let trimmed = text.trim();
        match rewrite_line_text(&line, trimmed, "", facts) {
            LineOutcome::Drop => "<dropped>".to_owned(),
            LineOutcome::Keep(text) => text,
        }
    };
    assert_eq!(
        rewrite(
            "uint64_t v7 = objc_msgSend_setRowSpacing_(v2, d0);",
            &plain_facts
        ),
        "let v7 = v2.setRowSpacing(d0)"
    );
    assert_eq!(
        rewrite(
            "uint64_t v7 = objc_msgSend_setRowSpacing(v2, d0);",
            &plain_facts
        ),
        "let v7 = v2.setRowSpacing(d0)"
    );
    // With the receiver class from the send facts, the SDK table's setter
    // property is applied (`setRowSpacing:` is `rowSpacing`).
    let mut grid_facts = self::facts(&entry);
    grid_facts.send_facts = vec![send_fact("setRowSpacing:", Some("NSGridView"), false)];
    assert_eq!(
        rewrite("objc_msgSend_setRowSpacing_(v2, d0);", &grid_facts),
        "v2.rowSpacing = d0"
    );
    // The SDK method row keeps its label and argument (`addItem:` on NSMenu).
    let mut menu_facts = self::facts(&entry);
    menu_facts.send_facts = vec![send_fact("addItem:", Some("NSMenu"), false)];
    assert_eq!(
        rewrite("objc_msgSend_addItem_(v2, v3);", &menu_facts),
        "v2.add(item: v3)"
    );
    // A zero-argument selector stays a member access (`locationInWindow` on
    // NSEvent), not a call with an invented colon.
    let mut event_facts = self::facts(&entry);
    event_facts.send_facts = vec![send_fact("locationInWindow", Some("NSEvent"), false)];
    assert_eq!(
        rewrite("objc_msgSend_locationInWindow(v1);", &event_facts),
        "v1.locationInWindow"
    );
}

#[test]
fn arm64_selector_stub_unknown_selector_stays_readable() {
    let entry = fixture_entry();
    let unknown = facts_unknown(&entry);
    // An unknown selector with arguments keeps every argument in the
    // bridging call; an unknown zero-argument selector is a member access.
    assert_eq!(
        rewrite_messages("x = objc_msgSend_unknownThing(v1, v2);", &unknown),
        "x = v1.unknown(thing: v2);"
    );
    assert_eq!(
        rewrite_messages("x = objc_msgSend_locationInWindow(v1);", &unknown),
        "x = v1.locationInWindow;"
    );
    // A stub name with nothing after the prefix stays as printed.
    assert_eq!(
        rewrite_messages("x = objc_msgSend_(v1);", &unknown),
        "x = objc_msgSend_(v1);"
    );
}

#[test]
fn mangled_value_arguments_spell_their_swift_path() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // An enum case's constructor witness (`...FWC`, an application-module
    // synthetic name) used as a call argument: the enum's case reference.
    assert_eq!(
        rewrite_expression(
            "_s8Dispatch0A3QoSV0B6SClassO13userInitiatedyA2EmFWC",
            &facts
        ),
        "DispatchQoS.QoSClass.userInitiated"
    );
    // An application module keeps its type path without the module column.
    assert_eq!(
        rewrite_expression(
            "_s10FixtureApp0A3QoSV0C6SClassO13userInitiatedyA2EmFWC",
            &facts
        ),
        "FixtureQoS.QoSClass.userInitiated"
    );
    // The `_$s` spelling was reconstructed from the printed `_s` name.
    assert_eq!(
        rewrite_expression(
            "(v6.field_68)(v7, _s8Dispatch0A3QoSV0B6SClassO13userInitiatedyA2EmFWC, v5)",
            &facts
        ),
        "v6.field_68(v7, DispatchQoS.QoSClass.userInitiated, v5)"
    );
    // An application global slot (`..._Wz`) is the global's Swift path.
    assert_eq!(
        rewrite_expression("_s10FixtureApp13HotKeyManagerC6shared_Wz", &facts),
        "HotKeyManager.shared"
    );
    // A mangled name the tables cannot read stays as printed.
    assert_eq!(
        rewrite_expression("_s8Bogus_Q_ZZZQ", &facts),
        "_s8Bogus_Q_ZZZQ"
    );
    // Non-mangled identifiers are not touched.
    assert_eq!(rewrite_expression("someGlobal", &facts), "someGlobal");
    // A flattened printed enum case constructor identifier (the
    // `c_identifier` of `enum case for ...`): the name layer reads the
    // case path and the argument is spelled with it.
    let flat = "enum_case_for_FixtureApp_FixtureQoS_QoSClass_userInitiated_FixtureApp_FixtureQoS_QoSClass_Type_FixtureApp_FixtureQoS_QoSClass";
    assert_eq!(
        rewrite_expression(flat, &facts),
        "FixtureQoS.QoSClass.userInitiated"
    );
    assert_eq!(
        rewrite_expression(&format!("(v6.field_68)(v7, {flat}, v5)"), &facts),
        "v6.field_68(v7, FixtureQoS.QoSClass.userInitiated, v5)"
    );
    // A malformed flattened identifier stays as printed.
    assert_eq!(
        rewrite_expression("enum_case_for_NotACase", &facts),
        "enum_case_for_NotACase"
    );
}

#[test]
fn pure_expression_statements_and_self_assignments_are_dropped() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let o = |instruction: u32| instruction + 1;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        // A bare metatype reference: no effect.
        source_line(
            "    OS_dispatch_queue.self;",
            &[("OS_dispatch_queue", TokenKind::Type, o(1))],
        ),
        // A bare static member (enum case) reference: no effect.
        source_line(
            "    DispatchQoS.unspecified;",
            &[("DispatchQoS", TokenKind::Type, o(2))],
        ),
        // A self-assignment writes nothing.
        source_line(
            "    var_50.field_0 = var_50.field_0;",
            &[("var_50", TokenKind::Local, o(3))],
        ),
        // A call, a variable member reference and an assignment to a
        // different value are kept.
        source_line("    Self.refresh();", &[("Self", TokenKind::Type, o(4))]),
        source_line("    v1.description;", &[("v1", TokenKind::Local, o(5))]),
        source_line(
            "    var_50.field_0 = 0x10;",
            &[("field_0", TokenKind::Field, o(6))],
        ),
        source_line("}", &[]),
    ];
    let texts = rewrite_lines(lines, &facts, 7);
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("OS_dispatch_queue.self")),
        "{texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("DispatchQoS.unspecified")),
        "{texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text == "var_50.field_0 = var_50.field_0"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "Self.refresh()"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "v1.description"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "var_50.field_0 = 0x10"),
        "{texts:?}"
    );
    // The dropped lines' instructions stay cited by the kept lines.
    let mut origins = OriginTable::new();
    for instruction in 0..3 {
        origins.single(instruction);
    }
    let raw_lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            "    OS_dispatch_queue.self;",
            &[("OS_dispatch_queue", TokenKind::Type, o(1))],
        ),
        source_line("}", &[("}", TokenKind::Punct, o(2))]),
    ];
    let out = rewrite_all(&raw_lines, 0, &facts, &mut origins, 3).expect("rewritten");
    let mut cited = vec![false; 3];
    for token in out.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for (instruction, hit) in cited.iter().enumerate() {
        assert!(*hit, "instruction {instruction} uncited");
    }
}

#[test]
fn floating_point_lane_literals_become_double_literals() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // The emitter's lane label on a call argument (`/*xmm0*/ 0x...`) marks
    // the bits as a double: `swift_expr` prints the finite value and the
    // emitter label is dropped.
    assert_eq!(
        rewrite_expression(
            "Self.animateIconScale(/*xmm0*/ 0x3ff0000000000000, /*xmm1*/ 0x3fc1eb851eb851ec)",
            &facts
        ),
        "Self.animateIconScale(1.0, 0.14)"
    );
    // A ternary in a lane-marked argument wraps both branches.
    assert_eq!(
        rewrite_expression(
            "Self.animateIconScale(/*xmm0*/ v4 != 0 ? 0x3ff0000000000000 : 0x3fc1eb851eb851ec, /*xmm1*/ 0xbff0000000000000)",
            &facts
        ),
        "Self.animateIconScale(v4 != 0 ? 1.0 : 0.14, -1.0)"
    );
    // An AArch64 `v` register lane label is a double lane too.
    assert_eq!(
        rewrite_expression("Self.fade(/*v0*/ 0x4000000000000000)", &facts),
        "Self.fade(2.0)"
    );
    // A C integer cast of a double bit pattern (or a ternary of them) keeps
    // the same 64 bits: `UInt64(cond ? 0x... : 0x...)` in a lane prints the
    // floating literal, and so does `(uint64_t)0x...`.
    assert_eq!(
        rewrite_expression(
            "Self.fade(/*double*/ UInt64(v3 != 0 ? 0x3ff11eb851eb851f : 0x3ff0000000000000))",
            &facts
        ),
        "Self.fade(v3 != 0 ? 1.07 : 1.0)"
    );
    assert_eq!(
        rewrite_expression("Self.fade(/*xmm0*/ UInt64(0x4000000000000000))", &facts),
        "Self.fade(2.0)"
    );
    assert_eq!(
        rewrite_expression("Self.fade(/*xmm0*/ (uint64_t)0x4000000000000000)", &facts),
        "Self.fade(2.0)"
    );
    // The emitter also prints a named member condition (`self.isHovered`)
    // and a trailing comma in the same lane argument list.
    assert_eq!(
        rewrite_expression(
            "Self.animateIconScale(v10, /*double*/ UInt64(self.isHovered != 0 ? 0x3ff11eb851eb851f : 0x3ff0000000000000), 0.14)",
            &facts
        ),
        "Self.animateIconScale(v10, self.isHovered != 0 ? 1.07 : 1.0, 0.14)"
    );
    // The emitted C form has the integer cast outside a parenthesised
    // ternary: `(uint64_t)(cond ? 0x... : 0x...)`.
    assert_eq!(
        rewrite_expression(
            "Self.animateIconScale(v10, /*double*/ (uint64_t)(self.isHovered != 0 ? 0x3ff11eb851eb851f : 0x3ff0000000000000), 0.14)",
            &facts
        ),
        "Self.animateIconScale(v10, self.isHovered != 0 ? 1.07 : 1.0, 0.14)"
    );
    // A cast of a non-constant integer stays as printed (not a double).
    assert_eq!(
        rewrite_expression("Self.fade(/*xmm0*/ UInt64(v3))", &facts),
        "Self.fade(/*xmm0*/ UInt64(v3))"
    );
    // Without a lane label the integer bits stay as printed: the value
    // is not claimed floating-point.
    assert_eq!(
        rewrite_expression("Self.address(0x3ff0000000000000)", &facts),
        "Self.address(0x3ff0000000000000)"
    );
    // A non-lane comment does not trigger wrapping.
    assert_eq!(
        rewrite_expression("Self.address(/* src */ 0x3ff0000000000000)", &facts),
        "Self.address(/* src */ 0x3ff0000000000000)"
    );
    // A 32-bit float lane (`/*float*/`) is not a double: the bits stay
    // with their emitter label.
    assert_eq!(
        rewrite_expression("Self.scale(/*float*/ 0x3f800000)", &facts),
        "Self.scale(/*float*/ 0x3f800000)"
    );
    // A lane-marked non-literal argument keeps its label and value; the
    // literal neighbour still converts.
    assert_eq!(
        rewrite_expression(
            "Self.animateIconScale(/*xmm0*/ v4, /*xmm1*/ 0x3fc1eb851eb851ec)",
            &facts
        ),
        "Self.animateIconScale(/*xmm0*/ v4, 0.14)"
    );
}

#[test]
fn hoisted_self_offset_store_is_inlined() {
    // x86-64 keeps a stored-property offset in a local
    // (`let v9 = self.didDrag`, rewritten from the offset symbol load) and
    // stores through `(self + v9).pointee`; the AArch64 slice prints
    // `self.didDrag = 0` directly. The hoisted offset folds back into the
    // field and the unused binding drops with its origins kept.
    let o = |instruction: u32| instruction + 1;
    let mut origins = OriginTable::new();
    for instruction in 0..6 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("func", TokenKind::Keyword, o(0))],
        ),
        source_line(
            "    let v9 = self.didDrag",
            &[("v9", TokenKind::Local, o(1))],
        ),
        source_line(
            "    (self + v9).pointee = 0",
            &[("v9", TokenKind::Local, o(2))],
        ),
        source_line(
            "    let v3 = self.lastScrollPageTime",
            &[("v3", TokenKind::Local, o(3))],
        ),
        source_line(
            "    let v4 = __float_bits(/*xmm0*/ v2, src=(self + v3).pointee)",
            &[("v3", TokenKind::Local, o(4))],
        ),
        source_line("}", &[("}", TokenKind::Punct, o(5))]),
    ];
    inline_self_offset_stores(&mut lines, &mut origins);
    let texts: Vec<String> = lines
        .iter()
        .map(|line| line.text.trim().to_owned())
        .collect();
    assert!(
        texts.iter().any(|text| text == "self.didDrag = 0"),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|text| text.contains("v9")), "{texts:?}");
    // The read through the same hoisted offset is the field too; the
    // binding drops once nothing names it.
    assert!(
        texts
            .iter()
            .any(|text| text == "let v4 = __float_bits(/*xmm0*/ v2, src=self.lastScrollPageTime)"),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|text| text.contains("v3")), "{texts:?}");
    // Every instruction of the dropped definitions stays cited.
    let mut cited = vec![false; 6];
    for token in lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for (instruction, hit) in cited.iter().enumerate() {
        assert!(*hit, "instruction {instruction} uncited: {texts:?}");
    }

    // A locally reassigned offset (`var v1 = self.totalPages` then
    // `v1 = ...`) is not a hoisted offset constant: its uses stay.
    let mut origins = OriginTable::new();
    for instruction in 0..3 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("func", TokenKind::Keyword, o(0))],
        ),
        source_line("    var v1 = self.totalPages", &[]),
        source_line("    if Int64((self + v1).pointee) < 2 { return }", &[]),
    ];
    inline_self_offset_stores(&mut lines, &mut origins);
    let texts: Vec<String> = lines
        .iter()
        .map(|line| line.text.trim().to_owned())
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text == "if Int64((self + v1).pointee) < 2 { return }"),
        "{texts:?}"
    );
    // A binding still named by another line after the fold is kept.
    let mut origins = OriginTable::new();
    for instruction in 0..4 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("func", TokenKind::Keyword, o(0))],
        ),
        source_line("    let v3 = self.lastScrollPageTime", &[]),
        source_line("    (self + v3).pointee = var_28", &[]),
        source_line("    let v4 = v3", &[]),
    ];
    inline_self_offset_stores(&mut lines, &mut origins);
    let texts: Vec<String> = lines
        .iter()
        .map(|line| line.text.trim().to_owned())
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text == "self.lastScrollPageTime = var_28"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "let v3 = self.lastScrollPageTime"),
        "{texts:?}"
    );
    assert!(texts.iter().any(|text| text == "let v4 = v3"), "{texts:?}");
}

#[test]
fn generic_metadata_cast_wrapper_collapses_in_rewritten_expressions() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // The cast wraps the type name only (`UInt64(Array)`), the generic
    // arguments follow: the whole metatype stays.
    assert_eq!(
        rewrite_expression("UInt64(Array)<Array<FixtureApp.Item>>.self", &facts),
        "Array<Array<FixtureApp.Item>>.self"
    );
    assert_eq!(
        rewrite_expression("v12 = UInt64(Array)<Array<FixtureApp.Item>>.self", &facts),
        "v12 = Array<Array<FixtureApp.Item>>.self"
    );
    assert_eq!(
        rewrite_expression("UInt64(Set)<String>.self", &facts),
        "Set<String>.self"
    );
    assert_eq!(
        rewrite_expression("UInt64(Dictionary)<String, Int>.self", &facts),
        "Dictionary<String, Int>.self"
    );
    // A cast that is not a metatype stays as printed.
    assert_eq!(
        rewrite_expression("UInt64(v1) + 1", &facts),
        "UInt64(v1) + 1"
    );
}

#[test]
fn parenthesized_simple_callees_drop_their_outer_parentheses() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // A field-offset callee printed in parentheses (`(v6.field_68)(...)`):
    // in Swift it is a plain member call.
    assert_eq!(
        rewrite_expression(
            "(v6.field_68)(v7, DispatchQoS.QoSClass.userInitiated, v5)",
            &facts
        ),
        "v6.field_68(v7, DispatchQoS.QoSClass.userInitiated, v5)"
    );
    assert_eq!(
        rewrite_expression("(v6.field_8)(v7, v5)", &facts),
        "v6.field_8(v7, v5)"
    );
    // A plain closure local: `(v6)(v8)` → `v6(v8)`.
    assert_eq!(rewrite_expression("(v6)(v8)", &facts), "v6(v8)");
    // Nested in another call's argument.
    assert_eq!(
        rewrite_expression("foo((v6.field_68)(v7, v5))", &facts),
        "foo(v6.field_68(v7, v5))"
    );
    // An arithmetic callee keeps its parentheses.
    assert_eq!(
        rewrite_expression("(((rsp - 0x80).pointee + 8).pointee)(v14, v15)", &facts),
        "(((rsp - 0x80).pointee + 8).pointee)(v14, v15)"
    );
    // A cast-like uppercase call keeps its parentheses.
    assert_eq!(rewrite_expression("(NSView)(v1)", &facts), "(NSView)(v1)");
}

#[test]
fn bare_stack_probe_statements_are_dropped_with_origins_kept() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let o = |instruction: u32| instruction + 1;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            "    __chkstk_darwin(v1);",
            &[("__chkstk_darwin", TokenKind::Function, o(1))],
        ),
        source_line(
            "    __chkstk_darwin(Swift.instantiateConcreteTypeFromMangledName(Optional<FixtureApp.AppItem>.self));",
            &[("__chkstk_darwin", TokenKind::Function, o(2))],
        ),
        source_line(
            "    uint64_t v2 = __chkstk_darwin();",
            &[("__chkstk_darwin", TokenKind::Function, o(3))],
        ),
        source_line(
            "    if (__chkstk_darwin()) {",
            &[("__chkstk_darwin", TokenKind::Function, o(4))],
        ),
        source_line("    }", &[]),
        source_line("    return;", &[("return", TokenKind::Keyword, o(5))]),
        source_line("}", &[]),
    ];
    let mut origins = OriginTable::new();
    for instruction in 0..6 {
        origins.single(instruction);
    }
    let out = rewrite_all(&lines, 0, &facts, &mut origins, 6).expect("rewritten");
    let texts: Vec<String> = out.iter().map(|line| line.text.trim().to_owned()).collect();
    assert!(
        !texts.iter().any(|text| text == "__chkstk_darwin(v1)"),
        "{texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.starts_with("__chkstk_darwin(Swift.")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "let v2 = __chkstk_darwin()"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "if __chkstk_darwin() {"),
        "{texts:?}"
    );
    let mut cited = vec![false; 6];
    for token in out.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for (instruction, hit) in cited.iter().enumerate() {
        assert!(*hit, "instruction {instruction} uncited: {texts:?}");
    }
}

#[test]
fn printed_witness_tables_decode_through_the_runtime_table() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // Truncated `c_identifier` cache variables: the type columns rebuild
    // the generic type; a truncated tail (`Swift_Dict`, `Swift_D`) or a
    // protocol column is not a type name.
    for (input, expected) in [
        (
            "lazy_protocol_witness_table_cache_variable_for_type_Swift_Dictionary_Swift_String_Swift_Int_and_conformance_where_A_Swift_Encodable_B_Swift_Encodable_Swift_Dict",
            "Dictionary<String, Int>.witnessTable",
        ),
        (
            "lazy_protocol_witness_table_cache_variable_for_type_Swift_Dictionary_Swift_String_Swift_String_and_conformance_where_A_Swift_Encodable_B_Swift_Encodable_Swift_D",
            "Dictionary<String, String>.witnessTable",
        ),
        (
            "lazy_protocol_witness_table_cache_variable_for_type_Swift_Set_Swift_String_and_conformance_where_A_Swift_Encodable_Swift_Set_A_Swift_Encodable_in_Swift",
            "Set<String>.witnessTable",
        ),
        (
            "merged_lazy_protocol_witness_table_accessor_for_type_Swift_Dictionary_Swift_String_Swift_Int_and_conformance_where_A_Swift_Encodable_B_Swift_Encodable_Swift_Dict",
            "Dictionary<String, Int>.witnessTable",
        ),
        (
            "&lazy_protocol_witness_table_cache_variable_for_type_Dispatch_DispatchWorkItemFlags_and_conformance_Dispatch_DispatchWorkItemFlags_Swift_SetAlgebra_in_Dispatch",
            "&DispatchWorkItemFlags.witnessTable",
        ),
    ] {
        assert_eq!(rewrite_expression(input, &facts), expected, "{input}");
    }
    // The value form `protocol_witness_table_for_<T>_<P>_in_<M>`: the
    // trailing protocol columns are not the type.
    assert_eq!(
        rewrite_expression(
            "&protocol_witness_table_for_Swift_String_Swift_Encodable_in_Swift",
            &facts
        ),
        "&String.witnessTable"
    );
    assert_eq!(
        rewrite_expression(
            "protocol_witness_table_for_Swift_Int_Swift_Encodable_in_Swift",
            &facts
        ),
        "Int.witnessTable"
    );
    assert_eq!(
        rewrite_expression(
            "protocol_witness_table_for_Swift_Array_Swift_String_Swift_Sequence_in_Swift",
            &facts
        ),
        "Array<String>.witnessTable"
    );
    assert_eq!(
        rewrite_expression(
            "protocol_witness_table_for_FixtureApp_Entry_in_FixtureApp",
            &facts
        ),
        "Entry.witnessTable"
    );
    // A FixtureApp lazy accessor: the module column is dropped in the
    // function's own Swift source, and the called form keeps its `()`.
    assert_eq!(
        rewrite_expression(
            "lazy_protocol_witness_table_accessor_for_type_FixtureApp_Panel_and_conformance_FixtureApp_Panel_Swift_Encodable_in_FixtureApp",
            &facts
        ),
        "Panel.witnessTable"
    );
    assert_eq!(
        rewrite_expression(
            "lazy_protocol_witness_table_accessor_for_type_FixtureApp_Panel_and_conformance_FixtureApp_Panel_Swift_Encodable_in_FixtureApp()",
            &facts
        ),
        "Panel.witnessTable()"
    );
}

#[test]
fn floating_point_lane_local_ternary_is_wrapped() {
    // The lane label is on the use (`/*xmm0*/ v4`), while the ternary
    // value is assigned on a line of its own: the definition's branches
    // become Swift floating literals, the `UInt128` declaration becomes
    // `Double`, and the lane label on the use drops.
    let entry = fixture_entry();
    let facts = facts(&entry);
    let o = |instruction: u32| instruction + 1;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint128_t v4;", &[("uint128_t", TokenKind::Type, o(1))]),
        source_line(
            "    v4 = (v1 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000;",
            &[("v4", TokenKind::Local, o(2))],
        ),
        source_line(
            "    Self.animateIconScale(/*xmm0*/ v4, /*xmm1*/ 0x3fc1eb851eb851ec);",
            &[("animateIconScale", TokenKind::Function, o(3))],
        ),
        source_line("    return;", &[("return", TokenKind::Keyword, o(4))]),
        source_line("}", &[]),
    ];
    let mut origins = OriginTable::new();
    for instruction in 0..5 {
        origins.single(instruction);
    }
    let out = rewrite_all(&lines, 0, &facts, &mut origins, 5).expect("rewritten");
    let texts: Vec<String> = out.iter().map(|line| line.text.trim().to_owned()).collect();
    assert!(
        texts.iter().any(|text| text == "var v4: Double"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "v4 = (v1 != 0) ? 1.07 : 1.0"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "Self.animateIconScale(v4, 0.14)"),
        "{texts:?}"
    );
    let mut cited = vec![false; 5];
    for token in out.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for (instruction, hit) in cited.iter().enumerate() {
        assert!(*hit, "instruction {instruction} uncited: {texts:?}");
    }

    // A local read only without a lane label stays as printed: no
    // floating-point evidence on its own.
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint128_t v4;", &[]),
        source_line(
            "    v4 = (v1 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000;",
            &[],
        ),
        source_line("    foo(v4);", &[]),
    ];
    let texts = rewrite_lines(lines, &facts, 5);
    assert!(
        texts
            .iter()
            .any(|text| text == "v4 = (v1 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "var v4: UInt128"),
        "{texts:?}"
    );

    // A lane-marked local whose definition is not a bit pattern keeps its
    // label and definition.
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint64_t v93 = NSFontWeightRegular;", &[]),
        source_line("    Self.weight(/*double*/ v93);", &[]),
    ];
    let texts = rewrite_lines(lines, &facts, 5);
    assert!(
        texts
            .iter()
            .any(|text| text == "let v93 = NSFontWeightRegular"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "Self.weight(/*double*/ v93)"),
        "{texts:?}"
    );

    // A local assigned twice is not a single definition: no wrapping.
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint128_t v4;", &[]),
        source_line(
            "    v4 = (v1 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000;",
            &[],
        ),
        source_line(
            "    v4 = (v2 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000;",
            &[],
        ),
        source_line("    Self.animateIconScale(/*xmm0*/ v4);", &[]),
    ];
    let texts = rewrite_lines(lines, &facts, 6);
    assert!(
        texts
            .iter()
            .any(|text| text == "Self.animateIconScale(/*xmm0*/ v4)"),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "var v4: UInt128"),
        "{texts:?}"
    );

    // A local with a non-lane use is not claimed floating-point.
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint128_t v4;", &[]),
        source_line(
            "    v4 = (v1 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000;",
            &[],
        ),
        source_line("    Self.animateIconScale(/*xmm0*/ v4);", &[]),
        source_line("    foo(v4);", &[]),
    ];
    let texts = rewrite_lines(lines, &facts, 5);
    assert!(
        texts.iter().any(|text| text == "var v4: UInt128"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "v4 = (v1 != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text == "Self.animateIconScale(/*xmm0*/ v4)"),
        "{texts:?}"
    );
}

#[test]
fn self_copy_aliases_spell_self_and_drop_dead_bindings() {
    // A local assigned from the self register (`v13 = r13`, after the spill
    // pass resolved a dropped prologue self save to `r13`) is an alias of
    // `self`: its field base and pointer uses spell `self`, and the
    // binding drops once nothing names it.
    let o = |instruction: u32| instruction + 1;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            "    uint64_t v13 = r13;",
            &[("r13", TokenKind::Param, o(1))],
        ),
        source_line(
            &format!(
                "    uint64_t v14 = *(uint64_t*)(v13 + *(uint64_t*)&{LAYOUT_OFFSET} /* 0x8010 */);"
            ),
            &[("direct_field_offset_for_", TokenKind::Global, o(2))],
        ),
        source_line(
            "    v14.target = v13;",
            &[("target", TokenKind::Field, o(3))],
        ),
        source_line("    return 0;", &[("return", TokenKind::Keyword, o(4))]),
        source_line("}", &[("}", TokenKind::Punct, o(5))]),
    ];
    let mut function = hir(ENTRY, 6);
    let calls = CallTable::default();
    let names = Names {
        entry: ENTRY,
        name: "AppDelegate_demoMethod",
    };
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    let rendered = out.text();
    assert!(rendered.contains("let v14 = self.layout"), "{rendered}");
    assert!(rendered.contains("v14.target = self"), "{rendered}");
    assert!(!rendered.contains("v13"), "{rendered}");
    let mut cited = vec![false; 6];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for (instruction, hit) in cited.iter().enumerate() {
        assert!(*hit, "instruction {instruction} uncited:\n{rendered}");
    }

    // A self-copy binding no surviving line names drops with its origins
    // kept.
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint64_t v2 = r13;", &[("r13", TokenKind::Param, o(1))]),
        source_line("    Self.mouseExited();", &[]),
        source_line("    return;", &[]),
        source_line("}", &[]),
    ];
    let mut function = hir(ENTRY, 2);
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    let rendered = out.text();
    assert!(!rendered.contains("v2"), "{rendered}");
    let mut cited = vec![false; 2];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for (instruction, hit) in cited.iter().enumerate() {
        assert!(*hit, "instruction {instruction} uncited:\n{rendered}");
    }

    // A reassigned self copy is not an immutable alias: its binding and
    // uses stay.
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod() {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line("    uint64_t v13 = r13;", &[]),
        source_line("    v13 = v14;", &[]),
        source_line("    v13.target = 0;", &[]),
        source_line("    return;", &[]),
        source_line("}", &[]),
    ];
    let mut function = hir(ENTRY, 1);
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    let rendered = out.text();
    assert!(rendered.contains("var v13 = self"), "{rendered}");
    assert!(rendered.contains("v13 = v14"), "{rendered}");
    assert!(rendered.contains("v13.target = 0"), "{rendered}");
}

#[test]
fn witness_table_call_drops_its_self_donor_argument() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let accessor = "protocol_witness_table_accessor_for_type_Swift_Set_Swift_String_and_conformance_Swift_Set_Swift_String_Swift_Hashable_in_Swift";
    let donor = "lazy_protocol_witness_table_cache_variable_for_type_Swift_Set_Swift_String_and_conformance_where_A_Swift_Encodable_Swift_Set_A_Swift_Encodable_in_Swift";
    // The donor argument names the table the call itself names: it is
    // dropped, the other arguments stay.
    assert_eq!(
        rewrite_expression(
            &format!(
                "{accessor}(&{donor}, &protocol_witness_table_for_Swift_String_Swift_Encodable_in_Swift)"
            ),
            &facts
        ),
        "Set<String>.witnessTable(&String.witnessTable)"
    );
    // A donor-only call is the table value itself, not a call.
    assert_eq!(
        rewrite_expression(&format!("{accessor}(&{donor})"), &facts),
        "Set<String>.witnessTable"
    );
    // A printed accessor call with no arguments keeps its parentheses.
    assert_eq!(
        rewrite_expression(&format!("{accessor}()"), &facts),
        "Set<String>.witnessTable()"
    );
    // A first argument that is a different table is kept.
    assert_eq!(
        rewrite_expression(
            &format!("{accessor}(&protocol_witness_table_for_Swift_Int_Swift_Encodable_in_Swift)"),
            &facts
        ),
        "Set<String>.witnessTable(&Int.witnessTable)"
    );
}

#[test]
fn merged_protocol_witness_thunk_spells_its_witness_path() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    assert_eq!(
        rewrite_expression(
            "merged_protocol_witness_for_FixtureApp_FixtureProto_run_value_Swift_Int_in_conformance_FixtureApp_Entry_FixtureApp_FixtureProto_in_FixtureApp",
            &facts
        ),
        "Entry.run"
    );
    assert_eq!(
        rewrite_expression(
            "protocol_witness_for_FixtureApp_FixtureProto_run_in_conformance_FixtureApp_Entry_FixtureApp_FixtureProto_in_FixtureApp",
            &facts
        ),
        "Entry.run"
    );
    assert_eq!(
        rewrite_expression("merged_protocol_witness_for_NotACase", &facts),
        "merged_protocol_witness_for_NotACase"
    );
}

#[test]
fn word_site_counting_skips_literals_and_comments() {
    assert_eq!(count_word_sites("f(\"v1\", v1) /* v1 */", "v1"), 1);
    assert_eq!(
        replace_word_sites("f(\"v1\", v1)", "v1", "v2").as_deref(),
        Some("f(\"v1\", v2)")
    );
    assert_eq!(count_word_sites("v10 = v1", "v1"), 1);
    assert_eq!(
        replace_word_sites("v10 = v1", "v1", "v2").as_deref(),
        Some("v10 = v2")
    );
}

#[test]
fn alias_bindings_fold_adjacent_and_dead_ones_with_origins_kept() {
    let mut function = hir(ENTRY, 12);
    let calls = CallTable::default();
    let names = Names {
        entry: ENTRY,
        name: "AppDelegate_demoMethod",
    };
    let o = |instruction: u32| instruction + 1;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            "    uint64_t v1 = buildThing(v0);",
            &[("buildThing", TokenKind::Function, o(1))],
        ),
        // Two-step alias chain; v3 has several later uses so it stays.
        source_line("    uint64_t v2 = v1;", &[("v2", TokenKind::Local, o(2))]),
        source_line("    uint64_t v3 = v2;", &[("v3", TokenKind::Local, o(3))]),
        // Dead alias: dropped.
        source_line("    uint64_t v4 = v1;", &[("v4", TokenKind::Local, o(4))]),
        // Single-use alias whose use is on the immediately next line:
        // substituted into the call.
        source_line("    uint64_t v5 = v3;", &[("v5", TokenKind::Local, o(5))]),
        source_line(
            "    uint64_t v6 = consume(v5, v3);",
            &[("consume", TokenKind::Function, o(6))],
        ),
        // The alias is the next line's assignment target: not substituted.
        source_line("    uint64_t v9 = v1;", &[("v9", TokenKind::Local, o(7))]),
        source_line(
            "    v9 = consume2(v1);",
            &[("consume2", TokenKind::Function, o(8))],
        ),
        // Non-adjacent single use: the alias stays.
        source_line("    uint64_t v7 = v3;", &[("v7", TokenKind::Local, o(9))]),
        source_line(
            "    sideEffect();",
            &[("sideEffect", TokenKind::Function, o(10))],
        ),
        source_line(
            "    uint64_t v8 = take(v7);",
            &[("take", TokenKind::Function, o(11))],
        ),
        source_line("}", &[]),
    ];
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    let texts: Vec<&str> = out.lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod(_ arg0: /* unknown */) {",
            "let v1 = buildThing(v0)",
            "let v3 = v1",
            "let v6 = consume(v3, v3)",
            "var v9 = v1",
            "v9 = consume2(v1)",
            "let v7 = v3",
            "sideEffect()",
            "let v8 = take(v7)",
            "}",
        ],
        "{}",
        out.text()
    );
    // Every instruction the C text cited stays cited through the folds.
    let mut cited = vec![false; 12];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for instruction in 0..12 {
        assert!(
            cited[instruction],
            "instruction {instruction} uncited:\n{}",
            out.text()
        );
    }
}

#[test]
fn float_lane_named_argument_label_keeps_tight_spacing() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    // A named lane argument (`xmm1=/*double*/ 0x...`) drops the lane
    // comment without leaving a space between the label's `=` and the
    // literal; the sibling `src=` lane stays tight too.
    assert_eq!(
        rewrite_expression(
            "__x86_float_bits64_compare_unordered__flags(xmm1=/*double*/ 0x3fd1eb851eb851ec, src=UInt64(v4))",
            &facts
        ),
        "floatCompareUnorderedFlags(0.28, UInt64(v4))"
    );
    assert_eq!(
        wrap_float_lane_literals(
            "call(xmm1=/*double*/ 0x4000000000000000, src=/*double*/ 0x3ff0000000000000)"
        ),
        "call(xmm1=Double(bitPattern: 0x4000000000000000), src=Double(bitPattern: 0x3ff0000000000000))"
    );
}

#[test]
fn slot_metatype_store_folds_into_a_later_receiver_call() {
    let mut function = hir(ENTRY, 5);
    let calls = CallTable::default();
    let names = Names {
        entry: ENTRY,
        name: "AppDelegate_demoMethod",
    };
    let o = |instruction: u32| instruction + 1;
    let lines = vec![
        source_line(
            "uint64_t AppDelegate_demoMethod(struct s_1000_2 *rdi) {",
            &[("AppDelegate_demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            "    (rsp - 0x68).pointee = NSLayoutConstraint.self;",
            &[("NSLayoutConstraint", TokenKind::Type, o(1))],
        ),
        source_line(
            "    uint64_t v261 = buildConstraints(v204);",
            &[("buildConstraints", TokenKind::Function, o(2))],
        ),
        source_line(
            "    (rsp - 0x68).pointee.activate(constraints: v261);",
            &[("activate", TokenKind::Function, o(3))],
        ),
        source_line("    return;", &[("return", TokenKind::Keyword, o(4))]),
        source_line("}", &[]),
    ];
    let mut out = decompilation(lines);
    assert!(render(&mut function, &calls, &names, &mut out));
    let texts: Vec<&str> = out.lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod(_ arg0: /* unknown */) {",
            "let v261 = buildConstraints(v204)",
            "NSLayoutConstraint.activate(constraints: v261)",
            "return",
            "}",
        ],
        "{}",
        out.text()
    );
    // The dropped store's instruction stays cited through the fold.
    let mut cited = vec![false; 5];
    for token in out.lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in function.origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    for instruction in 0..5 {
        assert!(
            cited[instruction],
            "instruction {instruction} uncited:\n{}",
            out.text()
        );
    }
    // The fold is refused when the slot is read inside a branch, holds a
    // non-metatype value, or has a second read.
    let mut nested = vec![
        source_line("func AppDelegate.demoMethod() {", &[]),
        source_line("    (rsp - 0x68).pointee = NSLayoutConstraint.self", &[]),
        source_line("    if v1 == 0 {", &[]),
        source_line(
            "        (rsp - 0x68).pointee.activate(constraints: v261)",
            &[],
        ),
        source_line("    }", &[]),
        source_line("}", &[]),
    ];
    let mut origins = OriginTable::new();
    for i in 0..4u32 {
        origins.single(i);
    }
    fold_slot_metatype_receivers(&mut nested, &mut origins);
    assert!(
        nested
            .iter()
            .any(|line| line.text.trim() == "(rsp - 0x68).pointee = NSLayoutConstraint.self"),
        "{:?}",
        nested
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
    );
    let mut non_metatype = vec![
        source_line("func AppDelegate.demoMethod() {", &[]),
        source_line("    (rsp - 0x68).pointee = self.settings", &[]),
        source_line("    (rsp - 0x68).pointee.activate(constraints: v261)", &[]),
        source_line("}", &[]),
    ];
    fold_slot_metatype_receivers(&mut non_metatype, &mut origins);
    assert!(
        non_metatype
            .iter()
            .any(|line| line.text.trim() == "(rsp - 0x68).pointee = self.settings")
    );
    let mut twice_read = vec![
        source_line("func AppDelegate.demoMethod() {", &[]),
        source_line("    (rsp - 0x68).pointee = NSLayoutConstraint.self", &[]),
        source_line("    let a = (rsp - 0x68).pointee.foo()", &[]),
        source_line("    let b = (rsp - 0x68).pointee.bar()", &[]),
        source_line("}", &[]),
    ];
    fold_slot_metatype_receivers(&mut twice_read, &mut origins);
    assert!(
        twice_read
            .iter()
            .any(|line| line.text.trim() == "(rsp - 0x68).pointee = NSLayoutConstraint.self")
    );
}

#[test]
fn header_unknown_parameters_and_sdk_type_names() {
    // A readable Swift entry with no declared parameter list: the ABI
    // argument slots become labelled-unknown placeholders, never register
    // names.
    let readable = readable_entry("FixturePanel_open").expect("readable entry");
    assert_eq!(
        swift_parameters(&readable.symbol, &["rdi".to_owned(), "rsi".to_owned()]),
        vec![
            "_ arg0: /* unknown */".to_owned(),
            "_ arg1: /* unknown */".to_owned()
        ]
    );
    // Module-qualified SDK types are spelled unqualified in the header
    // (`CoreGraphics.CGFloat` → `CGFloat`, `Foundation.URL` → `URL`,
    // `Swift.Int` → `Int`); the application's own module stays qualified.
    let symbol = SwiftSymbol {
        kind: SwiftNameKind::Function,
        module: "FixtureApp".to_owned(),
        context: vec!["FixtureImageView".to_owned()],
        name: "applyImage".to_owned(),
        path: "FixtureImageView.applyImage".to_owned(),
        display: "FixtureImageView.applyImage(_:scale:)".to_owned(),
        c_name: "FixtureImageView_applyImage".to_owned(),
        parameters: vec![
            swift_names::SwiftParameter {
                label: None,
                ty: "Swift.Optional<__C.CGImageRef>".to_owned(),
            },
            swift_names::SwiftParameter {
                label: Some("scale".to_owned()),
                ty: "CoreGraphics.CGFloat".to_owned(),
            },
        ],
        result: Some("Foundation.URL".to_owned()),
        is_static: false,
        signature: String::new(),
    };
    assert_eq!(
        swift_parameters(&symbol, &[]),
        vec![
            "_ arg0: CGImageRef?".to_owned(),
            "scale: CGFloat".to_owned()
        ]
    );
    assert_eq!(swift_result(&symbol).as_deref(), Some("URL"));
    let entry = Entry {
        symbol,
        raw: String::new(),
        objc_thunk: false,
        params_known: true,
    };
    let facts = facts(&entry);
    let mut origins = OriginTable::new();
    origins.single(0);
    let line = source_line(
        "uint64_t FixtureImageView_applyImage(uint64_t rdi, uint64_t rsi) {",
        &[("FixtureImageView_applyImage", TokenKind::Function, 1)],
    );
    let header = swift_header(&line, &facts, &mut origins, 1);
    assert_eq!(
        header.text,
        "func FixtureImageView.applyImage(_ arg0: CGImageRef?, scale: CGFloat) -> URL {"
    );
    // Module-qualified SDK types shorten inside collection/generic
    // spellings too; an application type keeps its module.
    assert_eq!(
        swift_parameters(
            &SwiftSymbol {
                parameters: vec![
                    swift_names::SwiftParameter {
                        label: None,
                        ty: "Swift.Array<CoreGraphics.CGFloat>".to_owned(),
                    },
                    swift_names::SwiftParameter {
                        label: Some("item".to_owned()),
                        ty: "FixtureApp.Item".to_owned(),
                    },
                    swift_names::SwiftParameter {
                        label: Some("count".to_owned()),
                        ty: "Swift.Int".to_owned(),
                    },
                ],
                ..entry.symbol.clone()
            },
            &[]
        ),
        vec![
            "_ arg0: [CGFloat]".to_owned(),
            "item: FixtureApp.Item".to_owned(),
            "count: Int".to_owned()
        ]
    );
}

#[test]
fn swift_protocol_names_keep_their_module_in_headers() {
    // Standard library value and collection types lose `Swift.`; protocol
    // and other Swift-module names keep it (`Swift.Encoder`), because their
    // short name is not unambiguous.
    let symbol = SwiftSymbol {
        kind: SwiftNameKind::Function,
        module: "FixtureApp".to_owned(),
        context: vec!["FixtureCodec".to_owned()],
        name: "encode".to_owned(),
        path: "FixtureCodec.encode".to_owned(),
        display: "FixtureCodec.encode(_:to:)".to_owned(),
        c_name: "FixtureCodec_encode".to_owned(),
        parameters: vec![
            swift_names::SwiftParameter {
                label: None,
                ty: "Swift.Encoder".to_owned(),
            },
            swift_names::SwiftParameter {
                label: Some("error".to_owned()),
                ty: "Swift.Optional<Swift.Error>".to_owned(),
            },
            swift_names::SwiftParameter {
                label: Some("value".to_owned()),
                ty: "Swift.Int".to_owned(),
            },
        ],
        result: Some("Swift.Result<Swift.String, Swift.Error>".to_owned()),
        is_static: false,
        signature: String::new(),
    };
    assert_eq!(
        swift_parameters(&symbol, &[]),
        vec![
            "_ arg0: Swift.Encoder".to_owned(),
            "error: Error?".to_owned(),
            "value: Int".to_owned()
        ]
    );
    assert_eq!(
        swift_result(&symbol).as_deref(),
        Some("Result<String, Error>")
    );
}

#[test]
fn shorten_sdk_type_names_keeps_swift_on_non_value_types() {
    // Foundation and framework modules still drop their qualification.
    assert_eq!(shorten_sdk_type_names("Foundation.URL"), "URL");
    assert_eq!(shorten_sdk_type_names("CoreGraphics.CGFloat"), "CGFloat");
    assert_eq!(
        shorten_sdk_type_names("Swift.Array<Foundation.URL>"),
        "Array<URL>"
    );
    // Standard library value and collection types drop `Swift.`.
    for (qualified, short) in [
        ("Swift.Int", "Int"),
        ("Swift.UInt64", "UInt64"),
        ("Swift.Double", "Double"),
        ("Swift.Float", "Float"),
        ("Swift.Bool", "Bool"),
        ("Swift.String", "String"),
        ("Swift.Character", "Character"),
        ("Swift.Substring", "Substring"),
        ("Swift.Array<Swift.Int>", "Array<Int>"),
        (
            "Swift.Dictionary<Swift.String, Swift.Int>",
            "Dictionary<String, Int>",
        ),
        ("Swift.Set<Swift.String>", "Set<String>"),
        ("Swift.Optional<Swift.Int>", "Optional<Int>"),
        (
            "Swift.Result<Swift.String, Swift.Error>",
            "Result<String, Error>",
        ),
        ("Swift.Void", "Void"),
        ("Swift.AnyObject", "AnyObject"),
        ("Swift.AnyHashable", "AnyHashable"),
        ("Swift.Never", "Never"),
        ("Swift.Range<Swift.Int>", "Range<Int>"),
        ("Swift.ClosedRange<Swift.Int>", "ClosedRange<Int>"),
        ("Swift.Error", "Error"),
    ] {
        assert_eq!(shorten_sdk_type_names(qualified), short, "{qualified}");
    }
    // Other Swift-module names keep `Swift.`: their short name is not one
    // of the standard value/collection spellings.
    for kept in [
        "Swift.Encoder",
        "Swift.Decoder",
        "Swift.Hashable",
        "Swift.Encodable",
        "Swift.Decodable",
        "Swift.Equatable",
    ] {
        assert_eq!(shorten_sdk_type_names(kept), kept, "{kept}");
    }
    // An application-module qualification is never stripped.
    assert_eq!(
        shorten_sdk_type_names("FixtureApp.AppItem"),
        "FixtureApp.AppItem"
    );
    // The header of a throwing `encode(to:)` keeps `Swift.Encoder`.
    let symbol = SwiftSymbol {
        kind: SwiftNameKind::Function,
        module: "FixtureApp".to_owned(),
        context: vec!["FixtureLayout".to_owned()],
        name: "encode".to_owned(),
        path: "FixtureLayout.encode".to_owned(),
        display: "FixtureLayout.encode(to:)".to_owned(),
        c_name: "FixtureLayout_encode".to_owned(),
        parameters: vec![swift_names::SwiftParameter {
            label: Some("to".to_owned()),
            ty: "Swift.Encoder".to_owned(),
        }],
        result: None,
        is_static: false,
        signature: String::new(),
    };
    assert_eq!(
        swift_parameters(&symbol, &[]),
        vec!["to: Swift.Encoder".to_owned()]
    );
}

#[test]
fn struct_typed_sends_reorder_float_arguments_and_group_the_pair() {
    // `-[NSView convertPoint:fromView:]` declares `(NSPoint point, NSView *view)`:
    // the point fills two XMM registers and the view one integer register.
    // The printed call lists the register banks (integer `0` first, then the
    // float bank); the declared parameter order puts the point first, as a
    // `CGPoint(x:y:)` initializer, and the view second.
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts.send_facts = vec![send_fact("convertPoint:fromView:", Some("NSView"), false)];
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", 0, /*xmm0*/ v1, /*xmm1*/ v2",
            &facts
        )
        .as_deref(),
        Some("self.convert(point: CGPoint(x: /*xmm0*/ v1, y: /*xmm1*/ v2), fromView: 0)")
    );
    // A missing high half is never invented: the recovered value fills
    // `x:` and the other keeps the marker; the integer slot stays `view`.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", 0, /*xmm0*/ v1",
            &facts
        )
        .as_deref(),
        Some(
            "self.convert(point: CGPoint(x: /*xmm0*/ v1, y: /* arguments not recovered */), fromView: 0)"
        )
    );
    // No recovered float: neither the integer view is taken for the point
    // nor the point dropped.
    assert_eq!(
        render_send("objc_msgSend", "r13, \"convertPoint:fromView:\", 0", &facts).as_deref(),
        Some("self.convert(point: /* arguments not recovered */, fromView: 0)")
    );
    // No arguments recovered at all keeps both labels marked.
    assert_eq!(
        render_send("objc_msgSend", "r13, \"convertPoint:fromView:\"", &facts).as_deref(),
        Some(
            "self.convert(point: /* arguments not recovered */, fromView: /* arguments not recovered */)"
        )
    );
    // An already-simplified float value (`Double(bitPattern: ...)`) is
    // still a float-lane argument.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", v3, Double(bitPattern: 0x3ff0000000000000), 0.14",
            &facts
        )
        .as_deref(),
        Some(
            "self.convert(point: CGPoint(x: Double(bitPattern: 0x3ff0000000000000), y: 0.14), fromView: v3)"
        )
    );
    // `-[NSView convertSize:fromView:]` declares `(NSSize size, NSView *view)`:
    // the same pairing uses the size's field names.
    facts.send_facts = vec![send_fact("convertSize:fromView:", Some("NSView"), false)];
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertSize:fromView:\", v3, /*xmm0*/ v4, /*xmm1*/ v5",
            &facts
        )
        .as_deref(),
        Some("self.convert(size: CGSize(width: /*xmm0*/ v4, height: /*xmm1*/ v5), fromView: v3)")
    );
}

#[test]
fn scalar_float_parameters_follow_the_declared_order() {
    // `-[NSColor blendedColorWithFraction:ofColor:]` declares `(CGFloat, NSColor *)`:
    // the printed bank puts the object first and `xmm0` after it; the Swift
    // call puts the fraction first and the color second.
    let entry = fixture_entry();
    let mut entry_facts = facts(&entry);
    entry_facts.sends.insert(
        "blendedColorWithFraction:ofColor:".to_owned(),
        vec![Some("NSColor".to_owned())],
    );
    assert_eq!(
        render_send(
            "objc_msgSend",
            "v1, \"blendedColorWithFraction:ofColor:\", v2, /*xmm0*/ v3",
            &entry_facts
        )
        .as_deref(),
        Some("v1.blended(colorWithFraction: /*xmm0*/ v3, ofColor: v2)")
    );
    // Both parameters floating (`+[NSFont systemFontOfSize:weight:]`) keep
    // the float bank order and labels.
    let factory = Entry {
        symbol: SwiftSymbol {
            kind: SwiftNameKind::Function,
            module: "FixtureApp".to_owned(),
            context: Vec::new(),
            name: "defaultFont".to_owned(),
            path: "FixtureApp.defaultFont".to_owned(),
            display: String::new(),
            c_name: String::new(),
            parameters: Vec::new(),
            result: None,
            is_static: false,
            signature: String::new(),
        },
        raw: String::new(),
        objc_thunk: false,
        params_known: false,
    };
    let mut class_facts = facts(&factory);
    class_facts
        .class_vars
        .insert("v1".to_owned(), "NSFont".to_owned());
    class_facts.send_facts = vec![send_fact("systemFontOfSize:weight:", Some("NSFont"), true)];
    assert_eq!(
        render_send(
            "objc_msgSend",
            "v1, \"systemFontOfSize:weight:\", /*xmm0*/ v2, /*xmm1*/ v3",
            &class_facts
        )
        .as_deref(),
        Some("NSFont.system(fontOfSize: /*xmm0*/ v2, weight: /*xmm1*/ v3)")
    );
}

#[test]
fn struct_typed_property_setters_group_the_pair() {
    // `-[CALayer setAnchorPoint:]` is the `anchorPoint` property setter of
    // type `CGPoint`, passed in two XMM registers.
    let entry = fixture_entry();
    let mut facts = facts(&entry);
    facts
        .instance_vars
        .insert("v1".to_owned(), "CALayer".to_owned());
    facts.send_facts = vec![send_fact("setAnchorPoint:", Some("CALayer"), false)];
    assert_eq!(
        render_send(
            "objc_msgSend",
            "v1, \"setAnchorPoint:\", /*xmm0*/ v2, /*xmm1*/ v3",
            &facts
        )
        .as_deref(),
        Some("v1.anchorPoint = CGPoint(x: /*xmm0*/ v2, y: /*xmm1*/ v3)")
    );
    // One float half only: the other half keeps the marker.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "v1, \"setAnchorPoint:\", /*xmm0*/ v2",
            &facts
        )
        .as_deref(),
        Some("v1.anchorPoint = CGPoint(x: /*xmm0*/ v2, y: /* arguments not recovered */)")
    );
    // A pointer-typed struct slot (`-[NSView setFrameOrigin:]`, an `NSPoint`
    // non-property setter) with one integer argument stays the plain
    // assignment: not every integer argument is a struct half.
    facts.send_facts = vec![send_fact("setFrameOrigin:", Some("NSView"), false)];
    assert_eq!(
        render_send("objc_msgSend", "v1, \"setFrameOrigin:\", v9", &facts).as_deref(),
        Some("v1.setFrameOrigin(v9)")
    );
}

#[test]
fn unknown_selector_arguments_are_not_reordered() {
    // A selector the SDK table does not declare keeps the printed order
    // with the bridging labels: no reordering or grouping is invented.
    let entry = fixture_entry();
    let unknown = facts_unknown(&entry);
    assert_eq!(
        render_send(
            "objc_msgSend",
            "v1, \"frobnicate:fromView:\", 0, /*xmm0*/ v2",
            &unknown
        )
        .as_deref(),
        Some("v1.frobnicate(0, fromView: /*xmm0*/ v2)")
    );
    // A selector with integer parameters only keeps the printed order.
    let mut entry_facts = facts(&entry);
    entry_facts.sends.insert(
        "addRowWithViews:".to_owned(),
        vec![Some("NSGridView".to_owned())],
    );
    assert_eq!(
        render_send("objc_msgSend", "v1, \"addRowWithViews:\", v2", &entry_facts).as_deref(),
        Some("v1.add(rowWithViews: v2)")
    );
    // The System V source layer's selector-ordered list for a two-double
    // point parameter (`[receiver, selector, xmm0(low), rdx(view), xmm1(high)]`):
    // the low and high floats group into the point initializer beside the
    // view's integer argument.
    let mut point = facts(&entry);
    point.send_facts = vec![send_fact("convertPoint:fromView:", Some("NSView"), false)];
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", /*xmm0*/ v1, 0, /*xmm1*/ v2",
            &point
        )
        .as_deref(),
        Some("self.convert(point: CGPoint(x: /*xmm0*/ v1, y: /*xmm1*/ v2), fromView: 0)")
    );
}

#[test]
fn unresolved_class_send_uses_the_selector_table_declaration() {
    // A Swift `self` send whose class the Objective-C metadata does not
    // name (its runtime name is `_TtC...`): no send fact, no instance
    // variable. The selector's SDK rows still state one declared parameter
    // order, so the printed register-bank list groups and reorders the
    // same way the resolved-class path does.
    let entry = fixture_entry();
    let facts = facts_unknown(&entry);
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", /*xmm0*/ v1, 0, /*xmm1*/ v2",
            &facts
        )
        .as_deref(),
        Some("self.convert(point: CGPoint(x: /*xmm0*/ v1, y: /*xmm1*/ v2), fromView: 0)")
    );
    // The register-bank order (`0, /*xmm0*/, /*xmm1*/`) groups the same.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", 0, /*xmm0*/ v1, /*xmm1*/ v2",
            &facts
        )
        .as_deref(),
        Some("self.convert(point: CGPoint(x: /*xmm0*/ v1, y: /*xmm1*/ v2), fromView: 0)")
    );
    // The real half-recovered shape: one float and the integer view. The
    // missing high half keeps the marker, the view keeps its `0`.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "r13, \"convertPoint:fromView:\", /*xmm0*/ v1, 0",
            &facts
        )
        .as_deref(),
        Some(
            "self.convert(point: CGPoint(x: /*xmm0*/ v1, y: /* arguments not recovered */), fromView: 0)"
        )
    );
    // A selector the table declares with conflicting parameter types
    // (`setLength:` is NSUInteger on one class and CGFloat on another)
    // has no settled declaration: the printed order stands.
    assert_eq!(
        render_send("objc_msgSend", "v1, \"setLength:\", /*xmm0*/ v2", &facts).as_deref(),
        Some("v1.setLength(/*xmm0*/ v2)")
    );
    // A selector no SDK row declares keeps the printed order.
    assert_eq!(
        render_send(
            "objc_msgSend",
            "v1, \"frobnicate:fromView:\", 0, /*xmm0*/ v2",
            &facts
        )
        .as_deref(),
        Some("v1.frobnicate(0, fromView: /*xmm0*/ v2)")
    );
}

#[test]
fn declaration_types_classify_floating_and_struct_parameters() {
    assert_eq!(
        declared_parameter_kind("NSPoint"),
        DeclaredParameterKind::FloatPair
    );
    assert_eq!(
        declared_parameter_kind("CGSize"),
        DeclaredParameterKind::FloatPair
    );
    assert_eq!(
        declared_parameter_kind("CGFloat"),
        DeclaredParameterKind::Float
    );
    assert_eq!(
        declared_parameter_kind("NSTimeInterval"),
        DeclaredParameterKind::Float
    );
    assert_eq!(
        declared_parameter_kind("NSView *"),
        DeclaredParameterKind::Integer
    );
    assert_eq!(
        declared_parameter_kind("NSRect"),
        DeclaredParameterKind::Integer
    );
    assert_eq!(swift_struct_type("NSPoint"), Some("CGPoint"));
    assert_eq!(swift_struct_type("NSSize"), Some("CGSize"));
    assert_eq!(swift_struct_type("NSRange"), None);
}

#[test]
fn small_string_word_assignments_fold_into_the_bridge_call() {
    // Swift small-string immediates: synthetic fixture texts "Fixture"
    // (low text word + high flags word, 0xe0 | 7) and "Setup" (0xe0 | 5).
    const FIXTURE_LOW: &str = "0x0065727574786946";
    const FIXTURE_HIGH: &str = "0xe700000000000000";
    const SETUP_LOW: &str = "0x0000007075746553";
    const SETUP_HIGH: &str = "0xe500000000000000";
    assert_eq!(
        small_string_pair(0x0065_7275_7478_6946, 0xe700_0000_0000_0000).as_deref(),
        Some("Fixture")
    );
    assert_eq!(
        small_string_pair(0x0000_0070_7574_6553, 0xe500_0000_0000_0000).as_deref(),
        Some("Setup")
    );
    // Straight-line pair immediately before the bridge call: the text
    // word's argument position becomes the literal, the flags word keeps
    // its position, the bridge collapses to the literal alone, and both
    // assignment lines drop.
    let mut origins = OriginTable::new();
    for instruction in 0..4 {
        origins.single(instruction);
    }
    let o = |instruction: u32| instruction + 1;
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            &format!("    v111 = {FIXTURE_HIGH}"),
            &[("v111", TokenKind::Local, o(1))],
        ),
        source_line(
            &format!("    v112 = {FIXTURE_LOW}"),
            &[("v112", TokenKind::Local, o(2))],
        ),
        source_line(
            "    let v113 = String._bridgeToObjectiveC(v112, v111, self)",
            &[("bridgeToObjectiveC", TokenKind::Function, o(3))],
        ),
        source_line("}", &[]),
    ];
    fold_small_string_words(&mut lines, &mut origins);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod() {",
            "let v113 = \"Fixture\"",
            "}",
        ],
        "{texts:?}"
    );
    // Every instruction the dropped lines cited stays cited through the
    // fold.
    let mut cited = vec![false; 4];
    for token in lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    assert_eq!(cited, vec![true, true, true, true]);
    // Negative cases: a pair whose flags word is not a small-string tag
    // (`0x0000000000000000`: kind `0x00`, not text), a single word literal
    // next to a call that takes it with another argument, and a variable
    // used as `(vHigh, vLow)` in reverse order stay untouched.
    let unchanged = |high: &str, low: &str, call: &str| {
        let mut origins = OriginTable::new();
        for instruction in 0..4 {
            origins.single(instruction);
        }
        let mut lines = vec![
            source_line(
                "func AppDelegate.demoMethod() {",
                &[("demoMethod", TokenKind::Function, o(0))],
            ),
            source_line(
                &format!("    v111 = {high}"),
                &[("v111", TokenKind::Local, o(1))],
            ),
            source_line(
                &format!("    v112 = {low}"),
                &[("v112", TokenKind::Local, o(2))],
            ),
            source_line(call, &[("bridgeToObjectiveC", TokenKind::Function, o(3))]),
            source_line("}", &[]),
        ];
        let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        fold_small_string_words(&mut lines, &mut origins);
        let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        assert_eq!(after, before, "{high} {low} {call}");
    };
    // Not a small string (high byte 0x00: not graphic ASCII nor UTF-8).
    unchanged(
        "0x0000000000000000",
        FIXTURE_LOW,
        "    let v113 = String._bridgeToObjectiveC(v112, v111, self)",
    );
    // No trailing suffix either: still not a decodable pair.
    unchanged(
        "0x0000000000000000",
        "0x0000000000000000",
        "    let v113 = String._bridgeToObjectiveC(v112, v111)",
    );
    // A lone word assignment feeding a two-argument call is not a pair.
    let unchanged_single = |value: &str| {
        let mut origins = OriginTable::new();
        for instruction in 0..3 {
            origins.single(instruction);
        }
        let mut lines = vec![
            source_line(
                "func AppDelegate.demoMethod() {",
                &[("demoMethod", TokenKind::Function, o(0))],
            ),
            source_line(
                &format!("    v112 = {value}"),
                &[("v112", TokenKind::Local, o(1))],
            ),
            source_line(
                "    let v113 = String._bridgeToObjectiveC(v112, v111, self)",
                &[("bridgeToObjectiveC", TokenKind::Function, o(2))],
            ),
            source_line("}", &[]),
        ];
        let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        fold_small_string_words(&mut lines, &mut origins);
        let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        assert_eq!(after, before, "{value}");
    };
    unchanged_single(FIXTURE_LOW);
    // The pair passed in reverse order `(vHigh, vLow)` is not String's
    // two-word storage order.
    unchanged(
        FIXTURE_HIGH,
        FIXTURE_LOW,
        "    let v113 = String._bridgeToObjectiveC(v111, v112, self)",
    );
}

#[test]
fn small_string_word_pairs_in_branch_chains_fold_branch_by_branch() {
    const FIXTURE_LOW: &str = "0x0065727574786946";
    const FIXTURE_HIGH: &str = "0xe700000000000000";
    const SETUP_LOW: &str = "0x0000007075746553";
    const SETUP_HIGH: &str = "0xe500000000000000";
    let o = |instruction: u32| instruction + 1;
    let build = || {
        let mut origins = OriginTable::new();
        for instruction in 0..11 {
            origins.single(instruction);
        }
        let lines = vec![
            source_line(
                "func AppDelegate.demoMethod() {",
                &[("demoMethod", TokenKind::Function, o(0))],
            ),
            source_line(
                "    var v111, v112, v115: UInt64",
                &[("v111", TokenKind::Local, o(1))],
            ),
            source_line("    if v110 == 0 {", &[("v110", TokenKind::Local, o(2))]),
            source_line(
                &format!("        v111 = {FIXTURE_HIGH}"),
                &[("v111", TokenKind::Local, o(3))],
            ),
            source_line(
                &format!("        v112 = {FIXTURE_LOW}"),
                &[("v112", TokenKind::Local, o(4))],
            ),
            source_line("    } else {", &[]),
            source_line(
                &format!("        v111 = {SETUP_HIGH}"),
                &[("v111", TokenKind::Local, o(5))],
            ),
            source_line(
                &format!("        v112 = {SETUP_LOW}"),
                &[("v112", TokenKind::Local, o(6))],
            ),
            source_line("    }", &[]),
            source_line(
                "    let v113 = String._bridgeToObjectiveC(v112, v111, self)",
                &[("v113", TokenKind::Local, o(7))],
            ),
            source_line("    v115 = 0", &[("v115", TokenKind::Local, o(8))]),
            source_line("}", &[]),
        ];
        (origins, lines)
    };
    let (mut origins, mut lines) = build();
    fold_small_string_words(&mut lines, &mut origins);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod() {",
            "var v115: UInt64",
            "var v112: String",
            "if v110 == 0 {",
            "v112 = \"Fixture\"",
            "} else {",
            "v112 = \"Setup\"",
            "}",
            "let v113 = String._bridgeToObjectiveC(v112, self)",
            "v115 = 0",
            "}",
        ],
        "{texts:?}"
    );
    // The rewritten bridge no longer names the high word; every origin of
    // the dropped lines stays cited.
    let mut cited = vec![false; 9];
    for token in lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    assert_eq!(cited, vec![true; 9]);
    // A pair whose second branch does not decode is left untouched.
    let (mut origins, mut lines) = build();
    lines[6].text = "        v111 = 0x0000000000000000".to_owned();
    let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    fold_small_string_words(&mut lines, &mut origins);
    let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    assert_eq!(after, before);
    // A variable also read elsewhere is not folded.
    let (mut origins, mut lines) = build();
    lines.insert(
        10,
        source_line(
            "    let v114 = v112 + 1",
            &[("v112", TokenKind::Local, o(9))],
        ),
    );
    let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    fold_small_string_words(&mut lines, &mut origins);
    let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    assert_eq!(after, before);
    // An AArch64-ordered pair (flags word assigned first, text word
    // second) folds too.
    let mut origins = OriginTable::new();
    for instruction in 0..5 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            &format!("    v117 = {FIXTURE_HIGH}"),
            &[("v117", TokenKind::Local, o(1))],
        ),
        source_line(
            &format!("    v118 = {FIXTURE_LOW}"),
            &[("v118", TokenKind::Local, o(2))],
        ),
        source_line(
            "    let v119 = String._bridgeToObjectiveC(v118, v117)",
            &[("v119", TokenKind::Local, o(3))],
        ),
        source_line("}", &[]),
    ];
    fold_small_string_words(&mut lines, &mut origins);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod() {",
            "let v119 = \"Fixture\"",
            "}",
        ],
        "{texts:?}"
    );
}

#[test]
fn scalar_float_helpers_take_readable_spellings() {
    let entry = fixture_entry();
    let facts = facts(&entry);
    let rewrite = |text: &str| rewrite_expression(text, &facts);
    // x86 arithmetic: the instruction's operands, left then `src`.
    assert_eq!(
        rewrite("__x86_float_bits64_subtract__xmm2(xmm2=v2, src=self.lastScrollPageTime)"),
        "v2 - self.lastScrollPageTime"
    );
    assert_eq!(
        rewrite("__x86_float_bits64_add__xmm0(xmm0=result_xmm0, src=self.accumulatedDeltaX)"),
        "result_xmm0 + self.accumulatedDeltaX"
    );
    assert_eq!(
        rewrite("__x86_float_bits64_multiply__xmm1(xmm1=v28, src=UInt64(v29))"),
        "v28 * UInt64(v29)"
    );
    assert_eq!(
        rewrite("__x86_float_bits64_divide__xmm0(xmm0=v27, src=v29)"),
        "v27 / v29"
    );
    // A compound operand cannot stand unparenthesised: the call form
    // keeps both operands and the operation.
    assert_eq!(
        rewrite("__x86_float_bits64_add__xmm0(xmm0=v4, src=v5 == 0 ? 1.0 : 2.0)"),
        "floatAdd(v4, v5 == 0 ? 1.0 : 2.0)"
    );
    assert_eq!(
        rewrite("__x86_float_bits64_subtract__xmm0(xmm0=v4, src=UInt64(v5) + 1)"),
        "floatSubtract(v4, UInt64(v5) + 1)"
    );
    // x86 unordered/ordered comparisons keep both operand order and the
    // orderedness rule; the flag tuple is the value.
    assert_eq!(
        rewrite("__x86_float_bits64_compare_unordered__flags(xmm1=0.28, src=UInt64(v4))"),
        "floatCompareUnorderedFlags(0.28, UInt64(v4))"
    );
    assert_eq!(
        rewrite(
            "__x86_float_bits64_compare_unordered__flags(xmm2=g_10002000 ^ v13, src=UInt64(v14))"
        ),
        "floatCompareUnorderedFlags(g_10002000 ^ v13, UInt64(v14))"
    );
    assert_eq!(
        rewrite(
            "__x86_float_bits64_compare_ordered__flags(xmm0=result_xmm0, src=(rsp - 8 - 0x58).pointee)"
        ),
        "floatCompareOrderedFlags(result_xmm0, (rsp - 8 - 0x58).pointee)"
    );
    // x86 integer-to-float lane conversions name the conversion.
    assert_eq!(
        rewrite("__x86_float_bits64_integer_bits64_from_signed__xmm0(xmm0=0, src=self.rows)"),
        "doubleFromSignedInt64(self.rows)"
    );
    assert_eq!(
        rewrite(
            "__x86_float_bits64_integer_bits32_from_signed__xmm0(xmm0=result_xmm0, src=(rsp - 8 - 0x38).pointee)"
        ),
        "doubleFromSignedInt32((rsp - 8 - 0x38).pointee)"
    );
    // AArch64 arithmetic with its `src1`/`src2` order; a negative literal
    // second operand is parenthesised, never `-` `-`.
    assert_eq!(
        rewrite("__aarch64_float_bits64_subtract__v0(src1=v1, src2=v2.pointee)"),
        "v1 - v2.pointee"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_add__v0(src1=UInt128(UInt64(v9)), src2=-24.0)"),
        "UInt128(UInt64(v9)) + (-24.0)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_multiply__v14(src1=result_v0, src2=0.22)"),
        "result_v0 * 0.22"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_divide__v12(src1=v27, src2=v29)"),
        "v27 / v29"
    );
    // AArch64 min/max: the IEEE propagating form and the NaN-ignoring
    // `_number` form stay distinct.
    assert_eq!(
        rewrite("__aarch64_float_bits64_maximum__v0(src1=v25, src2=10.0)"),
        "floatMax(v25, 10.0)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_minimum__v1(src1=v25, src2=10.0)"),
        "floatMin(v25, 10.0)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_maximum_number__v0(src1=v25, src2=10.0)"),
        "floatMaxNumber(v25, 10.0)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_minimum_number__v1(src1=v25, src2=10.0)"),
        "floatMinNumber(v25, 10.0)"
    );
    // AArch64 unary abs/negate.
    assert_eq!(
        rewrite("__aarch64_float_bits64_abs__v0(v0=result_v0)"),
        "abs(result_v0)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_abs__v9(v0=result_v0, v9=UInt128(UInt64(v9)))"),
        "abs(result_v0)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_negate__v2(v0=v15, v2=v13)"),
        "-v15"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_negate__v2(v0=v15 != 0, v2=v13)"),
        "floatNegate(v15 != 0)"
    );
    // AArch64 integer-to-float conversions.
    assert_eq!(
        rewrite(
            "__aarch64_float_fixed_bits64_from_i64_frac0_fpcr__v0(fpcr=fpcr, v0=v51, x9=v33 - v43 * v42)"
        ),
        "doubleFromSignedInt64(v33 - v43 * v42)"
    );
    assert_eq!(
        rewrite(
            "__aarch64_float_fixed_bits64_from_u64_frac0_fpcr__v0(fpcr=fpcr, v0=result_v0, x25=(Int64(v5) < 0x400 ? v5 : 0x400))"
        ),
        "doubleFromUnsignedInt64((Int64(v5) < 0x400 ? v5 : 0x400))"
    );
    // `__float_` predicates keep the predicate and its operand order.
    assert_eq!(
        rewrite("__float_uge(UInt64(v3), 0.28)"),
        "floatCompareUge(UInt64(v3), 0.28)"
    );
    assert_eq!(
        rewrite("__float_olt(UInt64(UInt128(UInt64(v12))), UInt64(v40))"),
        "floatCompareOlt(UInt64(UInt128(UInt64(v12))), UInt64(v40))"
    );
    // A non-identity control word, a missing operand, an unknown helper
    // and the older register-set order stay as printed.
    // An explicit control word keeps the call: the rounding state is
    // part of the comparison, never dropped.
    assert_eq!(
        rewrite("__float_uge(UInt64(v3), 0.28, fpcr)"),
        "__float_uge(UInt64(v3), 0.28, fpcr)"
    );
    assert_eq!(
        rewrite("__float_uge(UInt64(v3), 0.28, arm_fpscr)"),
        "__float_uge(UInt64(v3), 0.28, arm_fpscr)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_add__v0(src1=v1, src2=v2, fpcr=other)"),
        "__aarch64_float_bits64_add__v0(src1=v1, src2=v2, fpcr=other)"
    );
    assert_eq!(
        rewrite("__aarch64_float_bits64_add__v0(src1=v1)"),
        "__aarch64_float_bits64_add__v0(src1=v1)"
    );
    assert_eq!(
        rewrite("__x86_float_bits64_unknown__xmm0(xmm0=v1, src=v2)"),
        "__x86_float_bits64_unknown__xmm0(xmm0=v1, src=v2)"
    );
    assert_eq!(
        rewrite("__float_uge(fpcr, v0, v1)"),
        "__float_uge(fpcr, v0, v1)"
    );
    // A nested helper call in an argument converts too; the infix result
    // has top-level spaces, so the outer helper keeps its named call form
    // instead of pasting an unparenthesised expression into `*`/`-`/`/`.
    assert_eq!(
        rewrite(
            "__x86_float_bits64_add__xmm0(xmm0=v1, src=__x86_float_bits64_multiply__xmm1(xmm1=v2, src=v3))"
        ),
        "floatAdd(v1, v2 * v3)"
    );
    assert_eq!(
        rewrite(
            "__x86_float_bits64_subtract__xmm0(xmm0=v1, src=__x86_float_bits64_add__xmm1(xmm1=v2, src=v3))"
        ),
        "floatSubtract(v1, v2 + v3)"
    );
    // The legacy x86 max/min (constant lane) keeps its earlier spelling.
    assert_eq!(
        rewrite("__x86_float_bits64_maximum__xmm4(mxcsr=mxcsr, xmm4=0x3ff0000000000000, src=v4)"),
        "max(1.0, v4)"
    );
    // A non-finite bit pattern, or a lane register that is not a constant,
    // is not turned into `max`.
    assert_eq!(
        rewrite("__x86_float_bits64_maximum__xmm4(mxcsr=mxcsr, xmm4=0x7ff0000000000000, src=v4)"),
        "__x86_float_bits64_maximum__xmm4(mxcsr=mxcsr, xmm4=0x7ff0000000000000, src=v4)"
    );
    assert_eq!(
        rewrite("__x86_float_bits64_maximum__xmm4(mxcsr=mxcsr, xmm4=v3, src=v4)"),
        "__x86_float_bits64_maximum__xmm4(mxcsr=mxcsr, xmm4=v3, src=v4)"
    );
}

#[test]
fn small_string_conditional_bindings_fold_branch_by_branch() {
    // Swift small-string immediates carried by a conditional expression
    // (arm64 branchless selects): synthetic texts "Fixture" (0xe0 | 7),
    // "Setup" (0xe0 | 5) and "Widget" (0xe0 | 6). The flags word is bound to
    // a local, the text word is inline in the bridge call.
    const FIXTURE_LOW: &str = "0x0065727574786946";
    const FIXTURE_HIGH: &str = "0xe700000000000000";
    const SETUP_LOW: &str = "0x0000007075746553";
    const SETUP_HIGH: &str = "0xe500000000000000";
    const WIDGET_LOW: &str = "0x0000746567646957";
    const WIDGET_HIGH: &str = "0xe600000000000000";
    let o = |instruction: u32| instruction + 1;
    let build = || {
        let mut origins = OriginTable::new();
        for instruction in 0..6 {
            origins.single(instruction);
        }
        let lines = vec![
            source_line(
                "func AppDelegate.demoMethod() {",
                &[("demoMethod", TokenKind::Function, o(0))],
            ),
            source_line("    let v113 = g_10002000 == 0", &[("v113", TokenKind::Local, o(1))]),
            source_line("    let v112 = g_10002000 == 1", &[("v112", TokenKind::Local, o(2))]),
            source_line(
                &format!(
                    "    let v114 = v113 ? {WIDGET_HIGH} : UInt64(v112 ? {SETUP_HIGH} : {FIXTURE_HIGH})"
                ),
                &[("v114", TokenKind::Local, o(3))],
            ),
            source_line(
                &format!(
                    "    let v115 = String._bridgeToObjectiveC((v113 ? {WIDGET_LOW} : UInt64(v112 ? {SETUP_LOW} : {FIXTURE_LOW})), v114)"
                ),
                &[("bridgeToObjectiveC", TokenKind::Function, o(4))],
            ),
            source_line("    v111.add(itemWithTitle: v115)", &[("v115", TokenKind::Local, o(5))]),
            source_line("}", &[]),
        ];
        (origins, lines)
    };
    let (mut origins, mut lines) = build();
    fold_small_string_words(&mut lines, &mut origins);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod() {",
            "let v113 = g_10002000 == 0",
            "let v112 = g_10002000 == 1",
            "let v115 = String._bridgeToObjectiveC(v113 ? \"Widget\" : (v112 ? \"Setup\" : \"Fixture\"))",
            "v111.add(itemWithTitle: v115)",
            "}",
        ],
        "{texts:?}"
    );
    // The dropped flags-word binding's origins stay cited on the call line;
    // every original instruction stays cited.
    let mut cited = vec![false; 6];
    for token in lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    assert_eq!(cited, vec![true; 6]);
    // Negative cases: one branch pair that does not decode keeps the whole
    // pair untouched; a bound flags word used elsewhere is not folded.
    let (mut origins, mut lines) = build();
    lines[4].text = format!(
        "    let v115 = String._bridgeToObjectiveC((v113 ? {WIDGET_LOW} : UInt64(v112 ? {SETUP_LOW} : 0x0000000000000000)), v114)"
    );
    let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    fold_small_string_words(&mut lines, &mut origins);
    let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    assert_eq!(after, before);
    let (mut origins, mut lines) = build();
    lines.insert(
        5,
        source_line("    let v116 = v114 + 1", &[("v114", TokenKind::Local, o(5))]),
    );
    let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    fold_small_string_words(&mut lines, &mut origins);
    let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    assert_eq!(after, before);
    // A condition mismatch between the two conditionals is not folded.
    let (mut origins, mut lines) = build();
    lines[4].text = format!(
        "    let v115 = String._bridgeToObjectiveC((v113 ? {WIDGET_LOW} : UInt64(v111 ? {SETUP_LOW} : {FIXTURE_LOW})), v114)"
    );
    let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    fold_small_string_words(&mut lines, &mut origins);
    let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    assert_eq!(after, before);
}

#[test]
fn small_string_conditionals_parse_pair_and_render() {
    // The conditional tree decoder: same conditions in the same shape,
    // branch pairs decoded by `small_string_pair`, nested branches
    // parenthesized on render, `UInt64(...)` emitter casts around nested
    // conditionals dropped.
    let low = conditional_parse(
        "v113 ? 0x0065727574786946 : UInt64(v112 ? 0x0000007075746553 : 0x0000746567646957)",
    )
    .expect("low conditional");
    let high = conditional_parse(
        "v113 ? 0xe700000000000000 : UInt64(v112 ? 0xe500000000000000 : 0xe600000000000000)",
    )
    .expect("high conditional");
    assert!(low.same_conditions(&high));
    let decoded = low.decode_pairs(&high).expect("every branch pair decodes");
    assert_eq!(decoded.render(), "v113 ? \"Fixture\" : (v112 ? \"Setup\" : \"Widget\")");
    // A different condition shape does not pair.
    let other = conditional_parse("v113 ? 0x1 : 0x2").expect("simple conditional");
    assert!(!other.same_conditions(&high));
    assert!(other.decode_pairs(&high).is_none());
    // A condition mismatch at the same shape does not pair.
    let swapped = conditional_parse(
        "v111 ? 0xe700000000000000 : UInt64(v112 ? 0xe500000000000000 : 0xe600000000000000)",
    )
    .expect("swapped conditional");
    assert!(!low.same_conditions(&swapped));
    // The two-branch form (no nested conditional).
    let two_low = conditional_parse("v113 ? 0x0065727574786946 : 0x0000007075746553").expect("two");
    let two_high = conditional_parse("v113 ? 0xe700000000000000 : 0xe500000000000000").expect("two");
    assert_eq!(
        two_low.decode_pairs(&two_high).expect("decodes").render(),
        "v113 ? \"Fixture\" : \"Setup\""
    );
    // A non-small-string branch pair fails to decode.
    let bad_high = conditional_parse("v113 ? 0x0000000000000000 : 0x0000000000000000").expect("two");
    assert!(two_low.decode_pairs(&bad_high).is_none());
    // A branch that is not a word literal or a conditional is not parsed.
    assert!(conditional_parse("v113 ? foo(v1) : 0x1").is_none());
    assert!(conditional_parse("v113 ? 0x1").is_none());
}

#[test]
fn small_string_conditional_inline_arguments_fold_in_place() {
    // Both word conditionals written inline in the bridge call: the text
    // word becomes the rendered tree, the flags word's argument is dropped,
    // later arguments stay.
    const FIXTURE_LOW: &str = "0x0065727574786946";
    const FIXTURE_HIGH: &str = "0xe700000000000000";
    const SETUP_LOW: &str = "0x0000007075746553";
    const SETUP_HIGH: &str = "0xe500000000000000";
    let o = |instruction: u32| instruction + 1;
    let mut origins = OriginTable::new();
    for instruction in 0..3 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            &format!(
                "    let v113 = String._bridgeToObjectiveC(v110 ? {FIXTURE_LOW} : {SETUP_LOW}, v110 ? {FIXTURE_HIGH} : {SETUP_HIGH}, self)"
            ),
            &[("bridgeToObjectiveC", TokenKind::Function, o(1))],
        ),
        source_line("}", &[]),
    ];
    fold_small_string_words(&mut lines, &mut origins);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod() {",
            "let v113 = String._bridgeToObjectiveC(v110 ? \"Fixture\" : \"Setup\", self)",
            "}",
        ],
        "{texts:?}"
    );
    let mut cited = vec![false; 2];
    for token in lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    assert_eq!(cited, vec![true, true]);
    // Negative: different conditions in the two inline conditionals leave
    // the line untouched.
    let mut origins = OriginTable::new();
    for instruction in 0..3 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            &format!(
                "    let v113 = String._bridgeToObjectiveC(v110 ? {FIXTURE_LOW} : {SETUP_LOW}, v111 ? {FIXTURE_HIGH} : {SETUP_HIGH})"
            ),
            &[("bridgeToObjectiveC", TokenKind::Function, o(1))],
        ),
        source_line("}", &[]),
    ];
    let before: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    fold_small_string_words(&mut lines, &mut origins);
    let after: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
    assert_eq!(after, before);
}

#[test]
fn small_string_conditional_reversed_arguments_and_bound_text_word() {
    // Both words bound, the text word the call's second argument (reversed
    // order): the text word's binding line is rendered, the flags word's
    // binding line drops, and the call takes the rendered tree for the text
    // word and its trailing arguments.
    const FIXTURE_LOW: &str = "0x0065727574786946";
    const FIXTURE_HIGH: &str = "0xe700000000000000";
    const SETUP_LOW: &str = "0x0000007075746553";
    const SETUP_HIGH: &str = "0xe500000000000000";
    let o = |instruction: u32| instruction + 1;
    let mut origins = OriginTable::new();
    for instruction in 0..5 {
        origins.single(instruction);
    }
    let mut lines = vec![
        source_line(
            "func AppDelegate.demoMethod() {",
            &[("demoMethod", TokenKind::Function, o(0))],
        ),
        source_line(
            &format!("    let v114 = v113 ? {SETUP_HIGH} : {FIXTURE_HIGH}"),
            &[("v114", TokenKind::Local, o(1))],
        ),
        source_line(
            &format!("    let v115 = v113 ? {SETUP_LOW} : {FIXTURE_LOW}"),
            &[("v115", TokenKind::Local, o(2))],
        ),
        source_line(
            "    let v116 = String._bridgeToObjectiveC(v114, v115, self)",
            &[("bridgeToObjectiveC", TokenKind::Function, o(3))],
        ),
        source_line("}", &[]),
    ];
    fold_small_string_words(&mut lines, &mut origins);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.trim()).collect();
    assert_eq!(
        texts,
        vec![
            "func AppDelegate.demoMethod() {",
            "let v115 = v113 ? \"Setup\" : \"Fixture\"",
            "let v116 = String._bridgeToObjectiveC(v115, self)",
            "}",
        ],
        "{texts:?}"
    );
    let mut cited = vec![false; 4];
    for token in lines.iter().flat_map(|line| &line.tokens) {
        for &instruction in origins.members(token.origin) {
            if let Some(slot) = cited.get_mut(instruction as usize) {
                *slot = true;
            }
        }
    }
    assert_eq!(cited, vec![true, true, true, true]);
}
