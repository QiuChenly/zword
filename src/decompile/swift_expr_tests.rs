//! Tests of the Swift expression, declaration and type helpers in
//! `decompile::swift_expr`.
//!
//! The `objc_api` lookups the selector tests use run against the built-in
//! `types/objc-api.tsv` table; every name and type here is the language's
//! own (`NSApplication`, `uint64_t`, `Int64`) or a self-made fixture name.

use super::swift_expr::{
    MAX_TEXT, SwiftSelectorForm, camel_words, objc_selector_swift, swift_binary_op, swift_call,
    swift_call_labeled, swift_decl, swift_decl_local, swift_expr, swift_labels,
    swift_selector_call, swift_type, swift_type_from_metadata,
};

#[test]
fn primitive_types_have_swift_spellings() {
    assert_eq!(swift_type("uint64_t"), "UInt64");
    assert_eq!(swift_type("int64_t"), "Int64");
    assert_eq!(swift_type("uint32_t"), "UInt32");
    assert_eq!(swift_type("int32_t"), "Int32");
    assert_eq!(swift_type("uint8_t"), "UInt8");
    assert_eq!(swift_type("int8_t"), "Int8");
    assert_eq!(swift_type("uint16_t"), "UInt16");
    assert_eq!(swift_type("int16_t"), "Int16");
    assert_eq!(swift_type("uint128_t"), "UInt128");
    assert_eq!(swift_type("int128_t"), "Int128");
    assert_eq!(swift_type("void"), "Void");
    assert_eq!(swift_type("size_t"), "Int");
    assert_eq!(swift_type("ssize_t"), "Int");
    assert_eq!(swift_type("ptrdiff_t"), "Int");
    assert_eq!(swift_type("uintptr_t"), "UInt");
    assert_eq!(swift_type("NSInteger"), "Int");
    assert_eq!(swift_type("NSUInteger"), "UInt");
    assert_eq!(swift_type("BOOL"), "Bool");
    assert_eq!(swift_type("CGFloat"), "CGFloat");
    assert_eq!(swift_type("SEL"), "Selector");
    assert_eq!(swift_type("instancetype"), "Self");
    assert_eq!(swift_type("float"), "Float");
    assert_eq!(swift_type("double"), "Double");
    assert_eq!(swift_type("unsigned int"), "UInt32");
    assert_eq!(swift_type("unsigned long"), "UInt");
    assert_eq!(swift_type("long"), "Int");
    assert_eq!(swift_type("long long"), "Int64");
    assert_eq!(swift_type("unsigned long long"), "UInt64");
    assert_eq!(swift_type("const uint64_t"), "UInt64");
    assert_eq!(swift_type("NSRect"), "CGRect");
    assert_eq!(swift_type("NSPoint"), "CGPoint");
    assert_eq!(swift_type("NSSize"), "CGSize");
}

#[test]
fn pointer_types_are_swift_pointers_or_classes() {
    assert_eq!(swift_type("uint64_t *"), "UnsafeMutablePointer<UInt64>");
    assert_eq!(swift_type("uint8_t *"), "UnsafeMutablePointer<UInt8>");
    assert_eq!(swift_type("void *"), "UnsafeMutableRawPointer");
    assert_eq!(swift_type("const void *"), "UnsafeRawPointer");
    assert_eq!(swift_type("const uint64_t *"), "UnsafePointer<UInt64>");
    assert_eq!(swift_type("char *"), "UnsafeMutablePointer<CChar>");
    assert_eq!(swift_type("unsigned char *"), "UnsafeMutablePointer<UInt8>");
    assert_eq!(swift_type("NSApplication *"), "NSApplication");
    assert_eq!(swift_type("id"), "Any");
    assert_eq!(
        swift_type("id<NSApplicationDelegate>"),
        "any NSApplicationDelegate"
    );
    assert_eq!(
        swift_type("id <CAAnimationDelegate>"),
        "any CAAnimationDelegate"
    );
    assert_eq!(swift_type("id<A, B>"), "any A & B");
    assert_eq!(swift_type("id<NSObject>"), "AnyObject");
    assert_eq!(swift_type("Class"), "AnyClass");
    assert_eq!(swift_type("NSString *"), "String");
    assert_eq!(swift_type("NSData *"), "Data");
    assert_eq!(swift_type("NSURL *"), "URL");
    assert_eq!(swift_type("NSDate *"), "Date");
    assert_eq!(swift_type("NSNotification *"), "Notification");
    assert_eq!(swift_type("NSError *"), "NSError");
    assert_eq!(swift_type("NSArray<NSString *> *"), "[String]");
    assert_eq!(
        swift_type("NSDictionary<NSString *, id<CAAction>> *"),
        "[String: any CAAction]"
    );
    assert_eq!(swift_type("NSSet<NSString *> *"), "Set<String>");
    assert_eq!(swift_type("struct s_cc0_1 *"), "UnsafeMutableRawPointer");
    assert_eq!(swift_type("struct s_cc0_1"), "UnsafeMutableRawPointer");
    assert_eq!(
        swift_type("uint64_t * *"),
        "UnsafeMutablePointer<UnsafeMutablePointer<UInt64>>"
    );
}

#[test]
fn block_and_function_pointer_types() {
    assert_eq!(
        swift_type("void (^)(NSApplication *)"),
        "@convention(block) (NSApplication) -> Void"
    );
    assert_eq!(
        swift_type("void (^)(void)"),
        "@convention(block) () -> Void"
    );
    assert_eq!(
        swift_type("void (^)(NSAnimationContext *)"),
        "@convention(block) (NSAnimationContext) -> Void"
    );
    assert_eq!(
        swift_type("int (*)(int, char *)"),
        "@convention(c) (Int32, UnsafeMutablePointer<CChar>) -> Int32"
    );
    assert_eq!(
        swift_type("uint64_t (*)(void)"),
        "@convention(c) () -> UInt64"
    );
}

#[test]
fn deeply_nested_c_types_terminate() {
    let mut text = "uint64_t".to_owned();
    for _ in 0..200 {
        text = format!("{text} *");
    }
    let converted = swift_type(&text);
    assert!(!converted.is_empty());
    let mut generic = "NSArray".to_owned();
    for _ in 0..200 {
        generic = format!("NSArray<{generic}>");
    }
    // Too deep to convert: the text is returned unchanged.
    assert_eq!(swift_type(&generic), generic);
}

#[test]
fn unknown_types_pass_through_without_invention() {
    assert_eq!(swift_type(""), "");
    assert_eq!(swift_type("   "), "");
    assert_eq!(swift_type("some_user_type"), "some_user_type");
    assert_eq!(swift_type("MyClass"), "MyClass");
    assert_eq!(swift_type("  uint64_t  "), "UInt64");
    let long = "x".repeat(MAX_TEXT + 1);
    assert_eq!(swift_type(&long), long);
}

#[test]
fn metadata_paths_convert_to_swift_spellings() {
    assert_eq!(
        swift_type_from_metadata("FixtureApp.AppDelegate").as_deref(),
        Some("FixtureApp.AppDelegate")
    );
    assert_eq!(
        swift_type_from_metadata("FixtureApp.FixtureDelegate").as_deref(),
        Some("FixtureApp.FixtureDelegate")
    );
    assert_eq!(
        swift_type_from_metadata("__C.NSApplication").as_deref(),
        Some("NSApplication")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.String").as_deref(),
        Some("String")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Int").as_deref(),
        Some("Int")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Bool").as_deref(),
        Some("Bool")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Substring").as_deref(),
        Some("Substring")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<Swift.Int>").as_deref(),
        Some("Int?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<__C.NSApplication>").as_deref(),
        Some("NSApplication?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<Swift.Optional<Swift.String>>").as_deref(),
        Some("String??")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Array<Swift.String>").as_deref(),
        Some("[String]")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Array<__C.NSObject>").as_deref(),
        Some("[NSObject]")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Dictionary<Swift.String, Swift.Int>").as_deref(),
        Some("[String: Int]")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Dictionary<Swift.String, Swift.Array<Swift.String>>")
            .as_deref(),
        Some("[String: [String]]")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Set<Swift.String>").as_deref(),
        Some("Set<String>")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.UnsafeMutablePointer<Swift.UInt8>").as_deref(),
        Some("UnsafeMutablePointer<UInt8>")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.UnsafeMutableRawPointer").as_deref(),
        Some("UnsafeMutableRawPointer")
    );
    assert_eq!(
        swift_type_from_metadata("Foundation.Notification").as_deref(),
        Some("Notification")
    );
    assert_eq!(
        swift_type_from_metadata("Foundation.URL").as_deref(),
        Some("URL")
    );
    assert_eq!(
        swift_type_from_metadata("Foundation.Data").as_deref(),
        Some("Data")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Array<Foundation.URL>").as_deref(),
        Some("[URL]")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<Foundation.Notification>").as_deref(),
        Some("Notification?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Array<Swift.Optional<Swift.String>>").as_deref(),
        Some("[String?]")
    );
    assert_eq!(
        swift_type_from_metadata("(left: Swift.Int, right: Swift.Int)").as_deref(),
        Some("(left: Int, right: Int)")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int, Swift.String)").as_deref(),
        Some("(Int, String)")
    );
    assert_eq!(swift_type_from_metadata("()").as_deref(), Some("()"));
    assert_eq!(
        swift_type_from_metadata("Swift.Array<(Swift.Int, Swift.String)>").as_deref(),
        Some("[(Int, String)]")
    );
    assert_eq!(
        swift_type_from_metadata("__C.NSApplication.Type").as_deref(),
        Some("NSApplication.Type")
    );
    assert_eq!(
        swift_type_from_metadata("NSObject & __C.NSCopying").as_deref(),
        Some("any NSObject & NSCopying")
    );
    assert_eq!(
        swift_type_from_metadata("__C.NSCopying & __C.NSCoding").as_deref(),
        Some("any NSCopying & NSCoding")
    );
}

#[test]
fn malformed_metadata_paths_are_none() {
    assert_eq!(swift_type_from_metadata(""), None);
    assert_eq!(swift_type_from_metadata("   "), None);
    assert_eq!(swift_type_from_metadata("Swift.Array<Swift.String"), None);
    assert_eq!(swift_type_from_metadata("Swift.Optional"), None);
    assert_eq!(swift_type_from_metadata("Swift.Optional<A, B>"), None);
    assert_eq!(swift_type_from_metadata("Swift.Array<"), None);
    assert_eq!(swift_type_from_metadata("foo bar"), None);
    assert_eq!(swift_type_from_metadata("1Bad.Type"), None);
    let long = format!("Swift.{}", "A".repeat(MAX_TEXT + 1));
    assert_eq!(swift_type_from_metadata(&long), None);
}

#[test]
fn nested_metadata_depth_is_bounded() {
    let mut text = "Swift.Int".to_owned();
    for _ in 0..40 {
        text = format!("Swift.Optional<{text}>");
    }
    assert_eq!(swift_type_from_metadata(&text), None);
}

#[test]
fn raw_deref_cast_becomes_pointee() {
    assert_eq!(
        swift_expr("*(uint64_t*)(r13 + 0x20)"),
        "(r13 + 0x20).pointee"
    );
    assert_eq!(swift_expr("*(uint64_t*)(v1)"), "v1.pointee");
    assert_eq!(swift_expr("*(uint64_t*)v1"), "v1.pointee");
    assert_eq!(swift_expr("*(int64_t *)(a + b)"), "(a + b).pointee");
    assert_eq!(swift_expr("*(const uint8_t*)(p)"), "p.pointee");
    assert_eq!(
        swift_expr("*(uint32_t*)(self + 8) + 1"),
        "(self + 8).pointee + 1"
    );
    assert_eq!(
        swift_expr("*(uint64_t*)&someSymbol"),
        "(&someSymbol).pointee"
    );
}

#[test]
fn scalar_casts_become_initializer_calls() {
    assert_eq!(swift_expr("(int64_t)rdi"), "Int64(rdi)");
    assert_eq!(swift_expr("(uint64_t)x"), "UInt64(x)");
    assert_eq!(
        swift_expr("(int64_t)*(uint64_t*)(r13 + 0x20)"),
        "Int64((r13 + 0x20).pointee)"
    );
    assert_eq!(swift_expr("(uint8_t)0xff"), "UInt8(0xff)");
    assert_eq!(swift_expr("(uint32_t)foo()"), "UInt32(foo())");
    assert_eq!(swift_expr("((int64_t)rdi < 0)"), "(Int64(rdi) < 0)");
    assert_eq!(swift_expr("(int64_t)-1"), "Int64(-1)");
}

#[test]
fn unknown_casts_and_other_tokens_are_untouched() {
    assert_eq!(swift_expr("(struct s_cc0_1 *)p"), "(struct s_cc0_1 *)p");
    assert_eq!(swift_expr("(MyThing*)p"), "(MyThing*)p");
    assert_eq!(swift_expr("(void)x"), "(void)x");
    assert_eq!(swift_expr("x + y"), "x + y");
    assert_eq!(swift_expr("foo(a, b)"), "foo(a, b)");
    assert_eq!(swift_expr("x ? y : z"), "x ? y : z");
    assert_eq!(swift_expr("(a + b) * c"), "(a + b) * c");
    assert_eq!(swift_expr("(*fn)(a)"), "(*fn)(a)");
}

#[test]
fn strings_and_comments_are_not_corrupted() {
    assert_eq!(
        swift_expr("foo(\"*(uint64_t*)x\")"),
        "foo(\"*(uint64_t*)x\")"
    );
    assert_eq!(swift_expr("\"(int64_t)y\""), "\"(int64_t)y\"");
    assert_eq!(swift_expr("x /* (int)keep */ + 1"), "x /* (int)keep */ + 1");
    assert_eq!(
        swift_expr("x // (int64_t) comment"),
        "x // (int64_t) comment"
    );
    assert_eq!(swift_expr("'\"'"), "'\"'");
}

#[test]
fn arguments_inferred_noise_is_removed() {
    assert_eq!(
        swift_expr("swift_beginAccess(r13 + 0x20, rsp - 0x28, 0, 0) /* arguments inferred */"),
        "swift_beginAccess(r13 + 0x20, rsp - 0x28, 0, 0)"
    );
    assert_eq!(
        swift_expr("swift_release(v1) /* arguments inferred */"),
        "swift_release(v1)"
    );
    assert_eq!(
        swift_expr("objc_msgSend(v, \"init\") /* arguments inferred */"),
        "objc_msgSend(v, \"init\")"
    );
    assert_eq!(
        swift_expr("swift_retain(v1) /* arguments inferred */;"),
        "swift_retain(v1);"
    );
}

#[test]
fn overlong_expressions_are_returned_unchanged() {
    let long = format!("{}{}", "(int64_t)", "x".repeat(MAX_TEXT));
    assert_eq!(swift_expr(&long), long);
}

#[test]
fn unbalanced_and_odd_input_is_not_panicking() {
    for text in [
        "(",
        ")",
        "((",
        "*(uint64_t*)",
        "*(uint64_t*)(",
        "(int64_t)",
        "/* unterminated",
        "\"unterminated",
        "'",
        "((((((",
        "()()()",
        "(int64_t)(int64_t)(int64_t)x",
        "",
        "  ",
        "a()()()",
        "x[0][1]",
        "(struct s_0_1 *)",
        "\u{0}\u{1}",
    ] {
        let _ = swift_expr(text);
        let _ = swift_decl(text);
    }
    assert_eq!(swift_expr("(int64_t)"), "(int64_t)");
    assert_eq!(swift_expr("*(uint64_t*)"), "*(uint64_t*)");
    assert_eq!(swift_decl("(int64_t)"), "(int64_t)");
}

#[test]
fn postfix_expressions_are_cast_as_a_whole() {
    assert_eq!(swift_expr("(int64_t)foo(1, 2)"), "Int64(foo(1, 2))");
    assert_eq!(swift_expr("(uint64_t)a.b"), "UInt64(a.b)");
    assert_eq!(swift_expr("(uint64_t)a->b"), "UInt64(a->b)");
    assert_eq!(swift_expr("(uint64_t)arr[i]"), "UInt64(arr[i])");
    assert_eq!(swift_expr("(uint64_t)f(x).y"), "UInt64(f(x).y)");
}

#[test]
fn plain_parentheses_and_multiplication_are_not_casts() {
    assert_eq!(swift_expr("f(x)"), "f(x)");
    assert_eq!(swift_expr("(a + b) * c"), "(a + b) * c");
    assert_eq!(swift_expr("x * (uint64_t*)p"), "x * (uint64_t*)p");
    assert_eq!(swift_expr("(uint64_t)x * y"), "UInt64(x) * y");
}

#[test]
fn binary_operations_keep_swift_symbols() {
    for op in [
        "+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "==", "!=", "<", "<=", ">", ">=", "&&",
        "||",
    ] {
        assert_eq!(swift_binary_op(op), op);
    }
    assert_eq!(swift_binary_op("??"), "??");
    assert_eq!(swift_binary_op(""), "");
}

#[test]
fn declarations_become_let_with_type() {
    assert_eq!(
        swift_decl("uint64_t v1 = *(uint64_t*)(r13 + 0x20);"),
        "let v1: UInt64 = (r13 + 0x20).pointee"
    );
    assert_eq!(
        swift_decl("    uint64_t v1 = swift_getObjectType(r13);"),
        "    let v1: UInt64 = swift_getObjectType(r13)"
    );
    assert_eq!(
        swift_decl("int64_t x = (int64_t)rdi;"),
        "let x: Int64 = Int64(rdi)"
    );
    assert_eq!(swift_decl("uint64_t v1 = foo();"), "let v1: UInt64 = foo()");
    assert_eq!(
        swift_decl_local("uint64_t v1 = foo();", true),
        "var v1: UInt64 = foo()"
    );
    assert_eq!(swift_decl("uint64_t v1;"), "var v1: UInt64");
    assert_eq!(
        swift_decl("struct s_cc0_1 var_10;"),
        "var var_10: UnsafeMutableRawPointer"
    );
    assert_eq!(swift_decl("return 0;"), "return 0");
    assert_eq!(swift_decl("return v1;"), "return v1");
    assert_eq!(swift_decl("*(uint64_t*)v1 = rdi;"), "v1.pointee = rdi");
    assert_eq!(swift_decl("foo(a, b);"), "foo(a, b)");
    assert_eq!(
        swift_decl("uint64_t v1 = *(uint64_t*)&direct_field_offset_for_X;"),
        "let v1: UInt64 = (&direct_field_offset_for_X).pointee"
    );
}

#[test]
fn declarations_preserve_indent_and_non_declarations() {
    assert_eq!(swift_decl(""), "");
    assert_eq!(swift_decl("   "), "   ");
    assert_eq!(swift_decl("    if (x) {"), "    if (x) {");
    assert_eq!(swift_decl("    // comment"), "    // comment");
    assert_eq!(swift_decl("struct s_cc0_1 {"), "struct s_cc0_1 {");
    assert_eq!(swift_decl("extern uint64_t g_1;"), "extern uint64_t g_1;");
    assert_eq!(
        swift_decl("typedef unsigned long x;"),
        "typedef unsigned long x;"
    );
    assert_eq!(swift_decl("enum E { A = 1 };"), "enum E { A = 1 };");
    assert_eq!(swift_decl("};"), "};");
}

#[test]
fn calls_format_with_and_without_receiver() {
    assert_eq!(swift_call(None, "run", &[]), "run()");
    assert_eq!(swift_call(Some("app"), "run", &[]), "app.run()");
    assert_eq!(
        swift_call(
            Some("delegate"),
            "applicationDidFinishLaunching",
            &["args".to_owned()]
        ),
        "delegate.applicationDidFinishLaunching(args)"
    );
    assert_eq!(
        swift_call(None, "max", &["a".to_owned(), "b".to_owned()]),
        "max(a, b)"
    );
    assert_eq!(swift_call(Some(""), "f", &[]), "f()");
    assert_eq!(
        swift_call_labeled(
            Some("app"),
            "application",
            &["args".to_owned()],
            &[Some("_")]
        ),
        "app.application(args)"
    );
    assert_eq!(
        swift_call_labeled(
            Some("app"),
            "move",
            &["x".to_owned(), "y".to_owned()],
            &[Some("to"), None]
        ),
        "app.move(to: x, y)"
    );
    // A label that is empty, `_` or not an identifier prints nothing.
    assert_eq!(
        swift_call_labeled(
            None,
            "f",
            &["a".to_owned(), "b".to_owned()],
            &[None, Some("")]
        ),
        "f(a, b)"
    );
    assert_eq!(
        swift_call_labeled(None, "f", &["a".to_owned()], &[Some("not a label")]),
        "f(a)"
    );
}

#[test]
fn selector_mapping_uses_sdk_properties_and_methods() {
    assert_eq!(
        objc_selector_swift("NSApplication", "delegate"),
        Some(SwiftSelectorForm::Getter {
            property: "delegate",
            returns: "id<NSApplicationDelegate>"
        })
    );
    assert_eq!(
        objc_selector_swift("NSApplication", "setDelegate:"),
        Some(SwiftSelectorForm::Setter {
            property: "delegate",
            returns: "void"
        })
    );
    assert_eq!(
        objc_selector_swift("NSApplication", "isActive"),
        Some(SwiftSelectorForm::Getter {
            property: "active",
            returns: "BOOL"
        })
    );
    assert_eq!(
        objc_selector_swift("NSApplication", "run"),
        Some(SwiftSelectorForm::Method {
            name: "run".to_owned(),
            labels: Vec::new(),
            returns: "void"
        })
    );
    assert_eq!(
        objc_selector_swift("CALayer", "initWithLayer:"),
        Some(SwiftSelectorForm::Method {
            name: "init".to_owned(),
            labels: vec!["layer".to_owned()],
            returns: "instancetype"
        })
    );
    assert_eq!(
        objc_selector_swift("CALayer", "insertSublayer:atIndex:"),
        Some(SwiftSelectorForm::Method {
            name: "insert".to_owned(),
            labels: vec!["sublayer".to_owned(), "atIndex".to_owned()],
            returns: "void"
        })
    );
    assert_eq!(
        objc_selector_swift("CALayer", "addAnimation:forKey:"),
        Some(SwiftSelectorForm::Method {
            name: "add".to_owned(),
            labels: vec!["animation".to_owned(), "forKey".to_owned()],
            returns: "void"
        })
    );
    assert_eq!(objc_selector_swift("NSApplication", "noSuchSelector"), None);
    assert_eq!(objc_selector_swift("NoSuchClass", "delegate"), None);
    assert_eq!(objc_selector_swift("", "delegate"), None);
    assert_eq!(objc_selector_swift("NSApplication", ""), None);
}

#[test]
fn swift_labels_follow_the_bridging_rule() {
    assert_eq!(swift_labels("run"), Vec::<String>::new());
    assert_eq!(swift_labels("setDelegate:"), vec!["delegate"]);
    assert_eq!(swift_labels("initWithFrame:"), vec!["frame"]);
    assert_eq!(
        swift_labels("initWithContentsOf:encoding:"),
        vec!["contentsOf", "encoding"]
    );
    assert_eq!(
        swift_labels("indexPathForRow:inSection:"),
        vec!["pathForRow", "inSection"]
    );
    assert_eq!(swift_labels("application:openFile:"), vec!["_", "openFile"]);
    assert_eq!(swift_labels(""), Vec::<String>::new());
    assert_eq!(
        swift_labels("setTitle:forState:"),
        vec!["title", "forState"]
    );
    assert_eq!(swift_labels("setNeedsDisplay"), Vec::<String>::new());
    assert_eq!(swift_labels("initWith:"), vec!["_"]);
    assert_eq!(swift_labels("indexPathForRow:inSection:").len(), 2);
    assert_eq!(
        super::swift_expr::swift_base_name("buttonWithTitle:target:action:"),
        "button"
    );
    assert_eq!(super::swift_expr::swift_base_name("run"), "run");
    assert_eq!(camel_words("URLString"), vec!["URL", "String"]);
    assert_eq!(camel_words("initWithFrame"), vec!["init", "With", "Frame"]);
}

#[test]
fn casts_and_dereferences_after_keywords_are_rewritten() {
    assert_eq!(swift_expr("return (int64_t)x"), "return Int64(x)");
    assert_eq!(swift_expr("return *(uint64_t*)v1"), "return v1.pointee");
    assert_eq!(swift_expr("case (uint32_t)k:"), "case UInt32(k):");
    assert_eq!(
        swift_expr(
            "return (int64_t)*(uint64_t*)(r13 + 0x20) < (int64_t)rdi ? *(uint64_t*)(r13 + 0x20) : rdi"
        ),
        "return Int64((r13 + 0x20).pointee) < Int64(rdi) ? (r13 + 0x20).pointee : rdi"
    );
    // `sizeof` with a parenthesised type has no operand: not a cast.
    assert_eq!(swift_expr("sizeof (uint64_t)"), "sizeof (uint64_t)");
}

#[test]
fn unbalanced_input_is_returned_unchanged() {
    // A leading cast whose closing parenthesis is already missing upstream:
    // rewriting it must not consume the `)` that belongs to an outer group.
    assert_eq!(swift_expr("(uint64_t *)(v1 + 8"), "(uint64_t *)(v1 + 8");
    assert_eq!(swift_expr("(int64_t(x"), "(int64_t(x");
    assert_eq!(swift_expr("(self.settings"), "(self.settings");
    assert_eq!(swift_expr("((v1).pointee"), "((v1).pointee");
    assert_eq!(swift_expr("a + (int64_t)b"), "a + Int64(b)");
    // A pointer cast is not a scalar cast: balanced text stays as printed.
    assert_eq!(swift_expr("(uint64_t *)(v1 + 8)"), "(uint64_t *)(v1 + 8)");
    assert_eq!(swift_expr("(uint64_t)(v1 + 8)"), "UInt64(v1 + 8)");
    // Closing parentheses inside strings and comments do not balance a group.
    assert_eq!(swift_expr("foo(\")\""), "foo(\")\"");
    assert_eq!(swift_expr("foo(/* ) */"), "foo(/* ) */");
}

#[test]
fn declarations_with_balanced_casts_stay_balanced() {
    assert_eq!(
        swift_decl("uint64_t *v4 = (uint64_t *)(v1 + 8);"),
        "let v4: UnsafeMutablePointer<UInt64> = (uint64_t *)(v1 + 8)"
    );
    assert_eq!(
        swift_decl("uint64_t v4 = (uint64_t)(v1 + 8);"),
        "let v4: UInt64 = UInt64(v1 + 8)"
    );
    // Unbalanced right-hand side: the initializer is left verbatim.
    assert_eq!(
        swift_decl("uint64_t v4 = (uint64_t)(v1 + 8;"),
        "let v4: UInt64 = (uint64_t)(v1 + 8"
    );
}

#[test]
fn pointee_chains_keep_parenthesised_bases() {
    assert_eq!(
        swift_expr("*(uint64_t*)(rsp - 0x68)"),
        "(rsp - 0x68).pointee"
    );
    assert_eq!(
        swift_expr("*(uint64_t*)(rsp - 0x68) + *(uint64_t*)(r13 + 0x10)"),
        "(rsp - 0x68).pointee + (r13 + 0x10).pointee"
    );
    assert_eq!(
        swift_expr("*(uint64_t*)(*(uint64_t*)(*v1 + 0x20) + 0x8)"),
        "((*v1 + 0x20).pointee + 0x8).pointee"
    );
    assert_eq!(swift_expr("*(uint64_t*)v1 + 8"), "v1.pointee + 8");
    assert_eq!(
        swift_expr("(int64_t)*(uint64_t*)(self.settings)"),
        "Int64((self.settings).pointee)"
    );
}

#[test]
fn selector_literals_pass_through_expressions() {
    // A selector literal inside a call argument is left byte-identical.
    assert_eq!(
        swift_expr("foo(Selector(\"setDelegate:\"))"),
        "foo(Selector(\"setDelegate:\"))"
    );
    assert_eq!(
        swift_expr("foo(#selector(NSApplication.run))"),
        "foo(#selector(NSApplication.run))"
    );
    assert_eq!(
        swift_expr("Selector(\"setDelegate:\")"),
        "Selector(\"setDelegate:\")"
    );
    assert_eq!(swift_expr("Selector(\"run\")"), "Selector(\"run\")");
    assert_eq!(
        swift_expr("Selector(\"initWithFrame:title:\")"),
        "Selector(\"initWithFrame:title:\")"
    );
    assert_eq!(swift_expr("Selector(\"::\")"), "Selector(\"::\")");
    assert_eq!(
        swift_expr("Selector(\"has space:\")"),
        "Selector(\"has space:\")"
    );
    assert_eq!(
        swift_expr("#selector(openSettings)"),
        "#selector(openSettings)"
    );
}

#[test]
fn selector_calls_use_base_name_and_labels() {
    let args = |items: &[&str]| {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        swift_selector_call(
            Some("view"),
            "buttonWithTitle:target:action:",
            &args(&["t", "target", "action"])
        ),
        "view.button(title: t, target: target, action: action)"
    );
    assert_eq!(
        swift_selector_call(Some("app"), "setDelegate:", &args(&["d"])),
        "app.set(delegate: d)"
    );
    assert_eq!(
        swift_selector_call(Some("layer"), "initWithFrame:", &args(&["frame"])),
        "layer.init(frame: frame)"
    );
    assert_eq!(
        swift_selector_call(
            Some("view"),
            "insertSublayer:atIndex:",
            &args(&["sub", "0"])
        ),
        "view.insert(sublayer: sub, atIndex: 0)"
    );
    assert_eq!(
        swift_selector_call(
            Some("app"),
            "application:openFile:",
            &args(&["app", "path"])
        ),
        "app.application(app, openFile: path)"
    );
    assert_eq!(
        swift_selector_call(Some("app"), "run", &args(&[])),
        "app.run()"
    );
    assert_eq!(swift_selector_call(None, "run", &args(&[])), "run()");
    assert_eq!(
        swift_selector_call(Some("app"), "setDelegate:", &args(&["a", "b"])),
        "app.set(delegate: a, b)"
    );
    assert_eq!(
        swift_selector_call(Some("app"), "setDelegate:", &args(&[])),
        "app.set(delegate: )".replace("delegate: ", "")
    );
    assert_eq!(swift_selector_call(Some("app"), "", &args(&[])), "app.()");
}

#[test]
fn cast_operands_consume_postfix_chains_and_nested_casts() {
    // A unary prefix applies to the whole postfix operand, not its head.
    assert_eq!(swift_expr("(int64_t)-foo()"), "Int64(-foo())");
    assert_eq!(swift_expr("(uint64_t)~v1.field"), "UInt64(~v1.field)");
    assert_eq!(swift_expr("(int64_t)!flag()"), "Int64(!flag())");
    // A prefix over a parenthesised group keeps the group's parentheses so
    // it still applies to the whole sum.
    assert_eq!(swift_expr("(int64_t)-(a + b)"), "Int64(-(a + b))");
    assert_eq!(swift_expr("(uint64_t)~(a | b)"), "UInt64(~(a | b))");
    assert_eq!(swift_expr("(int64_t)-(x)"), "Int64(-x)");
    assert_eq!(
        swift_expr("(int64_t)-(a + b).field"),
        "Int64(-(a + b).field)"
    );
    // A member access after a parenthesised group binds to the group.
    assert_eq!(swift_expr("(int64_t)(a + b).field"), "Int64((a + b).field)");
    assert_eq!(swift_expr("(int64_t)(x).field"), "Int64(x.field)");
    assert_eq!(swift_expr("(int64_t)(x)()"), "Int64(x())");
    // Nested scalar casts are rewritten inside out, not left behind.
    assert_eq!(swift_expr("(int64_t)(uint64_t)x"), "Int64(UInt64(x))");
    assert_eq!(
        swift_expr("(int64_t)(uint64_t)(x + 1)"),
        "Int64(UInt64(x + 1))"
    );
    assert_eq!(swift_expr("(int64_t)-(uint64_t)x"), "Int64(-UInt64(x))");
    assert_eq!(
        swift_expr("(int64_t)*(uint64_t*)(uint64_t)x"),
        "Int64(UInt64(x).pointee)"
    );
    // A rewritten operand keeps the spacing that preceded the cast.
    assert_eq!(
        swift_expr("foo(a, *(uint64_t*)(uint64_t)x)"),
        "foo(a, UInt64(x).pointee)"
    );
    // Non-cast groups and binary operators are unchanged.
    assert_eq!(swift_expr("(uint64_t)(v1 + 8)"), "UInt64(v1 + 8)");
    assert_eq!(swift_expr("(uint64_t)x * y"), "UInt64(x) * y");
    assert_eq!(swift_expr("(uint64_t)x < y"), "UInt64(x) < y");
}

#[test]
fn deref_cast_operands_consume_postfix_chains() {
    // `*(T*)a.b` dereferences the member chain `a.b`, not `a`.
    assert_eq!(
        swift_expr("*(uint64_t*)self.settings"),
        "self.settings.pointee"
    );
    assert_eq!(swift_expr("*(uint64_t*)v1->field"), "v1->field.pointee");
    assert_eq!(swift_expr("*(uint64_t*)arr[i]"), "arr[i].pointee");
    assert_eq!(swift_expr("*(uint64_t*)foo()"), "foo().pointee");
    assert_eq!(
        swift_expr("*(uint64_t*)foo((int64_t)x)"),
        "foo(Int64(x)).pointee"
    );
    assert_eq!(swift_expr("*(uint64_t*)a.b + 1"), "a.b.pointee + 1");
    // An address-of operand keeps its chain inside the address form.
    assert_eq!(swift_expr("*(uint64_t*)&obj.field"), "(&obj.field).pointee");
    assert_eq!(swift_expr("*(uint64_t*)&v1[0]"), "(&v1[0]).pointee");
    // A member access after a parenthesised operand comes before `.pointee`.
    assert_eq!(
        swift_expr("*(uint64_t*)(a + b).field"),
        "(a + b).field.pointee"
    );
    assert_eq!(swift_expr("*(uint64_t*)(x).field"), "x.field.pointee");
    // Multiplication and non-deref uses stay as they are.
    assert_eq!(swift_expr("x * (uint64_t*)p"), "x * (uint64_t*)p");
    assert_eq!(swift_expr("*(uint64_t*)v1"), "v1.pointee");
}

#[test]
fn pointee_bases_and_chains_stay_stable() {
    // A computed base keeps its parentheses; it is not lifted.
    assert_eq!(swift_expr("(rsp - 0x68).pointee"), "(rsp - 0x68).pointee");
    assert_eq!(
        swift_expr("(rsp - 0x68).pointee + 1"),
        "(rsp - 0x68).pointee + 1"
    );
    // A double dereference keeps the inner parenthesised base and is not
    // collapsed to a bare chain.
    assert_eq!(
        swift_expr("*(uint64_t*)(*(uint64_t*)(v1))"),
        "(v1.pointee).pointee"
    );
    assert_eq!(
        swift_expr("*(uint64_t*)(*(uint64_t*)(rsp - 0x68))"),
        "((rsp - 0x68).pointee).pointee"
    );
    // Already-Swift chains pass through verbatim.
    assert_eq!(swift_expr("v1.pointee.pointee"), "v1.pointee.pointee");
    assert_eq!(
        swift_expr("(self.settings).pointee"),
        "(self.settings).pointee"
    );
    assert_eq!(swift_expr("self.settings.pointee"), "self.settings.pointee");
    assert_eq!(
        swift_expr("self.settings.pointee.pointee"),
        "self.settings.pointee.pointee"
    );
}

#[test]
fn generic_type_paths_pass_through_untouched() {
    for text in [
        "Array<Array<FixtureApp.Entry>>.witnessTable()",
        "Array<FixtureApp.Entry>.witnessTable()",
        "Dictionary<String, Array<FixtureApp.Entry>>.witnessTable()",
        "Swift.Array<Swift.Array<FixtureKit.Item>>.witnessTable()",
        "Array<(FixtureApp.Entry)>.witnessTable()",
        "FixtureApp.Holder<FixtureApp.Thing>.witnessTable()",
        "Array<Array<FixtureApp.Entry>>(x)",
        "Array<Array<FixtureApp.Entry>>.init()",
    ] {
        assert_eq!(swift_expr(text), text, "input {text}");
    }
}

#[test]
fn selector_literals_stay_unchanged_in_any_position() {
    for text in [
        "let sel = Selector(\"setDelegate:\")",
        "return #selector(setDelegate:)",
        "obj.performSelector(#selector(FixtureApp.run), with: nil)",
        "foo(Selector(\"initWithFrame:\"), #selector(fixtureRun))",
        "[Selector(\"a:b:\"), #selector(c:)]",
        "cond ? #selector(a:) : Selector(\"b:c:\")",
        "Selector(\"setDelegate:\") == sel",
        "sel == #selector(run)",
        "Selector(\"a:\").hash",
        "#selector(foo:bar:)",
    ] {
        assert_eq!(swift_expr(text), text, "input {text}");
    }
    assert_eq!(
        swift_decl("return #selector(setDelegate:);"),
        "return #selector(setDelegate:)"
    );
    assert_eq!(
        swift_decl("SEL sel = Selector(\"setDelegate:\");"),
        "let sel: Selector = Selector(\"setDelegate:\")"
    );
}

#[test]
fn closure_and_function_metadata_types_convert() {
    assert_eq!(
        swift_type_from_metadata("([FixtureApp.AppItem]) -> ()").as_deref(),
        Some("([FixtureApp.AppItem]) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) async throws -> Swift.Bool").as_deref(),
        Some("(Int) async throws -> Bool")
    );
    assert_eq!(
        swift_type_from_metadata("((Swift.Int) -> ())?").as_deref(),
        Some("((Int) -> ())?")
    );
    assert_eq!(
        swift_type_from_metadata("@Sendable (Swift.Int) -> ()").as_deref(),
        Some("@Sendable (Int) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("FixtureApp.AppItem?").as_deref(),
        Some("FixtureApp.AppItem?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Int?").as_deref(),
        Some("Int?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Int??").as_deref(),
        Some("Int??")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<FixtureApp.AppItem>").as_deref(),
        Some("FixtureApp.AppItem?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<(Swift.Int) -> ()>").as_deref(),
        Some("((Int) -> ())?")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<Swift.Optional<(Swift.Int) -> ()>>").as_deref(),
        Some("((Int) -> ())??")
    );
    assert_eq!(
        swift_type_from_metadata("() -> ()").as_deref(),
        Some("() -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int, Swift.String) -> Swift.Bool").as_deref(),
        Some("(Int, String) -> Bool")
    );
    assert_eq!(
        swift_type_from_metadata("(label: Swift.Int, other: Swift.Bool) -> ()").as_deref(),
        Some("(label: Int, other: Bool) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) throws(Swift.Error) -> ()").as_deref(),
        Some("(Int) throws(Error) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) async -> Swift.Int").as_deref(),
        Some("(Int) async -> Int")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) -> Swift.Bool?").as_deref(),
        Some("(Int) -> Bool?")
    );
    assert_eq!(
        swift_type_from_metadata("@Sendable ((Swift.Int) -> ())?").as_deref(),
        Some("@Sendable ((Int) -> ())?")
    );
    assert_eq!(
        swift_type_from_metadata("(@escaping (Swift.Int) -> ()) -> ()").as_deref(),
        Some("(@escaping (Int) -> ()) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("(inout Swift.Int) -> ()").as_deref(),
        Some("(inout Int) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("((Swift.Int) -> ()) -> ()").as_deref(),
        Some("((Int) -> ()) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("@convention(block) () -> ()").as_deref(),
        Some("@convention(block) () -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("@Swift.MainActor (Swift.Int) -> ()").as_deref(),
        Some("@Swift.MainActor (Int) -> ()")
    );
    assert_eq!(
        swift_type_from_metadata("[[Swift.Int]]").as_deref(),
        Some("[[Int]]")
    );
    assert_eq!(
        swift_type_from_metadata("[Swift.String: [FixtureApp.AppItem]]").as_deref(),
        Some("[String: [FixtureApp.AppItem]]")
    );
    assert_eq!(
        swift_type_from_metadata("[(Swift.Int) -> ()]").as_deref(),
        Some("[(Int) -> ()]")
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) -> (Swift.Bool, Swift.String)").as_deref(),
        Some("(Int) -> (Bool, String)")
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Optional<() -> ()>").as_deref(),
        Some("(() -> ())?")
    );
}

#[test]
fn malformed_closure_metadata_types_are_none() {
    assert_eq!(swift_type_from_metadata("() ->"), None);
    assert_eq!(swift_type_from_metadata("-> ()"), None);
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) async foo -> ()"),
        None
    );
    assert_eq!(swift_type_from_metadata("@Sendable"), None);
    assert_eq!(swift_type_from_metadata("@ (Swift.Int) -> ()"), None);
    assert_eq!(swift_type_from_metadata("(Swift.Int -> ()"), None);
    assert_eq!(swift_type_from_metadata("(Swift.Int, ) -> ()"), None);
    assert_eq!(swift_type_from_metadata("[]"), None);
    assert_eq!(
        swift_type_from_metadata("[Swift.String: Swift.Int: Swift.Bool]"),
        None
    );
    assert_eq!(
        swift_type_from_metadata("Swift.Array<(Swift.Int) -> ()"),
        None
    );
    assert_eq!(
        swift_type_from_metadata("(Swift.Int) throws(Swift.Error -> ()"),
        None
    );
    assert_eq!(swift_type_from_metadata("?"), None);
}

#[test]
fn float_bit_pattern_constructors_become_decimal_literals() {
    // Double takes a bare literal (Swift's default floating type).
    assert_eq!(
        swift_expr("Double(bitPattern: 0x3fd5555555555555)"),
        "0.3333333333333333"
    );
    assert_eq!(swift_expr("Double(bitPattern: 0x3ff0000000000000)"), "1.0");
    assert_eq!(swift_expr("Double(bitPattern: 0xbfe0000000000000)"), "-0.5");
    assert_eq!(swift_expr("Double(bitPattern: 0x3fc1eb851eb851ec)"), "0.14");
    assert_eq!(
        swift_expr("Double(bitPattern: 0x3fc0000000000000)"),
        "0.125"
    );
    assert_eq!(
        swift_expr("Double(bitPattern: UInt64(0x3ff0000000000000))"),
        "1.0"
    );
    assert_eq!(
        swift_expr("Double(bitPattern: (uint64_t)0x3ff0000000000000)"),
        "1.0"
    );
    assert_eq!(
        swift_expr("Double(bitPattern: 0x3ff0000000000000ULL)"),
        "1.0"
    );
    assert_eq!(
        swift_expr("Swift.Double(bitPattern: 0x3ff0000000000000)"),
        "1.0"
    );
    // Float and CGFloat keep their constructor so the type is unchanged.
    assert_eq!(swift_expr("Float(bitPattern: 0x3f000000)"), "Float(0.5)");
    assert_eq!(
        swift_expr("Float(bitPattern: UInt32(0x3fc00000))"),
        "Float(1.5)"
    );
    assert_eq!(
        swift_expr("CGFloat(bitPattern: 0x3ff0000000000000)"),
        "CGFloat(1.0)"
    );
    // They rewrite inside larger expressions with the original spacing.
    assert_eq!(
        swift_expr("let v1 = Double(bitPattern: 0x3fd5555555555555)"),
        "let v1 = 0.3333333333333333"
    );
    assert_eq!(
        swift_expr("foo(Double(bitPattern: UInt64(0x3ff0000000000000)), 1)"),
        "foo(1.0, 1)"
    );
    assert_eq!(
        swift_expr("return Double(bitPattern: 0xbfe0000000000000)"),
        "return -0.5"
    );
    assert_eq!(
        swift_expr(
            "Double(bitPattern: 0x3ff0000000000000) + Double(bitPattern: 0x3fc0000000000000)"
        ),
        "1.0 + 0.125"
    );
    assert_eq!(
        swift_decl("double v1 = Double(bitPattern: 0x3fd5555555555555);"),
        "let v1: Double = 0.3333333333333333"
    );
    assert_eq!(
        swift_decl("float v1 = Float(bitPattern: 0x3f000000);"),
        "let v1: Float = Float(0.5)"
    );
}

#[test]
fn non_finite_and_unknown_bit_patterns_stay_visible() {
    for text in [
        // Infinite and NaN bit patterns are not decimal literals.
        "Double(bitPattern: 0x7ff0000000000000)",
        "Double(bitPattern: 0xfff0000000000000)",
        "Double(bitPattern: 0x7ff8000000000000)",
        "Float(bitPattern: 0x7f800000)",
        "Float(bitPattern: 0x7fc00000)",
        // Too wide for Float, or for UInt64.
        "Float(bitPattern: 0x1ff000000)",
        "Double(bitPattern: 0x10000000000000000)",
        // Not a literal, or not a bitPattern constructor, or Float80.
        "Double(bitPattern: mask)",
        "Double(bitPattern: UInt64(x))",
        "Double(0x3ff0000000000000)",
        "UInt64(0x3ff0000000000000)",
        "Float80(bitPattern: 0x3fff8000000000000000)",
        "Double(bitPattern: 0x3ff0000000000000, 1)",
    ] {
        assert_eq!(swift_expr(text), text, "input {text}");
    }
}

#[test]
fn zero_offsets_on_simple_chains_collapse() {
    assert_eq!(swift_expr("(self + 0)"), "self");
    assert_eq!(swift_expr("(self - 0)"), "self");
    assert_eq!(swift_expr("(self + 0x0)"), "self");
    assert_eq!(swift_expr("(self + 0UL)"), "self");
    assert_eq!(swift_expr("(self.field + 0)"), "self.field");
    assert_eq!(swift_expr("(v1->field - 0)"), "v1->field");
    assert_eq!(swift_expr("(self + 0).field"), "self.field");
    assert_eq!(swift_expr("1 + (self + 0)"), "1 + self");
    assert_eq!(swift_expr("*(uint64_t*)(self + 0)"), "self.pointee");
    assert_eq!(swift_expr("(int64_t)(self + 0)"), "Int64(self)");
    assert_eq!(swift_expr("(int64_t)(self + 0).field"), "Int64(self.field)");
    assert_eq!(
        swift_expr("(int64_t)(self.field - 0x0)"),
        "Int64(self.field)"
    );
    // Non-zero offsets, float zero and compound bases stay as written.
    assert_eq!(swift_expr("(self + 0x8)"), "(self + 0x8)");
    assert_eq!(swift_expr("(self + 0.0)"), "(self + 0.0)");
    assert_eq!(swift_expr("(self + 1)"), "(self + 1)");
    assert_eq!(swift_expr("(self + 0 + 1)"), "(self + 0 + 1)");
    assert_eq!(swift_expr("(foo() + 0)"), "(foo() + 0)");
    assert_eq!(swift_expr("(self[0] + 0)"), "(self[0] + 0)");
    assert_eq!(swift_expr("(0 + self)"), "(0 + self)");
    assert_eq!(
        swift_expr("*(uint64_t*)(self + 0x8)"),
        "(self + 0x8).pointee"
    );
}

#[test]
fn dereference_of_address_cancels() {
    assert_eq!(swift_expr("*&v1"), "v1");
    assert_eq!(swift_expr("return *&v1"), "return v1");
    assert_eq!(swift_expr("*&self.field"), "self.field");
    assert_eq!(swift_expr("*&v1->field"), "v1->field");
    assert_eq!(swift_expr("*&arr[i]"), "arr[i]");
    assert_eq!(swift_expr("foo(*&arr[i], 1)"), "foo(arr[i], 1)");
    assert_eq!(swift_expr("x * *&y"), "x * y");
    assert_eq!(swift_expr("*&v1 + 4"), "v1 + 4");
    // Multiplication by an address and bare address-of stay.
    assert_eq!(swift_expr("a * &b"), "a * &b");
    assert_eq!(swift_expr("&v1"), "&v1");
    assert_eq!(swift_expr("*&(v1)"), "*&(v1)");
    // The typed pointer dereference keeps the address form.
    assert_eq!(
        swift_expr("*(uint64_t*)&someSymbol"),
        "(&someSymbol).pointee"
    );
}

#[test]
fn bare_hex_ternary_branches_are_not_claimed_floating_point() {
    // Regression: raw 64-bit integer constants in a ternary without a
    // floating-point constructor or lane label (an inline-string tag word
    // plus payload word) must stay hex, not become nonsense doubles: the
    // bits decode to huge/subnormal f64 values.
    for text in [
        "v113 ? 0xa900000000000089 : UInt64(v112 ? 0xa9000000000000b0 : 0xaf878ee791a2e9a8)",
        "(v113 ? 0xb9e49aaee5aa87e8 : UInt64(v112 ? 0xa7e78d90e5898ce6 : 0x94e7bfbde4898ce6))",
        "v113 ? 0xa900000000000089 : 0xb9e49aaee5aa87e8",
        "self.isHovered != 0 ? 0x3ff11eb851eb851f : 0x3ff0000000000000",
        "(self.isHovered != 0) ? 0x3ff11eb851eb851f : 0x3ff0000000000000",
        "v2.pointee == 1 ? 0x3ff051eb851eb852 : 0x3feeb851eb851eb8",
        "cond ? 0xbfe0000000000000 : 0x3fc1eb851eb851ec",
        "cond ? 0x7ff0000000000000 : 0x3ff0000000000000",
        "cond ? 0x3f800000 : 0x3ff0000000000000",
        "foo(cond ? 0x3ff0000000000000 : 0x3fc0000000000000, 1)",
    ] {
        assert_eq!(swift_expr(text), text, "input {text}");
    }
    assert_eq!(
        swift_decl("double v4 = (cond) ? 0x3ff11eb851eb851f : 0x3ff0000000000000;"),
        "let v4: Double = (cond) ? 0x3ff11eb851eb851f : 0x3ff0000000000000"
    );
    // `a ?? b` and a lone wide literal stay as written too.
    assert_eq!(swift_expr("a ?? b"), "a ?? b");
    assert_eq!(swift_expr("0x3ff0000000000000"), "0x3ff0000000000000");
    assert_eq!(
        swift_expr("foo(0x3ff0000000000000, 0x3fc0000000000000)"),
        "foo(0x3ff0000000000000, 0x3fc0000000000000)"
    );
}

#[test]
fn lane_wrapped_hex_ternaries_convert_through_bit_pattern_constructors() {
    // The source layer wraps a lane-labelled conditional as
    // `Double(bitPattern: a) ? ...` / `Double(bitPattern: 0x...)` pairs;
    // each wrapped branch then converts here, leaving the condition and
    // layout as printed.
    assert_eq!(
        swift_expr(
            "Self.animateIconScale(Double(bitPattern: 0x3ff0000000000000), Double(bitPattern: 0x3fc1eb851eb851ec))"
        ),
        "Self.animateIconScale(1.0, 0.14)"
    );
    assert_eq!(
        swift_expr(
            "Double(bitPattern: 0x3ff11eb851eb851f) != 0 ? Double(bitPattern: 0x3ff11eb851eb851f) : Double(bitPattern: 0x3ff0000000000000)"
        ),
        "1.07 != 0 ? 1.07 : 1.0"
    );
    assert_eq!(
        swift_expr(
            "v4 != 0 ? Double(bitPattern: 0x3ff0000000000000) : Double(bitPattern: 0x3fc1eb851eb851ec)"
        ),
        "v4 != 0 ? 1.0 : 0.14"
    );
    assert_eq!(
        swift_expr(
            "Self.animateIconScale(v4 != 0 ? Double(bitPattern: 0x3ff0000000000000) : Double(bitPattern: 0x3fc1eb851eb851ec), Double(bitPattern: 0xbff0000000000000))"
        ),
        "Self.animateIconScale(v4 != 0 ? 1.0 : 0.14, -1.0)"
    );
}

#[test]
fn generic_angle_groups_stay_with_cast_operand() {
    assert_eq!(
        swift_expr("(uint64_t)Array<Array<FixtureApp.Item>>.self"),
        "UInt64(Array<Array<FixtureApp.Item>>.self)"
    );
    assert_eq!(
        swift_expr("(uint64_t)Set<String>.self"),
        "UInt64(Set<String>.self)"
    );
    assert_eq!(
        swift_expr("(uint64_t)Dictionary<String, Array<FixtureApp.Item>>.self"),
        "UInt64(Dictionary<String, Array<FixtureApp.Item>>.self)"
    );
    assert_eq!(
        swift_expr("(int64_t)Array<Int>.self"),
        "Int64(Array<Int>.self)"
    );
    assert_eq!(
        swift_expr("(uint64_t)Array<Int>.witnessTable()"),
        "UInt64(Array<Int>.witnessTable())"
    );
    assert_eq!(
        swift_expr("(uint64_t)FixtureApp.Holder<FixtureApp.Thing>.self"),
        "UInt64(FixtureApp.Holder<FixtureApp.Thing>.self)"
    );
    assert_eq!(
        swift_expr("(uint64_t)Array<Array<Array<Int>>>.self"),
        "UInt64(Array<Array<Array<Int>>>.self)"
    );
    assert_eq!(
        swift_expr("(uint64_t)Array<(FixtureApp.Item) -> ()>.self"),
        "UInt64(Array<(FixtureApp.Item) -> ()>.self)"
    );
    assert_eq!(
        swift_expr("(uint64_t)Array<Int>.self == x"),
        "UInt64(Array<Int>.self) == x"
    );
    // Already-split text is not altered further here.
    assert_eq!(
        swift_expr("UInt64(Array)<Array<FixtureApp.Item>>.self"),
        "UInt64(Array)<Array<FixtureApp.Item>>.self"
    );
    // An unclosed generic after a scalar cast is left as printed rather
    // than split at `<`.
    assert_eq!(
        swift_expr("(uint64_t)Array<Array<FixtureApp.Item>"),
        "(uint64_t)Array<Array<FixtureApp.Item>"
    );
}

#[test]
fn comparisons_and_arrows_are_not_generic_arguments() {
    assert_eq!(swift_expr("(uint64_t)a < b"), "UInt64(a) < b");
    assert_eq!(swift_expr("(uint64_t)A < B"), "UInt64(A) < B");
    assert_eq!(swift_expr("(uint64_t)A < B > C"), "UInt64(A) < B > C");
    assert_eq!(swift_expr("(uint64_t)a<B>"), "UInt64(a)<B>");
    assert_eq!(
        swift_expr("(uint64_t)FixtureApp.Holder->value"),
        "UInt64(FixtureApp.Holder->value)"
    );
    assert_eq!(swift_expr("a < b"), "a < b");
    assert_eq!(
        swift_expr("(uint64_t)Array<Int>.self < x"),
        "UInt64(Array<Int>.self) < x"
    );
    // A dereference-cast operand with an unclosed generic is not split.
    assert_eq!(swift_expr("*(uint64_t*)Array<Int"), "*(uint64_t*)Array<Int");
}

#[test]
fn wide_integer_cast_of_dereference_is_pointee() {
    // The emitter's 128-bit xmm-pair result: `(uint128_t)*v11`.
    assert_eq!(swift_expr("(uint128_t)*v11"), "v11.pointee");
    assert_eq!(swift_expr("(int128_t)*v11"), "v11.pointee");
    assert_eq!(swift_expr("(uint128_t)*self.field"), "self.field.pointee");
    assert_eq!(swift_expr("(uint128_t)*arr[i]"), "arr[i].pointee");
    assert_eq!(swift_expr("(uint128_t)*foo()"), "foo().pointee");
    assert_eq!(swift_expr("(uint128_t)*(a + 8)"), "(a + 8).pointee");
    assert_eq!(swift_expr("(uint128_t)*(v11)"), "v11.pointee");
    assert_eq!(
        swift_expr("(uint128_t)*&someSymbol"),
        "(&someSymbol).pointee"
    );
    // A pointer-cast operand takes the existing deref-cast path: the
    // 128-bit cast wraps the `UInt64` dereference.
    assert_eq!(
        swift_expr("(uint128_t)*(uint64_t*)v13"),
        "UInt128(v13.pointee)"
    );
    // Inside expressions, declarations and call arguments with spacing.
    assert_eq!(
        swift_expr("foo(a, (uint128_t)*v11, b)"),
        "foo(a, v11.pointee, b)"
    );
    assert_eq!(swift_expr("x ^ (uint128_t)*v11"), "x ^ v11.pointee");
    assert_eq!(
        swift_decl("uint128_t v14 = (uint128_t)*v11;"),
        "let v14: UInt128 = v11.pointee"
    );
    assert_eq!(
        swift_expr("__aarch64_float_bits64_subtract__v0(src1=v1, src2=(uint128_t)*v2)"),
        "__aarch64_float_bits64_subtract__v0(src1=v1, src2=v2.pointee)"
    );
    assert_eq!(swift_expr("(uint128_t)*v11 + 1"), "v11.pointee + 1");
    // Not a dereference: a cast of a plain value keeps its constructor.
    assert_eq!(swift_expr("(uint128_t)v11"), "UInt128(v11)");
    assert_eq!(swift_expr("(uint128_t)0x10"), "UInt128(0x10)");
    assert_eq!(
        swift_expr("(uint128_t)x * (uint128_t)*y"),
        "UInt128(x) * y.pointee"
    );
    // Narrower casts keep the rewrite pass's existing spelling: a scalar
    // cast whose operand is a bare pointer dereference `*x` was not
    // rewritten before (only `*(T*)` pointer-cast operands were), so it
    // passes through here and the source layer's later dereference pass
    // spells the `*`.
    assert_eq!(swift_expr("(uint64_t)*v11"), "(uint64_t)*v11");
    assert_eq!(swift_expr("(uint32_t)*v11"), "(uint32_t)*v11");
    assert_eq!(swift_expr("(uint8_t)*v11"), "(uint8_t)*v11");
    assert_eq!(swift_expr("(int64_t)*v11"), "(int64_t)*v11");
    assert_eq!(swift_expr("(int32_t)*v11"), "(int32_t)*v11");
    assert_eq!(swift_expr("(int16_t)*v11"), "(int16_t)*v11");
    assert_eq!(swift_expr("(uint16_t)*v11"), "(uint16_t)*v11");
    assert_eq!(swift_expr("(int8_t)*v11"), "(int8_t)*v11");
    assert_eq!(swift_expr("(uintptr_t)*v11"), "(uintptr_t)*v11");
    assert_eq!(swift_expr("(intptr_t)*v11"), "(intptr_t)*v11");
    assert_eq!(swift_expr("(size_t)*v11"), "(size_t)*v11");
    assert_eq!(swift_expr("(unsigned __int128)*v11"), "v11.pointee");
    assert_eq!(swift_expr("(int128_t)*v11"), "v11.pointee");
    // A pointer-cast dereference is untouched by this rule.
    assert_eq!(swift_expr("*(uint128_t*)v11"), "v11.pointee");
    // A binary operator before the cast is not an operand end: the cast of
    // the dereference still rewrites after it.
    assert_eq!(swift_expr("x * (uint128_t)*v11"), "x * v11.pointee");
    assert_eq!(swift_expr("a ? (uint128_t)*v11 : b"), "a ? v11.pointee : b");
    assert_eq!(swift_expr("-(uint128_t)*v11"), "-v11.pointee");
    // A cast directly after an operand is not a cast (`f (T)x`).
    assert_eq!(swift_expr("f (uint128_t)*v11"), "f (uint128_t)*v11");
}

#[test]
fn nested_uint128_constructor_is_left_as_written() {
    // `UInt128(UInt64(x))` truncates then widens: not identity for a
    // negative or garbage upper half, so it stays visible.
    assert_eq!(swift_expr("UInt128(UInt64(v9))"), "UInt128(UInt64(v9))");
    assert_eq!(
        swift_expr("UInt128(UInt64(v14 != 0 ? 0x4048000000000000 : 0x4008000000000000))"),
        "UInt128(UInt64(v14 != 0 ? 0x4048000000000000 : 0x4008000000000000))"
    );
    // The scrollWheel arm with the 128-bit load and a pointer-index offset.
    assert_eq!(
        swift_expr("UInt128((UInt64(UInt8(v12 == 0)) * 8 + 0x100046d60).pointee)"),
        "UInt128((UInt64(UInt8(v12 == 0)) * 8 + 0x100046d60).pointee)"
    );
}
