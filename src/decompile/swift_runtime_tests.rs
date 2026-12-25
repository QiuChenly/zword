//! Tests of `decompile::swift_runtime`.
//!
//! Every Swift stdlib/Foundation mangling here is a public language symbol
//! (String, Dictionary, Array, JSONEncoder, Data, ...) or a self-made
//! `FixtureApp` type; no application-specific symbol, path or address is
//! used. Expected demanglings were cross-checked with the system
//! `swift-demangle`; the crate's own expectations are what the tests
//! assert.

use super::swift_runtime::{
    EmptyCollectionKind, ReceiverKind, RuntimeRole, SwiftCallKind, implicit_runtime_reason,
    is_implicit_swift_runtime, rewrite_empty_collection_operands, runtime_evidence, runtime_role,
    swift_call_name, swift_empty_collection,
};

fn call(name: &str) -> super::swift_runtime::SwiftCallName {
    swift_call_name(name).unwrap_or_else(|| panic!("expected a Swift call name for {name}"))
}

#[test]
fn exact_runtime_symbols_are_classified_by_role() {
    let cases: &[(&str, RuntimeRole, bool, bool)] = &[
        (
            "swift_bridgeObjectRetain",
            RuntimeRole::ImplicitRetain,
            true,
            true,
        ),
        (
            "swift_bridgeObjectRelease",
            RuntimeRole::ImplicitRelease,
            true,
            false,
        ),
        (
            "swift_bridgeObjectRetain_n",
            RuntimeRole::ImplicitRetain,
            true,
            true,
        ),
        (
            "swift_bridgeObjectRelease_n",
            RuntimeRole::ImplicitRelease,
            true,
            false,
        ),
        ("swift_retain", RuntimeRole::ImplicitRetain, true, true),
        ("swift_release", RuntimeRole::ImplicitRelease, true, false),
        ("swift_retain_n", RuntimeRole::ImplicitRetain, true, true),
        ("swift_release_n", RuntimeRole::ImplicitRelease, true, false),
        ("swift_beginAccess", RuntimeRole::AccessGuard, true, true),
        ("swift_endAccess", RuntimeRole::AccessGuard, true, false),
        (
            "swift_isUniquelyReferenced_nonNull_native",
            RuntimeRole::UniqueCheck,
            true,
            true,
        ),
        ("swift_allocObject", RuntimeRole::Allocation, true, true),
        ("swift_deallocObject", RuntimeRole::Deinit, true, false),
        (
            "swift_unknownObjectWeakInit",
            RuntimeRole::Allocation,
            true,
            true,
        ),
        (
            "swift_unknownObjectWeakDestroy",
            RuntimeRole::Deinit,
            true,
            false,
        ),
        (
            "swift_unknownObjectWeakLoadStrong",
            RuntimeRole::Other,
            true,
            true,
        ),
        ("swift_weakInit", RuntimeRole::Allocation, true, true),
        ("swift_weakDestroy", RuntimeRole::Deinit, true, false),
        ("swift_weakLoadStrong", RuntimeRole::Other, true, true),
        (
            "swift_initStaticObject",
            RuntimeRole::Allocation,
            true,
            true,
        ),
        ("swift_once", RuntimeRole::Other, true, false),
        ("swift_getObjectType", RuntimeRole::Other, true, true),
        (
            "swift_getInitializedObjCClass",
            RuntimeRole::Other,
            true,
            true,
        ),
        ("__trap", RuntimeRole::Trap, false, false),
        ("swift_unexpectedError", RuntimeRole::Trap, false, false),
        ("swift_errorInMain", RuntimeRole::Other, true, false),
        ("swift_willThrow", RuntimeRole::Other, true, false),
        ("swift_allocError", RuntimeRole::Allocation, true, true),
        (
            "__swift_instantiateConcreteTypeFromMangledName",
            RuntimeRole::Other,
            true,
            true,
        ),
        ("swift_allocBox", RuntimeRole::Allocation, true, true),
        ("swift_projectBox", RuntimeRole::Other, true, true),
        ("swift_checkMetadataState", RuntimeRole::Other, true, true),
        ("swift_dynamicCast", RuntimeRole::Other, true, true),
        (
            "__swift_destroy_boxed_opaque_existential_0",
            RuntimeRole::Deinit,
            true,
            false,
        ),
        (
            "__swift_destroy_boxed_opaque_existential_1",
            RuntimeRole::Deinit,
            true,
            false,
        ),
        (
            "__swift_project_boxed_opaque_existential_0",
            RuntimeRole::Other,
            true,
            true,
        ),
        (
            "__swift_project_boxed_opaque_existential_1",
            RuntimeRole::Other,
            true,
            true,
        ),
        ("objc_retain", RuntimeRole::ImplicitRetain, true, true),
        ("objc_release", RuntimeRole::ImplicitRelease, true, false),
        ("objc_autoreleasePoolPush", RuntimeRole::Other, false, true),
        ("objc_autoreleasePoolPop", RuntimeRole::Other, false, false),
    ];
    for (symbol, role, implicit, result) in cases {
        let evidence = runtime_evidence(symbol)
            .unwrap_or_else(|| panic!("missing runtime classification for {symbol}"));
        assert_eq!(evidence.symbol, *symbol, "{symbol}");
        assert_eq!(evidence.role, *role, "{symbol}");
        assert_eq!(evidence.implicit, *implicit, "{symbol}");
        assert_eq!(evidence.result_visible, *result, "{symbol}");
        assert!(!evidence.reason.is_empty(), "{symbol}");
        assert!(!evidence.evidence.is_empty(), "{symbol}");
        assert_eq!(runtime_role(symbol), Some(*role), "{symbol}");
        assert_eq!(is_implicit_swift_runtime(symbol), *implicit, "{symbol}");
        assert!(implicit_runtime_reason(symbol).is_some(), "{symbol}");
    }
}

#[test]
fn macho_table_spellings_and_call_operands_normalize_to_the_same_symbol() {
    let plain = runtime_evidence("swift_retain").unwrap();
    for written in [
        "_swift_retain",
        "swift_retain(v2)",
        "&swift_retain;",
        "swift_retain@1",
    ] {
        let evidence = runtime_evidence(written)
            .unwrap_or_else(|| panic!("expected runtime evidence for {written}"));
        assert_eq!(evidence.symbol, "swift_retain", "{written}");
        assert_eq!(evidence.role, plain.role, "{written}");
        assert_eq!(evidence.evidence, plain.evidence, "{written}");
    }
    assert_eq!(
        runtime_evidence("___trap").map(|evidence| evidence.symbol),
        Some("__trap")
    );
    assert_eq!(
        runtime_evidence("___swift_instantiateConcreteTypeFromMangledName")
            .map(|evidence| evidence.symbol),
        Some("__swift_instantiateConcreteTypeFromMangledName")
    );
    assert_eq!(
        runtime_evidence("_swift_stdlib_reportUnimplementedInitializer")
            .map(|evidence| evidence.symbol),
        Some("_swift_stdlib_reportUnimplementedInitializer")
    );
    assert_eq!(
        runtime_evidence("__swift_stdlib_reportUnimplementedInitializer")
            .map(|evidence| evidence.symbol),
        Some("_swift_stdlib_reportUnimplementedInitializer")
    );
    assert_eq!(
        runtime_evidence("___swift_destroy_boxed_opaque_existential_0")
            .map(|evidence| evidence.symbol),
        Some("__swift_destroy_boxed_opaque_existential_0")
    );
    assert_eq!(
        runtime_evidence("___swift_project_boxed_opaque_existential_1")
            .map(|evidence| evidence.symbol),
        Some("__swift_project_boxed_opaque_existential_1")
    );
}

#[test]
fn empty_collection_singletons_are_classified() {
    for (written, kind) in [
        ("_swiftEmptyArrayStorage", EmptyCollectionKind::Array),
        ("__swiftEmptyArrayStorage", EmptyCollectionKind::Array),
        ("swiftEmptyArrayStorage", EmptyCollectionKind::Array),
        ("_swiftEmptySetSingleton", EmptyCollectionKind::Set),
        ("__swiftEmptySetSingleton", EmptyCollectionKind::Set),
        (
            "_swiftEmptyDictionarySingleton",
            EmptyCollectionKind::Dictionary,
        ),
        ("&_swiftEmptyArrayStorage", EmptyCollectionKind::Array),
        (
            "(uint64_t)&_swiftEmptyArrayStorage",
            EmptyCollectionKind::Array,
        ),
        (
            "((uint64_t)&_swiftEmptySetSingleton)",
            EmptyCollectionKind::Set,
        ),
        (
            "(uint64_t)&_swiftEmptyDictionarySingleton",
            EmptyCollectionKind::Dictionary,
        ),
        ("(&_swiftEmptyArrayStorage)", EmptyCollectionKind::Array),
    ] {
        assert_eq!(swift_empty_collection(written), Some(kind), "{written}");
        let evidence =
            runtime_evidence(written).unwrap_or_else(|| panic!("missing singleton {written}"));
        assert_eq!(evidence.role, RuntimeRole::Other, "{written}");
        assert!(evidence.implicit, "{written}");
        assert_eq!(evidence.symbol, kind.symbol(), "{written}");
        // A data singleton is not a callable name.
        assert!(swift_call_name(written).is_none(), "{written}");
    }
    for (kind, literal) in [
        (EmptyCollectionKind::Array, "[]"),
        (EmptyCollectionKind::Set, "Set()"),
        (EmptyCollectionKind::Dictionary, "[:]"),
    ] {
        assert_eq!(kind.literal(), literal);
    }
    assert!(swift_empty_collection("_swiftEmptySomething").is_none());
    assert_eq!(
        rewrite_empty_collection_operands("dictionaryLiteral(&_swiftEmptyArrayStorage)"),
        "dictionaryLiteral([])"
    );
    assert_eq!(
        rewrite_empty_collection_operands("v15 = (uint64_t)&_swiftEmptySetSingleton;"),
        "v15 = Set();"
    );
    assert_eq!(
        rewrite_empty_collection_operands("v11 = (uint64_t)&_swiftEmptyArrayStorage;"),
        "v11 = [];"
    );
    assert_eq!(
        rewrite_empty_collection_operands("let x = ((uint64_t)&_swiftEmptyDictionarySingleton)"),
        "let x = ([:])"
    );
    assert_eq!(
        rewrite_empty_collection_operands("\"&_swiftEmptyArrayStorage\""),
        "\"&_swiftEmptyArrayStorage\""
    );
    assert_eq!(
        rewrite_empty_collection_operands(
            "foo_swiftEmptyArrayStorage + &_swiftEmptyArrayStorage + 8"
        ),
        "foo_swiftEmptyArrayStorage + &_swiftEmptyArrayStorage + 8"
    );
    assert_eq!(
        rewrite_empty_collection_operands("if v15 == (&_swiftEmptyArrayStorage) { }"),
        "if v15 == ([]) { }"
    );
}

#[test]
fn unknown_names_are_not_classified_as_runtime() {
    for name in [
        "swift_foo",
        "swift_retained",
        "swift_retain_extra",
        "my_swift_retain",
        "swift_bridgeObject",
        "objc_msgSend",
        "objc_allocWithZone",
        "_swift_unknown",
        "",
        "   ",
    ] {
        assert!(runtime_role(name).is_none(), "{name}");
        assert!(!is_implicit_swift_runtime(name), "{name}");
        assert!(runtime_evidence(name).is_none(), "{name}");
    }
}

#[test]
fn runtime_call_names_are_readable_intrinsics() {
    let alloc = call("swift_allocObject");
    assert_eq!(alloc.receiver_kind, ReceiverKind::SwiftRuntime);
    assert_eq!(alloc.path, "Swift.allocObject");
    assert_eq!(alloc.call_display, "Swift.allocObject");
    assert_eq!(alloc.kind, SwiftCallKind::RuntimeIntrinsic);
    assert!(alloc.evidence.contains("swift_allocObject"));

    let weak = call("swift_unknownObjectWeakInit");
    assert_eq!(weak.path, "Swift.unknownObjectWeakInit");

    let instantiate = call("__swift_instantiateConcreteTypeFromMangledName");
    assert_eq!(
        instantiate.path,
        "Swift.instantiateConcreteTypeFromMangledName"
    );

    let report = call("_swift_stdlib_reportUnimplementedInitializer");
    assert_eq!(report.receiver_kind, ReceiverKind::SwiftRuntime);
    assert_eq!(report.path, "Swift.stdlib_reportUnimplementedInitializer");

    let trap = call("__trap");
    assert_eq!(trap.receiver_kind, ReceiverKind::SwiftRuntime);
    assert_eq!(trap.call_display, "fatalError()");
    assert_eq!(trap.path, "Swift.fatalError");
}

#[test]
fn raw_stdlib_methods_decode_with_labels_and_receiver() {
    let has_prefix = call("_$sSS9hasPrefixySbSSF");
    assert_eq!(has_prefix.receiver_kind, ReceiverKind::Instance);
    assert_eq!(has_prefix.module, "Swift");
    assert_eq!(has_prefix.owner.as_deref(), Some("String"));
    assert_eq!(has_prefix.member, "hasPrefix");
    assert_eq!(has_prefix.path, "String.hasPrefix");
    assert_eq!(has_prefix.call_display, "String.hasPrefix(_:)");
    assert_eq!(has_prefix.labels, vec!["_"]);
    assert_eq!(has_prefix.kind, SwiftCallKind::Method);
    assert!(!has_prefix.is_static);
    assert!(
        has_prefix
            .evidence
            .contains("Swift.String.hasPrefix(Swift.String) -> Swift.Bool")
    );

    let count = call("_$sSS5countSivg");
    assert_eq!(count.receiver_kind, ReceiverKind::Instance);
    assert_eq!(count.path, "String.count");
    assert_eq!(count.call_display, "String.count");
    assert!(count.labels.is_empty());
    assert_eq!(count.kind, SwiftCallKind::PropertyGetter);
    assert_eq!(count.owner.as_deref(), Some("String"));

    let lowercase = call("_$sSS10lowercasedSSyF");
    assert_eq!(lowercase.path, "String.lowercased");
    assert_eq!(lowercase.call_display, "String.lowercased()");
    assert!(lowercase.labels.is_empty());

    let append = call("_$sSS6appendyySSF");
    assert_eq!(append.call_display, "String.append(_:)");
    assert_eq!(append.labels, vec!["_"]);
}

#[test]
fn dispatch_extension_method_with_closure_parameter_decodes() {
    // `parse_function_name` in the name layer declines this parameter list
    // (`execute: @convention(block) () -> ()`); the module's lighter parser
    // extracts the path and labels from the demangled text the same way.
    let raw = "_$sSo17OS_dispatch_queueC8DispatchE10asyncAfter8deadline3qos5flags7executeyAC0D4TimeV_AC0D3QoSVAC0D13WorkItemFlagsVyyXBtF";
    for written in [
        raw,
        "_sSo17OS_dispatch_queueC8DispatchE10asyncAfter8deadline3qos5flags7executeyAC0D4TimeV_AC0D3QoSVAC0D13WorkItemFlagsVyyXBtF",
    ] {
        let async_after = call(written);
        assert_eq!(async_after.receiver_kind, ReceiverKind::Instance);
        assert_eq!(async_after.module, "__C");
        assert_eq!(async_after.extension_module.as_deref(), Some("Dispatch"));
        assert_eq!(async_after.owner.as_deref(), Some("OS_dispatch_queue"));
        assert_eq!(async_after.path, "OS_dispatch_queue.asyncAfter");
        assert_eq!(
            async_after.call_display,
            "OS_dispatch_queue.asyncAfter(deadline:qos:flags:execute:)"
        );
        assert_eq!(
            async_after.labels,
            vec!["deadline", "qos", "flags", "execute"]
        );
        assert_eq!(async_after.kind, SwiftCallKind::Method);
    }

    let main = call("_$sSo17OS_dispatch_queueC8DispatchE4mainABvgZ");
    assert_eq!(main.kind, SwiftCallKind::PropertyGetter);
    assert_eq!(main.receiver_kind, ReceiverKind::Static);
    assert!(main.is_static);
    assert_eq!(main.path, "OS_dispatch_queue.main");
    assert_eq!(main.call_display, "OS_dispatch_queue.main");
    assert!(main.labels.is_empty());
    assert_eq!(main.extension_module.as_deref(), Some("Dispatch"));
}

#[test]
fn static_operator_dispatch_thunk_keeps_operator_name_and_labels() {
    let equal = call("_$sSQ2eeoiySbx_xtFZTj");
    assert_eq!(equal.kind, SwiftCallKind::Thunk);
    assert!(equal.is_thunk);
    assert_eq!(equal.receiver_kind, ReceiverKind::Static);
    assert!(equal.is_static);
    assert_eq!(equal.owner.as_deref(), Some("Equatable"));
    assert_eq!(equal.path, "Equatable.== infix");
    assert_eq!(equal.call_display, "Equatable.== infix(_:_:)");
    assert_eq!(equal.labels, vec!["_", "_"]);
}

#[test]
fn raw_initializers_and_static_methods() {
    let dictionary = call("_$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfC");
    assert_eq!(dictionary.receiver_kind, ReceiverKind::Static);
    assert_eq!(dictionary.kind, SwiftCallKind::Initializer);
    assert!(dictionary.is_static);
    assert_eq!(dictionary.owner.as_deref(), Some("Dictionary"));
    assert_eq!(dictionary.member, "init");
    assert_eq!(dictionary.path, "Dictionary.init");
    assert_eq!(
        dictionary.call_display,
        "Dictionary.init(dictionaryLiteral:)"
    );
    assert_eq!(dictionary.labels, vec!["dictionaryLiteral"]);

    let from_substring = call("_$sSS14_fromSubstringySSSshFZ");
    assert_eq!(from_substring.receiver_kind, ReceiverKind::Static);
    assert!(from_substring.is_static);
    assert_eq!(from_substring.path, "String._fromSubstring");
    assert_eq!(from_substring.call_display, "String._fromSubstring(_:)");
    assert_eq!(from_substring.labels, vec!["_"]);

    let resize = call("_$ss11_SetStorageC6resize8original8capacity4moveAByxGs05__RawaB0C_SiSbtFZ");
    assert_eq!(resize.receiver_kind, ReceiverKind::Static);
    assert_eq!(resize.owner.as_deref(), Some("_SetStorage"));
    assert_eq!(resize.path, "_SetStorage.resize");
    assert_eq!(
        resize.call_display,
        "_SetStorage.resize(original:capacity:move:)"
    );
    assert_eq!(resize.labels, vec!["original", "capacity", "move"]);
}

#[test]
fn extensions_record_their_module() {
    let bridge = call("_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF");
    assert_eq!(bridge.receiver_kind, ReceiverKind::Instance);
    assert_eq!(bridge.module, "Swift");
    assert_eq!(bridge.extension_module.as_deref(), Some("Foundation"));
    assert_eq!(bridge.path, "String._bridgeToObjectiveC");
    assert_eq!(bridge.call_display, "String._bridgeToObjectiveC()");
    assert!(bridge.labels.is_empty());
    assert!(bridge.evidence.contains("(extension in Foundation)"));

    let double = call("_$sSd10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF");
    assert_eq!(double.owner.as_deref(), Some("Double"));
    assert_eq!(double.call_display, "Double._bridgeToObjectiveC()");
    assert_eq!(double.extension_module.as_deref(), Some("Foundation"));

    let drop_first = call("_$sSlsE9dropFirsty11SubSequenceQzSiF");
    assert_eq!(drop_first.receiver_kind, ReceiverKind::Instance);
    assert_eq!(drop_first.module, "Swift");
    assert_eq!(drop_first.extension_module.as_deref(), Some("Swift"));
    assert_eq!(drop_first.owner.as_deref(), Some("Collection"));
    assert_eq!(drop_first.path, "Collection.dropFirst");
    assert_eq!(drop_first.call_display, "Collection.dropFirst(_:)");
    assert_eq!(drop_first.labels, vec!["_"]);

    let static_bridge =
        call("_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ");
    assert_eq!(static_bridge.receiver_kind, ReceiverKind::Static);
    assert!(static_bridge.is_static);
    assert_eq!(
        static_bridge.path,
        "String._unconditionallyBridgeFromObjectiveC"
    );
    assert_eq!(
        static_bridge.call_display,
        "String._unconditionallyBridgeFromObjectiveC(_:)"
    );
    assert_eq!(
        static_bridge.extension_module.as_deref(),
        Some("Foundation")
    );
}

#[test]
fn foundation_methods_and_dispatch_thunks() {
    let write = call("_$s10Foundation4DataV5write2to7optionsyAA3URLV_So20NSDataWritingOptionsVtKF");
    assert_eq!(write.receiver_kind, ReceiverKind::Instance);
    assert_eq!(write.module, "Foundation");
    assert_eq!(write.owner.as_deref(), Some("Data"));
    assert_eq!(write.path, "Data.write");
    assert_eq!(write.call_display, "Data.write(to:options:)");
    assert_eq!(write.labels, vec!["to", "options"]);

    let encode = call("_$s10Foundation11JSONEncoderC6encodeyAA4DataVxKSERzlFTj");
    assert_eq!(encode.receiver_kind, ReceiverKind::Instance);
    assert_eq!(encode.kind, SwiftCallKind::Thunk);
    assert!(encode.is_thunk);
    assert_eq!(encode.path, "JSONEncoder.encode");
    assert_eq!(encode.call_display, "JSONEncoder.encode(_:)");
    assert_eq!(encode.labels, vec!["_"]);

    let decode = call("_$s10Foundation11JSONDecoderC6decode_4fromxxm_AA4DataVtKSeRzlFTj");
    assert_eq!(decode.kind, SwiftCallKind::Thunk);
    assert_eq!(decode.path, "JSONDecoder.decode");
    assert_eq!(decode.call_display, "JSONDecoder.decode(_:from:)");
    assert_eq!(decode.labels, vec!["_", "from"]);
}

#[test]
fn specialization_suffixes_use_the_complete_base_entity() {
    // Printed spelling of a raw symbol (`$` collapsed to `_`) with a `Tg5`
    // generic-specialization suffix.
    let drop_first = call("_sSlsE9dropFirsty11SubSequenceQzSiFSS_Tg5Tf4ng_n");
    assert_eq!(drop_first.receiver_kind, ReceiverKind::Instance);
    assert_eq!(drop_first.path, "Collection.dropFirst");
    assert_eq!(drop_first.call_display, "Collection.dropFirst(_:)");
    assert_eq!(drop_first.extension_module.as_deref(), Some("Swift"));
    assert!(drop_first.is_thunk);
    assert!(
        drop_first.evidence.contains("Tg5"),
        "{}",
        drop_first.evidence
    );

    let set_value =
        call("_$ss17_NativeDictionaryV8setValue_6forKey8isUniqueyq_n_xSbtFSS_SaySSGTg5");
    assert_eq!(set_value.receiver_kind, ReceiverKind::Instance);
    assert_eq!(set_value.owner.as_deref(), Some("_NativeDictionary"));
    assert_eq!(set_value.member, "setValue");
    assert_eq!(set_value.path, "_NativeDictionary.setValue");
    assert_eq!(
        set_value.call_display,
        "_NativeDictionary.setValue(_:forKey:isUnique:)"
    );
    assert_eq!(set_value.labels, vec!["_", "forKey", "isUnique"]);

    let consume = call(
        "_$ss12_ArrayBufferV20_consumeAndCreateNew14bufferIsUnique15minimumCapacity13growForAppendAByxGSb_SiSbtFSS_Tg5",
    );
    assert_eq!(consume.owner.as_deref(), Some("_ArrayBuffer"));
    assert_eq!(consume.member, "_consumeAndCreateNew");
    assert_eq!(
        consume.call_display,
        "_ArrayBuffer._consumeAndCreateNew(bufferIsUnique:minimumCapacity:growForAppend:)"
    );
    assert_eq!(
        consume.labels,
        vec!["bufferIsUnique", "minimumCapacity", "growForAppend"]
    );

    let find = call(
        "_$ss22__RawDictionaryStorageC4findys10_HashTableV6BucketV6bucket_Sb5foundtxSHRzlFSS_Tg5",
    );
    assert_eq!(find.owner.as_deref(), Some("__RawDictionaryStorage"));
    assert_eq!(find.path, "__RawDictionaryStorage.find");
    assert_eq!(find.call_display, "__RawDictionaryStorage.find(_:)");
    assert_eq!(find.labels, vec!["_"]);

    let remove = call("_$sSD8_VariantV11removeValue6forKeyq_Sgx_tFSS_SSTg5");
    assert_eq!(remove.owner.as_deref(), Some("Dictionary._Variant"));
    assert_eq!(remove.path, "Dictionary._Variant.removeValue");
    assert_eq!(
        remove.call_display,
        "Dictionary._Variant.removeValue(forKey:)"
    );
    assert_eq!(remove.labels, vec!["forKey"]);

    let literal = call("_$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfCSS_SaySSGTt0g5Tf4g_n");
    assert_eq!(literal.receiver_kind, ReceiverKind::Static);
    assert_eq!(literal.kind, SwiftCallKind::Initializer);
    assert_eq!(literal.path, "Dictionary.init");
    assert_eq!(literal.call_display, "Dictionary.init(dictionaryLiteral:)");
    assert_eq!(literal.labels, vec!["dictionaryLiteral"]);

    let pre = call(
        "_$ss22_ContiguousArrayBufferV19_uninitializedCount15minimumCapacityAByxGSi_SitcfCSS_Tt1g5",
    );
    assert_eq!(pre.receiver_kind, ReceiverKind::Static);
    assert_eq!(pre.kind, SwiftCallKind::Initializer);
    assert_eq!(pre.path, "_ContiguousArrayBuffer.init");
    assert_eq!(
        pre.call_display,
        "_ContiguousArrayBuffer.init(_uninitializedCount:minimumCapacity:)"
    );
    assert_eq!(pre.labels, vec!["_uninitializedCount", "minimumCapacity"]);

    let make_unique = call("_$sSa034_makeUniqueAndReserveCapacityIfNotB0yyFyXl_Ts5");
    assert_eq!(make_unique.owner.as_deref(), Some("Array"));
    assert_eq!(
        make_unique.path,
        "Array._makeUniqueAndReserveCapacityIfNotUnique"
    );
    assert_eq!(
        make_unique.call_display,
        "Array._makeUniqueAndReserveCapacityIfNotUnique()"
    );
    assert!(make_unique.labels.is_empty());

    let replace = call(
        "_sSa15replaceSubrange_4withySnySiG_qd__nt7ElementQyd__RszSlRd__lFSS_s15EmptyCollectionVySSGTg5Tf4ndn_n",
    );
    assert_eq!(replace.owner.as_deref(), Some("Array"));
    assert_eq!(replace.path, "Array.replaceSubrange");
    assert_eq!(replace.call_display, "Array.replaceSubrange(_:with:)");
    assert_eq!(replace.labels, vec!["_", "with"]);

    let copy_sequence = call(
        "_$sSTsE21_copySequenceContents12initializing8IteratorQz_SitSry7ElementQzG_tFShySSG_Tg5",
    );
    assert_eq!(copy_sequence.owner.as_deref(), Some("Sequence"));
    assert_eq!(copy_sequence.path, "Sequence._copySequenceContents");
    assert_eq!(
        copy_sequence.call_display,
        "Sequence._copySequenceContents(initializing:)"
    );
    assert_eq!(copy_sequence.labels, vec!["initializing"]);
}

#[test]
fn truncated_printed_symbol_keeps_the_complete_entity_prefix() {
    // The decompiler bounds a printed identifier at 160 bytes. Build a
    // truncated printed spelling of a real specialization of
    // `Collection.dropFirst` by padding the generic-argument tail; the
    // base entity before the suffix is complete and must decode.
    let mut truncated = String::from("_sSlsE9dropFirsty11SubSequenceQzSiF");
    while truncated.len() < 160 {
        truncated.push_str("SaySSG");
    }
    truncated.truncate(160);
    assert_eq!(truncated.len(), 160);
    let call = call(&truncated);
    assert_eq!(call.path, "Collection.dropFirst");
    assert_eq!(call.call_display, "Collection.dropFirst(_:)");
    assert_eq!(call.labels, vec!["_"]);
    assert!(call.evidence.contains("truncated"), "{}", call.evidence);
}

#[test]
fn outlined_value_witness_symbols_decode_the_type_before_wo() {
    let consume = call("_$sSh8IteratorV8_VariantOySS__GWOe");
    assert_eq!(consume.kind, SwiftCallKind::ValueWitness);
    assert_eq!(consume.receiver_kind, ReceiverKind::StdlibFunction);
    assert_eq!(consume.module, "Swift");
    assert_eq!(consume.path, "Variant_consume");
    assert_eq!(
        consume.owner.as_deref(),
        Some("Set<String>.Iterator._Variant")
    );
    assert_eq!(consume.member, "consume");
    assert_eq!(
        consume.call_display,
        "outlined consume of Set<String>.Iterator._Variant"
    );
    assert!(consume.labels.is_empty());
    assert!(consume.evidence.contains("WOe"));

    let copy = call("_$s10FixtureApp4ItemVWOc");
    assert_eq!(copy.kind, SwiftCallKind::ValueWitness);
    assert_eq!(copy.module, "FixtureApp");
    assert_eq!(copy.path, "Item_copy");
    assert_eq!(copy.owner.as_deref(), Some("FixtureApp.Item"));
    assert_eq!(copy.member, "initWithCopy");
    assert_eq!(
        copy.call_display,
        "outlined init with copy of FixtureApp.Item"
    );

    let destroy = call("_$s10FixtureApp4ItemVWOhTm");
    assert_eq!(destroy.kind, SwiftCallKind::ValueWitness);
    assert_eq!(destroy.path, "Item_destroy");
    assert_eq!(
        destroy.call_display,
        "outlined destroy of FixtureApp.Item (merged)"
    );
    assert!(
        destroy
            .demangled
            .as_deref()
            .is_some_and(|text| text.contains("merged"))
    );

    let tag = call("_$s10FixtureApp4ItemVWOg");
    assert_eq!(tag.path, "Item_enumGetTag");
    assert_eq!(tag.member, "enumGetTag");
    assert_eq!(tag.call_display, "outlined enum get tag of FixtureApp.Item");
}

#[test]
fn printed_descriptive_stdlib_names_decode() {
    let has_prefix = call("Swift_String_hasPrefix_Swift_String_Swift_Bool");
    assert_eq!(has_prefix.receiver_kind, ReceiverKind::Instance);
    assert_eq!(has_prefix.module, "Swift");
    assert_eq!(has_prefix.owner.as_deref(), Some("String"));
    assert_eq!(has_prefix.path, "String.hasPrefix");
    assert_eq!(has_prefix.call_display, "String.hasPrefix(_:)");
    assert_eq!(has_prefix.labels, vec!["_"]);
    assert_eq!(has_prefix.kind, SwiftCallKind::Method);
    assert!(
        has_prefix
            .evidence
            .contains("printed descriptive identifier")
    );

    let count = call("Swift_String_count_getter_Swift_Int");
    assert_eq!(count.kind, SwiftCallKind::PropertyGetter);
    assert_eq!(count.path, "String.count");
    assert_eq!(count.call_display, "String.count");
    assert!(count.labels.is_empty());
    assert_eq!(count.receiver_kind, ReceiverKind::Instance);

    let compare = call(
        "Swift__stringCompareWithSmolCheck__Swift__StringGuts__Swift__StringGuts_expecting_Swift__StringComparisonResult_Swift_Bool",
    );
    assert_eq!(compare.receiver_kind, ReceiverKind::StdlibFunction);
    assert_eq!(compare.owner, None);
    assert_eq!(compare.member, "_stringCompareWithSmolCheck");
    assert_eq!(
        compare.call_display,
        "_stringCompareWithSmolCheck(_:_:expecting:)"
    );
    assert_eq!(compare.labels, vec!["_", "_", "expecting"]);

    let bridge_any = call("Swift__bridgeAnythingToObjectiveC_A_A_Swift_AnyObject");
    assert_eq!(bridge_any.receiver_kind, ReceiverKind::StdlibFunction);
    assert_eq!(bridge_any.member, "_bridgeAnythingToObjectiveC");
    assert_eq!(bridge_any.call_display, "_bridgeAnythingToObjectiveC(_:)");
    assert_eq!(bridge_any.labels, vec!["_"]);

    let from_substring =
        call("static_Swift_String__fromSubstring___shared_Swift_Substring_Swift_String");
    assert_eq!(from_substring.receiver_kind, ReceiverKind::Static);
    assert!(from_substring.is_static);
    assert_eq!(from_substring.path, "String._fromSubstring");
    assert_eq!(from_substring.call_display, "String._fromSubstring(_:)");
    assert_eq!(from_substring.labels, vec!["_"]);

    let bridge = call("_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString");
    assert_eq!(bridge.module, "Swift");
    assert_eq!(bridge.extension_module.as_deref(), Some("Foundation"));
    assert_eq!(bridge.receiver_kind, ReceiverKind::Instance);
    assert_eq!(bridge.path, "String._bridgeToObjectiveC");
    assert_eq!(bridge.call_display, "String._bridgeToObjectiveC()");
    assert!(bridge.labels.is_empty());

    let unconditional = call(
        "static_extension_in_Foundation_Swift_String__unconditionallyBridgeFromObjectiveC_Swift_Optional___C_NSString_Swift_String",
    );
    assert_eq!(unconditional.receiver_kind, ReceiverKind::Static);
    assert!(unconditional.is_static);
    assert_eq!(
        unconditional.extension_module.as_deref(),
        Some("Foundation")
    );
    assert_eq!(
        unconditional.path,
        "String._unconditionallyBridgeFromObjectiveC"
    );
    assert_eq!(
        unconditional.call_display,
        "String._unconditionallyBridgeFromObjectiveC(_:)"
    );
    assert_eq!(unconditional.labels, vec!["_"]);

    let write =
        call("Foundation_Data_write_to_Foundation_URL_options___C_NSDataWritingOptions_throws");
    assert_eq!(write.module, "Foundation");
    assert_eq!(write.owner.as_deref(), Some("Data"));
    assert_eq!(write.path, "Data.write");
    assert_eq!(write.call_display, "Data.write(to:options:)");
    assert_eq!(write.labels, vec!["to", "options"]);
    assert_eq!(write.receiver_kind, ReceiverKind::Instance);

    let dict_init = call("Swift_Dictionary_init_dictionaryLiteral_Swift_String");
    assert_eq!(dict_init.kind, SwiftCallKind::Initializer);
    assert_eq!(dict_init.receiver_kind, ReceiverKind::Static);
    assert_eq!(dict_init.path, "Dictionary.init");
    assert_eq!(
        dict_init.call_display,
        "Dictionary.init(dictionaryLiteral:)"
    );

    let allocating = call("Swift_Dictionary___allocating_init_dictionaryLiteral_Swift_String");
    assert_eq!(allocating.kind, SwiftCallKind::Initializer);
    assert_eq!(allocating.path, "Dictionary.init");

    let double_bridge =
        call("_extension_in_Foundation_Swift_Double__bridgeToObjectiveC___C_NSNumber");
    assert_eq!(double_bridge.owner.as_deref(), Some("Double"));
    assert_eq!(double_bridge.call_display, "Double._bridgeToObjectiveC()");
    assert_eq!(
        double_bridge.extension_module.as_deref(),
        Some("Foundation")
    );
}

#[test]
fn printed_descriptive_thunks_and_metadata_decode() {
    let encode = call(
        "dispatch_thunk_of_Foundation_JSONEncoder_encode_A_where_A_Swift_Encodable_A_throws_Foundation_Data",
    );
    assert_eq!(encode.kind, SwiftCallKind::Thunk);
    assert!(encode.is_thunk);
    assert_eq!(encode.receiver_kind, ReceiverKind::Instance);
    assert_eq!(encode.module, "Foundation");
    assert_eq!(encode.owner.as_deref(), Some("JSONEncoder"));
    assert_eq!(encode.path, "JSONEncoder.encode");
    assert_eq!(encode.call_display, "JSONEncoder.encode(_:)");
    assert_eq!(encode.labels, vec!["_"]);

    let decode = call(
        "dispatch_thunk_of_Foundation_JSONDecoder_decode_A_where_A_Swift_Decodable__A_Type_from_Foundation_Data_throws_A",
    );
    assert_eq!(decode.kind, SwiftCallKind::Thunk);
    assert_eq!(decode.path, "JSONDecoder.decode");
    assert_eq!(decode.call_display, "JSONDecoder.decode(_:from:)");
    assert_eq!(decode.labels, vec!["_", "from"]);

    let accessor = call("type_metadata_accessor_for_FixtureApp_AppDelegate");
    assert_eq!(accessor.kind, SwiftCallKind::TypeMetadataAccessor);
    assert_eq!(accessor.receiver_kind, ReceiverKind::Static);
    assert!(accessor.is_static);
    assert_eq!(accessor.module, "FixtureApp");
    assert_eq!(accessor.owner.as_deref(), Some("FixtureApp.AppDelegate"));
    assert_eq!(accessor.path, "FixtureApp.AppDelegate.self");
    assert_eq!(accessor.call_display, "FixtureApp.AppDelegate.self");

    let metadata = call("type_metadata_for_FixtureApp_LaunchLayout");
    assert_eq!(metadata.kind, SwiftCallKind::TypeMetadata);
    assert_eq!(metadata.receiver_kind, ReceiverKind::Static);
    assert_eq!(metadata.path, "FixtureApp.LaunchLayout.self");

    let witness = call(
        "lazy_protocol_witness_table_accessor_for_type_FixtureApp_LaunchLayout_and_conformance_FixtureApp_LaunchLayout_Swift_Encodable_in_FixtureApp",
    );
    assert_eq!(witness.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(witness.receiver_kind, ReceiverKind::Static);
    assert_eq!(witness.owner.as_deref(), Some("FixtureApp.LaunchLayout"));
    assert_eq!(witness.path, "FixtureApp.LaunchLayout.witnessTable");
    assert_eq!(witness.module, "FixtureApp");
    assert!(
        witness.evidence.contains("Swift.Encodable"),
        "{}",
        witness.evidence
    );
}

#[test]
fn raw_metadata_and_descriptors_do_not_look_like_calls() {
    let accessor = call("_$s10FixtureApp4ItemVMa");
    assert_eq!(accessor.kind, SwiftCallKind::TypeMetadataAccessor);
    assert_eq!(accessor.path, "FixtureApp.Item.self");
    assert_eq!(accessor.owner.as_deref(), Some("FixtureApp.Item"));

    let metadata = call("_$s10FixtureApp4ItemVN");
    assert_eq!(metadata.kind, SwiftCallKind::TypeMetadata);
    assert_eq!(metadata.path, "FixtureApp.Item.self");

    // A bare type symbol is not a callable entity and must not become
    // `FixtureApp.Item()`.
    assert!(swift_call_name("_$s10FixtureApp4ItemV").is_none());
    assert!(swift_call_name("FixtureApp.Item").is_none());
}

#[test]
fn application_descriptive_callables_decode_from_columns() {
    let register = call(
        "FixtureApp_HotKeyManager_register_keyCode_Swift_UInt32_modifiers_Swift_UInt32_action",
    );
    assert_eq!(register.module, "FixtureApp");
    assert_eq!(register.owner.as_deref(), Some("HotKeyManager"));
    assert_eq!(register.member, "register");
    assert_eq!(register.path, "HotKeyManager.register");
    assert_eq!(register.call_display, "HotKeyManager.register");
    assert!(register.labels.is_empty());
    assert_eq!(register.receiver_kind, ReceiverKind::Instance);
    assert_eq!(register.kind, SwiftCallKind::Method);
    assert!(!register.is_static);
    assert!(register.evidence.contains("printed descriptive identifier"));
    assert!(register.evidence.contains("module `FixtureApp`"));
    assert!(register.evidence.contains("not recoverable"));

    let scan = call("FixtureApp_AppScanner_scanApps_completion_Swift_Array_FixtureApp_AppItem");
    assert_eq!(scan.module, "FixtureApp");
    assert_eq!(scan.owner.as_deref(), Some("AppScanner"));
    assert_eq!(scan.path, "AppScanner.scanApps");

    let build = call(
        "FixtureApp_AppDelegate_buildGridItems_in__8F894069762BC6FBD1D30195D5A57553_from_Swift_Array_FixtureApp_AppItem",
    );
    assert_eq!(build.module, "FixtureApp");
    assert_eq!(build.owner.as_deref(), Some("AppDelegate"));
    assert_eq!(build.member, "buildGridItems");
    assert_eq!(build.path, "AppDelegate.buildGridItems");

    let show = call("FixtureApp_AppDelegate_showPanel");
    assert_eq!(show.module, "FixtureApp");
    assert_eq!(show.owner.as_deref(), Some("AppDelegate"));
    assert_eq!(show.path, "AppDelegate.showPanel");
    assert_eq!(show.kind, SwiftCallKind::Method);

    let specialized = call("FixtureApp_AppDelegate_showPanel_specialized");
    assert_eq!(specialized.path, "AppDelegate.showPanel");
    assert_eq!(specialized.kind, SwiftCallKind::Thunk);
    assert!(specialized.is_thunk);
    assert!(specialized.evidence.contains("suffix `specialized`"));

    let close = call(
        "FixtureApp_AppDelegate_closeFolder_in__8F894069762BC6FBD1D30195D5A57553_animated_Swift_Bool",
    );
    assert_eq!(close.path, "AppDelegate.closeFolder");

    // Readable name-layer identifiers without the module column.
    let owner_first = call("AppDelegate_setupMainMenu_specialized");
    assert_eq!(owner_first.module, "");
    assert_eq!(owner_first.owner.as_deref(), Some("AppDelegate"));
    assert_eq!(owner_first.member, "setupMainMenu");
    assert_eq!(owner_first.path, "AppDelegate.setupMainMenu");
    assert_eq!(owner_first.kind, SwiftCallKind::Thunk);
    assert!(owner_first.is_thunk);
    assert!(owner_first.labels.is_empty());
    assert!(owner_first.evidence.contains("suffix `specialized`"));

    let simple = call("AppDelegate_setupPanel");
    assert_eq!(simple.owner.as_deref(), Some("AppDelegate"));
    assert_eq!(simple.path, "AppDelegate.setupPanel");
    assert_eq!(simple.kind, SwiftCallKind::Method);
    assert!(!simple.is_thunk);

    let no_module = call("HotKeyManager_register_keyCode_Swift_UInt32");
    assert_eq!(no_module.owner.as_deref(), Some("HotKeyManager"));
    assert_eq!(no_module.path, "HotKeyManager.register");

    // A module-qualified type with no member column is not a callable.
    assert!(swift_call_name("FixtureApp_AppDelegate").is_none());
}

#[test]
fn non_swift_and_malformed_names_stay_unclaimed() {
    for name in [
        "_extension_in_Dispatch___C_OS_dispatch_queue_asyncAfter_deadline",
        "objc_msgSend",
        "g_100052b00",
        "Foundation",
        "Swift_",
        "AppDelegate_",
        "type_metadata_accessor_for_",
        "lazy_protocol_witness_table_accessor_for_type_",
        "",
        "   ",
        "Swift_String_has\nPrefix",
    ] {
        assert!(swift_call_name(name).is_none(), "{name}");
    }
    let long = format!("Swift_String_{}", "a".repeat(2000));
    assert!(swift_call_name(&long).is_none());
}

#[test]
fn descriptive_label_table_agrees_with_raw_demangling() {
    let pairs = [
        (
            "_$sSS9hasPrefixySbSSF",
            "Swift_String_hasPrefix_Swift_String_Swift_Bool",
        ),
        (
            "_$sSS14_fromSubstringySSSshFZ",
            "static_Swift_String__fromSubstring___shared_Swift_Substring_Swift_String",
        ),
        (
            "_$sSD17dictionaryLiteralSDyxq_Gx_q_td_tcfC",
            "Swift_Dictionary_init_dictionaryLiteral_Swift_String",
        ),
        (
            "_$sSD8_VariantV11removeValue6forKeyq_Sgx_tF",
            "Swift_Dictionary__Variant_removeValue_forKey",
        ),
        (
            "_$ss17_NativeDictionaryV8setValue_6forKey8isUniqueyq_n_xSbtF",
            "Swift__NativeDictionary_setValue_forKey_isUnique",
        ),
        (
            "_$ss22__RawDictionaryStorageC4findys10_HashTableV6BucketV6bucket_Sb5foundtxSHRzlF",
            "Swift___RawDictionaryStorage_find_Swift__HashTable",
        ),
        (
            "_$sSTsE21_copySequenceContents12initializing8IteratorQz_SitSry7ElementQzG_tF",
            "Swift_Sequence__copySequenceContents_initializing",
        ),
        (
            "_$s10Foundation11JSONEncoderC6encodeyAA4DataVxKSERzlFTj",
            "dispatch_thunk_of_Foundation_JSONEncoder_encode_A_where_A_Swift_Encodable_A_throws_Foundation_Data",
        ),
        (
            "_$s10Foundation11JSONDecoderC6decode_4fromxxm_AA4DataVtKSeRzlFTj",
            "dispatch_thunk_of_Foundation_JSONDecoder_decode_A_where_A_Swift_Decodable__A_Type_from_Foundation_Data_throws_A",
        ),
        (
            "_$s10Foundation4DataV5write2to7optionsyAA3URLV_So20NSDataWritingOptionsVtKF",
            "Foundation_Data_write_to_Foundation_URL_options___C_NSDataWritingOptions_throws",
        ),
        (
            "_$sSS10FoundationE19_bridgeToObjectiveCSo8NSStringCyF",
            "_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString",
        ),
        (
            "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ",
            "static_extension_in_Foundation_Swift_String__unconditionallyBridgeFromObjectiveC_Swift_Optional___C_NSString_Swift_String",
        ),
        (
            "_$sSd10FoundationE19_bridgeToObjectiveCSo8NSNumberCyF",
            "_extension_in_Foundation_Swift_Double__bridgeToObjectiveC___C_NSNumber",
        ),
        (
            "_$sSS10lowercasedSSyF",
            "Swift_String_lowercased_Swift_String",
        ),
        ("_$sSS6appendyySSF", "Swift_String_append_Swift_String"),
    ];
    for (raw, descriptive) in pairs {
        let from_raw = call(raw);
        let from_printed = call(descriptive);
        assert_eq!(from_raw.path, from_printed.path, "{descriptive}");
        assert_eq!(from_raw.owner, from_printed.owner, "{descriptive}");
        assert_eq!(from_raw.member, from_printed.member, "{descriptive}");
        assert_eq!(from_raw.labels, from_printed.labels, "{descriptive}");
        assert_eq!(
            from_raw.call_display, from_printed.call_display,
            "{descriptive}"
        );
        assert_eq!(
            from_raw.receiver_kind, from_printed.receiver_kind,
            "{descriptive}"
        );
        assert_eq!(from_raw.is_static, from_printed.is_static, "{descriptive}");
    }
}

#[test]
fn printed_members_without_a_verified_label_row_do_not_invent_labels() {
    // A printed member not in the verified table keeps its path and leaves
    // labels empty and the display free of invented `label:` syntax.
    let unknown = call("Swift_String_someUnlistedOperation_Swift_Int");
    assert_eq!(unknown.path, "String.someUnlistedOperation");
    assert_eq!(unknown.call_display, "String.someUnlistedOperation");
    assert!(unknown.labels.is_empty());
    assert!(unknown.evidence.contains("not recoverable"));
}

#[test]
fn printed_protocol_conformance_descriptor_decodes_to_static_conformance() {
    let descriptor = call(
        "protocol_conformance_descriptor_for_FixtureApp_Entry_FixtureApp_Decodable_in_FixtureApp",
    );
    assert_eq!(descriptor.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(descriptor.receiver_kind, ReceiverKind::Static);
    assert!(descriptor.is_static);
    assert_eq!(descriptor.module, "FixtureApp");
    assert_eq!(descriptor.owner.as_deref(), Some("FixtureApp.Entry"));
    assert_eq!(descriptor.member, "conformance");
    assert_eq!(descriptor.path, "Entry.Decodable.conformance");
    assert_eq!(descriptor.call_display, "Entry.Decodable.conformance");
    assert!(descriptor.evidence.contains("protocol conformance descriptor"));
    assert!(descriptor.evidence.contains("FixtureApp.Decodable"));

    let swift_protocol = call(
        "protocol_conformance_descriptor_for_FixtureApp_Item_Swift_Encodable_in_Swift",
    );
    assert_eq!(swift_protocol.path, "Item.Encodable.conformance");
    assert_eq!(swift_protocol.module, "FixtureApp");
    assert!(swift_protocol.evidence.contains("protocol `Encodable` in `Swift`"));

    // The merged form keeps the record and notes the thunk in its evidence.
    let merged = call(
        "merged_protocol_conformance_descriptor_for_FixtureApp_Item_Swift_Encodable_in_Swift",
    );
    assert_eq!(merged.path, swift_protocol.path);
    assert_eq!(merged.kind, SwiftCallKind::WitnessTableAccessor);
    assert!(merged.evidence.contains("merged protocol conformance descriptor"));
    // No raw long identifier is printed as the path.
    assert!(!merged.path.contains("protocol_conformance_descriptor"));
}

#[test]
fn printed_witness_cache_and_merged_table_spellings_decode() {
    let cache = call(
        "lazy_protocol_witness_table_cache_variable_for_type_FixtureApp_Entry_and_conformance_FixtureApp_Entry_Swift_Decodable_in_FixtureApp",
    );
    assert_eq!(cache.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(cache.receiver_kind, ReceiverKind::Static);
    assert_eq!(cache.owner.as_deref(), Some("FixtureApp.Entry"));
    assert_eq!(cache.path, "FixtureApp.Entry.witnessTable");
    assert_eq!(cache.member, "witnessTable");
    assert!(cache.evidence.contains("lazy protocol witness table accessor"));

    let merged_cache = call(
        "merged_lazy_protocol_witness_table_cache_variable_for_type_FixtureApp_Entry_and_conformance_FixtureApp_Entry_Swift_Decodable_in_FixtureApp",
    );
    assert_eq!(merged_cache.path, "FixtureApp.Entry.witnessTable");
    assert_eq!(merged_cache.kind, SwiftCallKind::WitnessTableAccessor);

    let merged_accessor = call(
        "merged_lazy_protocol_witness_table_accessor_for_type_FixtureApp_Entry_and_conformance_FixtureApp_Entry_Swift_Decodable_in_FixtureApp",
    );
    assert_eq!(merged_accessor.path, "FixtureApp.Entry.witnessTable");
    assert_eq!(merged_accessor.kind, SwiftCallKind::WitnessTableAccessor);
    assert!(merged_accessor.evidence.contains("merged lazy"));

    let direct = call(
        "protocol_witness_table_accessor_for_type_FixtureApp_Entry_and_conformance_FixtureApp_Entry_Swift_Decodable_in_FixtureApp",
    );
    assert_eq!(direct.path, "FixtureApp.Entry.witnessTable");

    let table = call("protocol_witness_table_for_FixtureApp_Entry_in_FixtureApp");
    assert_eq!(table.path, "FixtureApp.Entry.witnessTable");
    assert_eq!(table.kind, SwiftCallKind::WitnessTableAccessor);
}

#[test]
fn printed_witness_names_without_a_type_stay_unclaimed() {
    for name in [
        "protocol_conformance_descriptor_for_",
        "protocol_conformance_descriptor_for_FixtureApp_Entry_in_FixtureApp",
        "protocol_conformance_descriptor_for_FixtureApp_in_FixtureApp",
        "protocol_conformance_descriptor_for_FixtureApp_Entry_Decodable",
        "lazy_protocol_witness_table_cache_variable_for_type_",
        "merged_lazy_protocol_witness_table_cache_variable_for_type_FixtureApp_Entry",
    ] {
        assert!(swift_call_name(name).is_none(), "{name}");
    }
}

#[test]
fn demangled_generic_witness_text_decodes_without_raw_mangling() {
    // Demangled text as produced for generic conformances (bracketed type
    // spelling), decoded through the demangled-text parser.
    let generic = "merged lazy protocol witness table accessor for type [FixtureApp.Entry] and conformance [FixtureApp.Entry] : Swift.Encodable in Swift";
    let decoded = super::swift_runtime::witness_text_call(generic, generic, generic)
        .expect("generic witness accessor text");
    assert_eq!(decoded.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(decoded.receiver_kind, ReceiverKind::Static);
    assert_eq!(decoded.module, "FixtureApp");
    assert_eq!(decoded.owner.as_deref(), Some("[FixtureApp.Entry]"));
    assert_eq!(decoded.path, "[FixtureApp.Entry].witnessTable");
    assert!(decoded.evidence.contains("merged witness table accessor"));
    assert!(decoded.path.len() < generic.len());

    let cache = "lazy protocol witness table cache variable for type FixtureApp.Set and conformance FixtureApp.Set : Swift.Hashable in Swift";
    let decoded = super::swift_runtime::witness_text_call(cache, cache, cache).expect("cache variable text");
    assert_eq!(decoded.path, "FixtureApp.Set.witnessTable");
    assert_eq!(decoded.member, "witnessTable");
    assert!(decoded.evidence.contains("table cache variable"));

    let plain = "lazy protocol witness table accessor for type Swift.Set<Swift.String> and conformance Swift.Set<Swift.String> : Swift.Hashable in Swift";
    let decoded = super::swift_runtime::witness_text_call(plain, plain, plain).expect("nested angle text");
    assert_eq!(decoded.path, "Set<String>.witnessTable");
    assert_eq!(decoded.module, "Swift");

    // The printed columns of the same demangled record decode to the same
    // shape for a non-generic type.
    let printed = call(
        "protocol_conformance_descriptor_for_Swift_Array_Swift_Hashable_in_Swift",
    );
    assert_eq!(printed.path, "Array.Hashable.conformance");
    assert_eq!(printed.module, "Swift");

    // Unrelated text is left to the general parser.
    assert!(super::swift_runtime::witness_text_call("FixtureApp.Item.init()", "raw", "raw").is_none());
    assert!(super::swift_runtime::witness_text_call("lazy protocol witness table accessor for type", "raw", "raw").is_none());
}


#[test]
fn printed_generic_witness_type_columns_reconstruct() {
    // `Swift_Array_Swift_Array_FixtureApp_Item` is the flattened printed
    // columns of `Swift.Array<Swift.Array<FixtureApp.Item>>`; the generic
    // conformance columns after `_and_conformance_` are not part of the
    // type path.
    let nested = call(
        "lazy_protocol_witness_table_accessor_for_type_Swift_Array_Swift_Array_FixtureApp_Item_and_conformance_A_where_A_Swift_Encodable_Swift_Array_A_Swift_Encodable_in_Swift",
    );
    assert_eq!(nested.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(nested.receiver_kind, ReceiverKind::Static);
    assert!(nested.is_static);
    assert_eq!(nested.module, "Swift");
    assert_eq!(
        nested.owner.as_deref(),
        Some("Array<Array<FixtureApp.Item>>")
    );
    assert_eq!(nested.path, "Array<Array<FixtureApp.Item>>.witnessTable");
    assert_eq!(nested.call_display, nested.path);
    assert_eq!(nested.member, "witnessTable");
    assert!(
        nested.evidence.contains("type `Array<Array<FixtureApp.Item>>`"),
        "{}",
        nested.evidence
    );

    let merged = call(
        "merged_lazy_protocol_witness_table_accessor_for_type_Swift_Set_Swift_String_and_conformance_where_A_Swift_Decodable_Swift_Set_A_Swift_Decodable_in_Swift",
    );
    assert_eq!(merged.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(merged.module, "Swift");
    assert_eq!(merged.owner.as_deref(), Some("Set<String>"));
    assert_eq!(merged.path, "Set<String>.witnessTable");
    assert!(merged.evidence.contains("merged lazy"));
    assert!(
        merged.evidence.contains("type `Set<String>`"),
        "{}",
        merged.evidence
    );

    // Generic conformance descriptors: the signature columns before the
    // type (`where` and its requirement triples) are skipped, and the
    // protocol's module column is dropped.
    let dictionary = call(
        "protocol_conformance_descriptor_for_where_A_Swift_Encodable_B_Swift_Encodable_Swift_Dictionary_A_B_Swift_Encodable_in_Swift",
    );
    assert_eq!(dictionary.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(dictionary.receiver_kind, ReceiverKind::Static);
    assert_eq!(dictionary.member, "conformance");
    assert_eq!(dictionary.module, "Swift");
    // Generic parameter columns (`A`, `B`) are placeholders, not a
    // concrete conformance type: the path is the protocol's conformance
    // and the printed type is stated in the evidence only.
    assert_eq!(dictionary.owner.as_deref(), Some("Swift.Encodable"));
    assert_eq!(dictionary.path, "Encodable.conformance");
    assert!(
        dictionary
            .evidence
            .contains("generic type `Dictionary<A, B>`"),
        "{}",
        dictionary.evidence
    );
    assert!(
        dictionary.evidence.contains("generic parameter placeholder"),
        "{}",
        dictionary.evidence
    );

    let array = call(
        "protocol_conformance_descriptor_for_A_where_A_Swift_Encodable_Swift_Array_A_Swift_Encodable_in_Swift",
    );
    assert_eq!(array.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(array.member, "conformance");
    assert_eq!(array.module, "Swift");
    assert_eq!(array.owner.as_deref(), Some("Swift.Encodable"));
    assert_eq!(array.path, "Encodable.conformance");
}

#[test]
fn descriptive_stdlib_generic_owners_reconstruct() {
    // Printed descriptive identifiers of generic stdlib types carry their
    // columns flattened (`Swift.Dispatch.DispatchWorkItemFlags` is the
    // argument of `Array`); the owner is rebuilt with its type arguments.
    let flags = call("Swift_Array_Dispatch_DispatchWorkItemFlags_witnessTable");
    assert_eq!(flags.module, "Swift");
    assert_eq!(flags.owner.as_deref(), Some("Array<DispatchWorkItemFlags>"));
    assert_eq!(flags.member, "witnessTable");
    assert_eq!(flags.path, "Array<DispatchWorkItemFlags>.witnessTable");

    let optional = call("Swift_Optional_Swift_String_map_Swift_String");
    assert_eq!(optional.module, "Swift");
    assert_eq!(optional.owner.as_deref(), Some("Optional<String>"));
    assert_eq!(optional.path, "Optional<String>.map");
    // A bare generic type path has no member column and stays unclaimed.
    assert!(swift_call_name("Swift_Optional_Swift_String").is_none());

    let nested_dictionary = call("Swift_Dictionary_Swift_String_Swift_Array_Swift_Int_count");
    assert_eq!(
        nested_dictionary.owner.as_deref(),
        Some("Dictionary<String, Array<Int>>")
    );
    assert_eq!(
        nested_dictionary.path,
        "Dictionary<String, Array<Int>>.count"
    );

    let set = call("Swift_Set_Swift_String_contains_Swift_String");
    assert_eq!(set.owner.as_deref(), Some("Set<String>"));
    assert_eq!(set.path, "Set<String>.contains");

    let nested_array = call("Swift_Array_Swift_Array_FixtureApp_Item_append");
    assert_eq!(
        nested_array.owner.as_deref(),
        Some("Array<Array<FixtureApp.Item>>")
    );
    assert_eq!(
        nested_array.path,
        "Array<Array<FixtureApp.Item>>.append"
    );

    // A nested stdlib type that is not a fixed-arity container keeps the
    // plain printed column join.
    let variant = call("Swift_Dictionary__Variant_removeValue_forKey");
    assert_eq!(variant.owner.as_deref(), Some("Dictionary._Variant"));
    assert_eq!(variant.path, "Dictionary._Variant.removeValue");
}

#[test]
fn printed_objc_class_extension_columns_stay_unclaimed() {
    // `(extension in Dispatch):__C.OS_dispatch_queue.async(group:qos:)`
    // flattens to `..._Dispatch___C_OS_dispatch_queue_async_group_qos`; the
    // underscores inside `OS_dispatch_queue` are indistinguishable from the
    // column separator, so the printed spelling is left to the raw-symbol
    // path (the mangling carries the class length).
    for name in [
        "_extension_in_Dispatch___C_OS_dispatch_queue_async_group_qos",
        "static_extension_in_Dispatch___C_OS_dispatch_queue_global_qos",
    ] {
        assert!(swift_call_name(name).is_none(), "{name}");
    }
}

#[test]
fn mangled_stdlib_metadata_records_decode_to_the_type_metadata() {
    // `_$sShySSGMd` is the demangling cache variable for the type metadata
    // of `Swift.Set<Swift.String>`; `_sShySSGMd` is the same symbol with
    // `$` printed as `_`.
    for written in ["_$sShySSGMd", "_sShySSGMd"] {
        let cache = call(written);
        assert_eq!(cache.kind, SwiftCallKind::TypeMetadata);
        assert_eq!(cache.receiver_kind, ReceiverKind::Static);
        assert!(cache.is_static);
        assert_eq!(cache.module, "Swift");
        assert_eq!(cache.owner.as_deref(), Some("Set<String>"));
        assert_eq!(cache.member, "self");
        assert_eq!(cache.path, "Set<String>.self");
        assert_eq!(cache.call_display, "Set<String>.self");
        assert!(
            cache.evidence.contains("metadata record suffix `Md`"),
            "{}",
            cache.evidence
        );
        assert!(
            cache.evidence.contains("demangling cache variable for type metadata"),
            "{}",
            cache.evidence
        );
    }

    // `_$sShySSGMR` is the mangled name reference for the same type's
    // metadata; it names the same type metadata.
    let reference = call("_sShySSGMR");
    assert_eq!(reference.kind, SwiftCallKind::TypeMetadata);
    assert_eq!(reference.receiver_kind, ReceiverKind::Static);
    assert_eq!(reference.module, "Swift");
    assert_eq!(reference.owner.as_deref(), Some("Set<String>"));
    assert_eq!(reference.path, "Set<String>.self");
    assert!(
        reference
            .evidence
            .contains("metadata record suffix `MR`"),
        "{}",
        reference.evidence
    );
    assert!(
        reference.evidence.contains("mangled name ref for type metadata"),
        "{}",
        reference.evidence
    );

    // The dictionary type `SDySSSiG` demangles to `Swift.Dictionary<Swift.String, Swift.Int>`.
    let dictionary = call("_sSDySSSiGMd");
    assert_eq!(dictionary.kind, SwiftCallKind::TypeMetadata);
    assert_eq!(dictionary.module, "Swift");
    assert_eq!(dictionary.path, "Dictionary<String, Int>.self");
    assert_eq!(
        dictionary.owner.as_deref(),
        Some("Dictionary<String, Int>")
    );

    let nested = call("_sSDySSSaySSGGMR");
    assert_eq!(nested.path, "Dictionary<String, Array<String>>.self");

    let item = call("_s10Foundation4DataVMd");
    assert_eq!(item.kind, SwiftCallKind::TypeMetadata);
    assert_eq!(item.module, "Foundation");
    assert_eq!(item.owner.as_deref(), Some("Data"));
    assert_eq!(item.path, "Data.self");

    // A merged `Tm` record keeps the record kind in its evidence.
    let merged = call("_sShySSGMdTm");
    assert_eq!(merged.path, "Set<String>.self");
    assert!(merged.evidence.contains("merged Tm"));
    assert!(merged.evidence.contains("merged demangling cache variable"));

    // A bare stdlib value type is qualified (`Swift.String` -> `String`).
    let string = call("_sSSMd");
    assert_eq!(string.kind, SwiftCallKind::TypeMetadata);
    assert_eq!(string.module, "Swift");
    assert_eq!(string.path, "String.self");
}

#[test]
fn mangled_metadata_records_without_a_type_prefix_stay_unclaimed() {
    // Only a prefix that demangles completely to one type is a metadata
    // record. A suffix on a non-type or truncated mangling keeps the
    // partial-symbol handling and is never claimed by the metadata record
    // decoder.
    for name in [
        "_sMd",
        "_sMR",
        "_sMdTm",
        "_sShySSGX",
        "_sSS5countSivgMd",
        "_s10FixtureApp4ItemV4initMd",
    ] {
        let decoded = swift_call_name(name);
        if let Some(decoded) = decoded {
            assert!(
                !decoded.evidence.contains("metadata record suffix"),
                "{name}: must not be claimed as a metadata record: {}",
                decoded.evidence
            );
        }
    }
    // A method accessor whose mangled name ends in `Md` is not a metadata
    // record either (`Ma` is the accessor; `Md` after a parameter type is
    // part of that type).
    let accessor = call("_s10FixtureApp4ItemVMa");
    assert_eq!(accessor.kind, SwiftCallKind::TypeMetadataAccessor);
    assert_eq!(accessor.path, "FixtureApp.Item.self");
    assert!(!accessor.evidence.contains("metadata record suffix"));
}

#[test]
fn printed_generic_witness_with_nested_app_types_reconstruct() {
    // `FixtureApp_Outer_Inner` is one nested type (`FixtureApp.Outer.Inner`)
    // inside a stdlib container.
    let nested = call(
        "lazy_protocol_witness_table_accessor_for_type_Swift_Array_FixtureApp_Outer_Inner_and_conformance_Swift_Array_FixtureApp_Outer_Inner_FixtureApp_Encodable_in_FixtureApp",
    );
    assert_eq!(nested.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(nested.receiver_kind, ReceiverKind::Static);
    assert_eq!(nested.module, "Swift");
    assert_eq!(
        nested.owner.as_deref(),
        Some("Array<FixtureApp.Outer.Inner>")
    );
    assert_eq!(nested.path, "Array<FixtureApp.Outer.Inner>.witnessTable");
    assert!(
        nested.evidence.contains("type `Array<FixtureApp.Outer.Inner>`"),
        "{}",
        nested.evidence
    );
    assert!(
        nested.evidence.contains("conformance `FixtureApp.Encodable`"),
        "{}",
        nested.evidence
    );

    // A two-argument container splits two arguments from the same user
    // module at the repeated module column.
    let dictionary = call(
        "protocol_witness_table_accessor_for_type_Swift_Dictionary_FixtureApp_Key_FixtureApp_Value_and_conformance_Swift_Dictionary_FixtureApp_Key_FixtureApp_Value_Swift_Hashable_in_Swift",
    );
    assert_eq!(dictionary.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(dictionary.module, "Swift");
    assert_eq!(
        dictionary.owner.as_deref(),
        Some("Dictionary<FixtureApp.Key, FixtureApp.Value>")
    );
    assert_eq!(
        dictionary.path,
        "Dictionary<FixtureApp.Key, FixtureApp.Value>.witnessTable"
    );
    assert!(
        dictionary
            .evidence
            .contains("conformance `Swift.Hashable`"),
        "{}",
        dictionary.evidence
    );

    // Strings hide the generic angle brackets, but the module column after
    // `Key` still splits the two arguments.
    let dictionary_sugar = call(
        "lazy_protocol_witness_table_accessor_for_type_Swift_Dictionary_FixtureApp_Key_FixtureApp_Value_and_conformance_Swift_Dictionary_FixtureApp_Key_FixtureApp_Value_Swift_Hashable_in_Swift",
    );
    assert_eq!(dictionary_sugar.path, dictionary.path);

    // Containers nested in one another keep their arguments.
    for (type_part, expected) in [
        (
            "Swift_Array_Swift_Dictionary_FixtureApp_Key_FixtureApp_Value",
            "Array<Dictionary<FixtureApp.Key, FixtureApp.Value>>",
        ),
        (
            "Swift_Dictionary_FixtureApp_Key_Swift_Array_FixtureApp_Value",
            "Dictionary<FixtureApp.Key, Array<FixtureApp.Value>>",
        ),
        (
            "Swift_Dictionary_Swift_Array_FixtureApp_Key_FixtureApp_Value",
            "Dictionary<Array<FixtureApp.Key>, FixtureApp.Value>",
        ),
        (
            "Swift_Array_Swift_Array_FixtureApp_Outer_Inner",
            "Array<Array<FixtureApp.Outer.Inner>>",
        ),
    ] {
        let name = format!(
            "lazy_protocol_witness_table_accessor_for_type_{type_part}_and_conformance_{type_part}_FixtureApp_Encodable_in_FixtureApp"
        );
        let decoded = call(&name);
        assert_eq!(decoded.path, format!("{expected}.witnessTable"), "{type_part}");
        assert_eq!(decoded.owner.as_deref(), Some(expected), "{type_part}");
        assert_eq!(decoded.module, "Swift", "{type_part}");
    }
}

#[test]
fn printed_generic_witness_with_single_letter_parameters_reconstruct() {
    // Single-letter generic parameters stay separate arguments next to
    // concrete user types.
    for (type_part, expected) in [
        ("Swift_Array_A", "Array<A>"),
        ("Swift_Dictionary_A_B", "Dictionary<A, B>"),
        ("Swift_Dictionary_FixtureApp_Key_A", "Dictionary<FixtureApp.Key, A>"),
        ("Swift_Dictionary_A_FixtureApp_Value", "Dictionary<A, FixtureApp.Value>"),
        (
            "Swift_Dictionary_FixtureApp_A_FixtureApp_B",
            "Dictionary<FixtureApp.A, FixtureApp.B>",
        ),
    ] {
        let name = format!(
            "lazy_protocol_witness_table_accessor_for_type_{type_part}_and_conformance_{type_part}_FixtureApp_Encodable_in_FixtureApp"
        );
        let decoded = call(&name);
        assert_eq!(decoded.path, format!("{expected}.witnessTable"), "{type_part}");
        assert_eq!(decoded.owner.as_deref(), Some(expected), "{type_part}");
    }
}

#[test]
fn printed_witness_and_conformance_strip_private_contexts() {
    let hash = "0123456789ABCDEF0123456789ABCDEF";
    // `(CodingKeys in _HASH)` flattens to `CodingKeys_in__HASH`; inside a
    // generic container the columns before the private context still
    // rebuild the container's type argument.
    let nested_private = call(&format!(
        "lazy_protocol_witness_table_accessor_for_type_Swift_Array_FixtureApp_Outer_CodingKeys_in__{hash}_and_conformance_Swift_Array_FixtureApp_Outer_CodingKeys_in__{hash}_FixtureApp_Codable_in_FixtureApp"
    ));
    assert_eq!(nested_private.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(nested_private.module, "Swift");
    assert_eq!(
        nested_private.owner.as_deref(),
        Some("Array<FixtureApp.Outer.CodingKeys>")
    );
    assert_eq!(
        nested_private.path,
        "Array<FixtureApp.Outer.CodingKeys>.witnessTable"
    );
    assert!(
        nested_private.evidence.contains("conformance `FixtureApp.Codable`"),
        "{}",
        nested_private.evidence
    );
    // A private nested type followed by another argument in a two-argument
    // container: the repeated module column after the skipped private
    // context starts the second argument.
    let pair_private = call(&format!(
        "lazy_protocol_witness_table_accessor_for_type_Swift_Dictionary_FixtureApp_Outer_CodingKeys_in__{hash}_FixtureApp_Value_and_conformance_Swift_Dictionary_FixtureApp_Outer_CodingKeys_in__{hash}_FixtureApp_Value_FixtureApp_Encodable_in_FixtureApp"
    ));
    assert_eq!(
        pair_private.owner.as_deref(),
        Some("Dictionary<FixtureApp.Outer.CodingKeys, FixtureApp.Value>")
    );
    assert_eq!(
        pair_private.path,
        "Dictionary<FixtureApp.Outer.CodingKeys, FixtureApp.Value>.witnessTable"
    );
    assert!(
        pair_private.evidence.contains("conformance `FixtureApp.Encodable`"),
        "{}",
        pair_private.evidence
    );

    // A non-generic private nested type names the same type path through
    // the metadata display reader.
    let private_type = call(&format!(
        "lazy_protocol_witness_table_accessor_for_type_FixtureApp_Outer_CodingKeys_in__{hash}_and_conformance_FixtureApp_Outer_CodingKeys_in__{hash}_FixtureApp_Codable_in_FixtureApp"
    ));
    assert_eq!(private_type.module, "FixtureApp");
    assert_eq!(private_type.owner.as_deref(), Some("FixtureApp.Outer.CodingKeys"));
    assert_eq!(private_type.path, "FixtureApp.Outer.CodingKeys.witnessTable");
    assert!(
        private_type.evidence.contains("conformance `FixtureApp.Codable`"),
        "{}",
        private_type.evidence
    );

    // A private protocol in the conformance keeps its `CodingKeys` name
    // without the `in__HASH` context.
    let private_protocol = call(&format!(
        "lazy_protocol_witness_table_accessor_for_type_FixtureApp_Outer_Inner_and_conformance_FixtureApp_Outer_Inner_FixtureApp_P_in__{hash}_in_FixtureApp"
    ));
    assert_eq!(private_protocol.path, "FixtureApp.Outer.Inner.witnessTable");
    assert!(
        private_protocol
            .evidence
            .contains("conformance `FixtureApp.P`"),
        "{}",
        private_protocol.evidence
    );
    // A private conformance descriptor drops the context columns too.
    let descriptor = call(&format!(
        "protocol_conformance_descriptor_for_FixtureApp_Outer_CodingKeys_in__{hash}_FixtureApp_Codable_in_FixtureApp"
    ));
    assert_eq!(descriptor.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(descriptor.module, "FixtureApp");
    assert_eq!(
        descriptor.owner.as_deref(),
        Some("FixtureApp.Outer.CodingKeys")
    );
    assert_eq!(descriptor.path, "CodingKeys.Codable.conformance");
    assert!(descriptor.evidence.contains("FixtureApp.Outer.CodingKeys"));
}

#[test]
fn descriptive_stdlib_generic_owners_with_nested_app_types_reconstruct() {
    let nested = call("Swift_Array_FixtureApp_Outer_Inner_count");
    assert_eq!(
        nested.owner.as_deref(),
        Some("Array<FixtureApp.Outer.Inner>")
    );
    assert_eq!(nested.path, "Array<FixtureApp.Outer.Inner>.count");

    let pair = call("Swift_Dictionary_FixtureApp_Key_FixtureApp_Value_count");
    assert_eq!(
        pair.owner.as_deref(),
        Some("Dictionary<FixtureApp.Key, FixtureApp.Value>")
    );
    assert_eq!(
        pair.path,
        "Dictionary<FixtureApp.Key, FixtureApp.Value>.count"
    );
}

#[test]
fn generic_metadata_cast_wrapper_collapses_to_the_type_metatype() {
    // `(uint64_t)` cast of a metadata reference is rewritten to `UInt64(...)`
    // and ends at the first `<` of a generic type, leaving `UInt64(Type)<...>`:
    // the cast wrappers only the type name, not its generic arguments.
    for (written, expected) in [
        (
            "v12 = UInt64(Array)<Array<FixtureApp.Item>>.self",
            "v12 = Array<Array<FixtureApp.Item>>.self",
        ),
        ("v11 = UInt64(Set)<String>.self", "v11 = Set<String>.self"),
        (
            "UInt64(Dictionary)<String, Int>.self",
            "Dictionary<String, Int>.self",
        ),
        (
            "v12 = UInt64(Optional)<Dictionary<String, Array<String>>>.self",
            "v12 = Optional<Dictionary<String, Array<String>>>.self",
        ),
        (
            "UInt64(Array)<FixtureApp.Outer.Inner>.self",
            "Array<FixtureApp.Outer.Inner>.self",
        ),
    ] {
        assert_eq!(
            super::swift_runtime::collapse_generic_metadata_casts(written),
            expected,
            "{written}"
        );
    }

    // An address cast (`UInt64(0x...)`), a scalar cast of a local (`UInt64(v1)`),
    // a non-`.self` generic type (`UInt64(Array)<A>`) and a lowercase
    // placeholder name all stay as written.
    for untouched in [
        "v13 = UInt64(0x100046210) /* Array<...>.self */",
        "return UInt64(v1) + UInt64(Int64(v2) >> 63)",
        "UInt64(Array)<A>",
        "UInt64(Array)<A>.count",
        "UInt64(array)<A>.self",
        "UInt64(Array)<A.self",
        "let v9: UInt64 = 0",
    ] {
        assert_eq!(
            super::swift_runtime::collapse_generic_metadata_casts(untouched),
            untouched,
            "{untouched}"
        );
    }

    // Several occurrences in one line all collapse.
    assert_eq!(
        super::swift_runtime::collapse_generic_metadata_casts(
            "x = UInt64(Set)<String>.self + UInt64(Array)<Int>.self"
        ),
        "x = Set<String>.self + Array<Int>.self"
    );
}

#[test]
fn printed_generic_conformance_descriptor_with_placeholder_columns_names_the_protocol() {
    // Single-letter generic parameter columns (`A`, `B`, `T`) in the printed
    // conformance descriptor are placeholders of the printed signature, not
    // a concrete conformance type: the path is the protocol's conformance
    // alone, and the printed type stays in the evidence.
    let set = call(
        "protocol_conformance_descriptor_for_where_A_Swift_Encodable_Swift_Dictionary_A_B_Swift_Encodable_in_Swift",
    );
    assert_eq!(set.path, "Encodable.conformance");
    assert_eq!(set.owner.as_deref(), Some("Swift.Encodable"));
    assert_eq!(set.module, "Swift");
    assert!(
        set.evidence.contains("generic parameter placeholder"),
        "{}",
        set.evidence
    );

    let array = call(
        "protocol_conformance_descriptor_for_A_where_A_Swift_Encodable_Swift_Array_A_Swift_Encodable_in_Swift",
    );
    assert_eq!(array.path, "Encodable.conformance");

    let merged = call(
        "merged_protocol_conformance_descriptor_for_A_where_A_Swift_Encodable_Swift_Array_A_Swift_Encodable_in_Swift",
    );
    assert_eq!(merged.path, "Encodable.conformance");
    assert!(merged.evidence.contains("merged generic protocol conformance descriptor"));

    // A generic conformance whose type columns are concrete keeps its
    // type path.
    let concrete = call(
        "protocol_conformance_descriptor_for_where_A_Swift_Encodable_Swift_Array_Swift_String_Swift_Encodable_in_Swift",
    );
    assert_eq!(concrete.path, "Array<String>.Encodable.conformance");
    assert_eq!(concrete.owner.as_deref(), Some("Swift.Array<String>"));
    assert!(!concrete.evidence.contains("placeholder"));
}

#[test]
fn enum_case_and_printed_closure_identifiers_decode_to_readable_paths() {
    // The `c_identifier` of a `WC` enum case constructor's demangled text.
    let case = call(
        "enum_case_for_FixtureApp_FixtureQoS_QoSClass_userInitiated_FixtureApp_FixtureQoS_QoSClass_Type_FixtureApp_FixtureQoS_QoSClass",
    );
    assert_eq!(case.kind, SwiftCallKind::Function);
    assert_eq!(case.receiver_kind, ReceiverKind::Static);
    assert!(case.is_static);
    assert_eq!(case.path, "FixtureQoS.QoSClass.userInitiated");
    assert_eq!(case.call_display, "FixtureQoS.QoSClass.userInitiated");
    assert_eq!(case.owner.as_deref(), Some("FixtureQoS.QoSClass"));
    assert_eq!(case.member, "userInitiated");
    // The printed identifier drops the module column.
    assert_eq!(case.module, "");
    assert!(case.labels.is_empty());
    assert!(
        case.evidence.contains("printed enum case constructor identifier"),
        "{}",
        case.evidence
    );

    // A printed partial apply forwarder (`partial_apply_forwarder_for_closure_1_in_...`)
    // and a printed closure (`closure_1_in_...`) identifier.
    let forwarder = call(
        "partial_apply_forwarder_for_closure_1_in_FixtureApp_AppDelegate_setupPanel_in__0123456789ABCDEF0123456789ABCDEF",
    );
    assert_eq!(forwarder.kind, SwiftCallKind::Thunk);
    assert!(forwarder.is_thunk);
    assert_eq!(
        forwarder.path,
        "AppDelegate.setupPanel.closure1.forwarder"
    );
    assert_eq!(forwarder.owner.as_deref(), Some("AppDelegate.setupPanel"));
    assert_eq!(forwarder.member, "closure1.forwarder");
    assert_eq!(forwarder.module, "FixtureApp");
    assert!(forwarder.evidence.contains("partial apply forwarder for closure #1"));

    let closure = call("closure_2_in_FixtureApp_topLevel");
    assert_eq!(closure.kind, SwiftCallKind::Function);
    assert!(!closure.is_thunk);
    assert_eq!(closure.path, "topLevel.closure2");
    assert_eq!(closure.module, "FixtureApp");
    assert!(closure.owner.is_none());
    assert_eq!(closure.receiver_kind, ReceiverKind::StdlibFunction);

    // Malformed spellings stay unclaimed.
    assert!(swift_call_name("enum_case_for_").is_none());
    assert!(swift_call_name("enum_case_for_FixtureApp_FixtureQoS").is_none());
    assert!(swift_call_name("closure_0_in_FixtureApp_topLevel").is_none());
}

#[test]
fn demangled_generic_conformance_text_with_placeholder_names_only_the_protocol() {
    // The demangled text of a generic conformance descriptor whose own type
    // is generic over `A` (`<A where A: Swift.Decodable> Swift.Set<A> : ...`):
    // the type is not concrete, so the path is the protocol's conformance
    // and the generic type is stated in the evidence.
    let text = "protocol conformance descriptor for <A where A: Swift.Encodable> Swift.Set<A> : Swift.Encodable in Swift";
    let decoded = super::swift_runtime::witness_text_call(text, text, text)
        .expect("generic conformance text");
    assert_eq!(decoded.path, "Encodable.conformance");
    assert_eq!(decoded.owner.as_deref(), Some("Encodable"));
    assert!(
        decoded
            .evidence
            .contains("generic parameter placeholder"),
        "{}",
        decoded.evidence
    );

    let nested = "protocol conformance descriptor for <A where A: Swift.Encodable> Swift.Array<Swift.Array<A>> : Swift.Encodable in Swift";
    let decoded = super::swift_runtime::witness_text_call(nested, nested, nested)
        .expect("nested generic conformance text");
    assert_eq!(decoded.path, "Encodable.conformance");

    // A concrete generic type keeps its type path.
    let concrete = "protocol conformance descriptor for <A where A: Swift.Encodable> Swift.Array<Swift.String> : Swift.Encodable in Swift";
    let decoded = super::swift_runtime::witness_text_call(concrete, concrete, concrete)
        .expect("concrete conformance text");
    assert_eq!(decoded.path, "Array<String>.Encodable.conformance");
    assert!(!decoded.evidence.contains("placeholder"));
}

#[test]
fn printed_value_form_witness_table_names_the_type_and_protocol() {
    // `protocol_witness_table_for_<T>_<P>_in_<M>` is the flattened
    // `protocol witness table for T : P in M`: the trailing qualified
    // protocol columns are split off the type columns.
    let string = call("protocol_witness_table_for_Swift_String_Swift_Encodable_in_Swift");
    assert_eq!(string.kind, SwiftCallKind::WitnessTableAccessor);
    assert_eq!(string.module, "Swift");
    assert_eq!(string.owner.as_deref(), Some("String"));
    assert_eq!(string.path, "String.witnessTable");
    assert!(
        string.evidence.contains("conformance `Swift.Encodable`"),
        "{}",
        string.evidence
    );

    let int = call("protocol_witness_table_for_Swift_Int_Swift_Encodable_in_Swift");
    assert_eq!(int.path, "Int.witnessTable");
    assert_eq!(int.owner.as_deref(), Some("Int"));

    let fixture = call(
        "protocol_witness_table_for_FixtureApp_Entry_FixtureApp_Decodable_in_FixtureApp",
    );
    assert_eq!(fixture.module, "FixtureApp");
    assert_eq!(fixture.owner.as_deref(), Some("FixtureApp.Entry"));
    assert_eq!(fixture.path, "FixtureApp.Entry.witnessTable");
    assert!(
        fixture.evidence.contains("conformance `FixtureApp.Decodable`"),
        "{}",
        fixture.evidence
    );

    let array = call(
        "protocol_witness_table_for_Swift_Array_Swift_String_Swift_Sequence_in_Swift",
    );
    assert_eq!(array.owner.as_deref(), Some("Array<String>"));
    assert_eq!(array.path, "Array<String>.witnessTable");
    assert!(array.evidence.contains("conformance `Swift.Sequence`"));

    // A value form without protocol columns keeps the whole type columns
    // (and a stdlib container still takes its trailing argument column).
    let bare = call("protocol_witness_table_for_FixtureApp_Entry_in_FixtureApp");
    assert_eq!(bare.path, "FixtureApp.Entry.witnessTable");
    let bare_array = call("protocol_witness_table_for_Swift_Array_Swift_String_in_Swift");
    assert_eq!(bare_array.path, "Array<String>.witnessTable");
}

#[test]
fn truncated_printed_witness_names_use_the_type_columns_not_the_last_column() {
    // `c_identifier` stops at 160 bytes, cutting a long generic witness
    // name mid-column: `..._Swift_Dictionary` can end in `_Swift_Dict` or
    // `_Swift_D` (and an untruncated cache variable ends in the protocol
    // column). The type columns before `_and_conformance_` still rebuild
    // the type; the truncated tail is never a type name.
    for (written, expected) in [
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
    ] {
        let decoded = call(written);
        assert_eq!(decoded.path, expected, "{written}");
        assert_eq!(decoded.module, "Swift", "{written}");
        assert_eq!(decoded.kind, SwiftCallKind::WitnessTableAccessor, "{written}");
    }
}

#[test]
fn printed_protocol_witness_thunk_uses_the_conforming_type() {
    // `[merged ]protocol witness for FixtureApp.FixtureProto.run(value: Swift.Int) -> () in conformance FixtureApp.Entry : FixtureApp.FixtureProto in FixtureApp`
    // flattened by c_identifier: the path is the conforming type's member
    // (`FixtureApp.Entry` → `Entry.run`), not the protocol requirement's
    // owner and without the `.witness` suffix.
    let merged = call(
        "merged_protocol_witness_for_FixtureApp_FixtureProto_run_value_Swift_Int_in_conformance_FixtureApp_Entry_FixtureApp_FixtureProto_in_FixtureApp",
    );
    assert_eq!(merged.kind, SwiftCallKind::Thunk);
    assert!(merged.is_thunk);
    assert_eq!(merged.receiver_kind, ReceiverKind::Static);
    assert!(merged.is_static);
    assert_eq!(merged.module, "FixtureApp");
    assert_eq!(merged.owner.as_deref(), Some("Entry"));
    assert_eq!(merged.member, "run");
    assert_eq!(merged.path, "Entry.run");
    assert_eq!(merged.call_display, "Entry.run");
    assert!(merged.labels.is_empty());
    assert!(
        merged.evidence.contains("requirement `FixtureProto.run`"),
        "{}",
        merged.evidence
    );
    assert!(
        merged
            .evidence
            .contains("conformance `FixtureApp.Entry : FixtureApp.FixtureProto in FixtureApp`"),
        "{}",
        merged.evidence
    );
    assert!(
        merged
            .evidence
            .contains("printed signature columns `value_Swift_Int`"),
        "{}",
        merged.evidence
    );

    let plain = call(
        "protocol_witness_for_FixtureApp_FixtureProto_run_value_Swift_Int_in_conformance_FixtureApp_Entry_FixtureApp_FixtureProto_in_FixtureApp",
    );
    assert_eq!(plain.path, merged.path);
    assert_eq!(plain.owner, merged.owner);
    assert_eq!(plain.module, merged.module);

    // A printed name truncated before `_in_conformance_` (the 160-byte
    // c_identifier bound) still names the requirement member; with no
    // conformance the requirement's context is the owner.
    let truncated = call("protocol_witness_for_FixtureApp_FixtureProto_run_value_Swift_Int");
    assert_eq!(truncated.path, "FixtureProto.run");
    assert_eq!(truncated.owner.as_deref(), Some("FixtureProto"));
    assert_eq!(truncated.member, "run");
    assert!(!truncated.evidence.contains("conformance"));

    // A Clang-imported class conformance
    // (`__C.FixtureClass : Swift.Hashable in __C_Synthesized`).
    let objc = call(
        "merged_protocol_witness_for_Swift_Hashable_hash_into_inout_Swift_Hasher_in_conformance___C_FixtureClass_Swift_Hashable_in___C_Synthesized",
    );
    assert_eq!(objc.path, "FixtureClass.hash");
    assert_eq!(objc.owner.as_deref(), Some("FixtureClass"));
    assert_eq!(objc.member, "hash");
    assert_eq!(objc.module, "Swift");
    assert!(
        objc.evidence
            .contains("conformance `FixtureClass : Swift.Hashable in __C_Synthesized`"),
        "{}",
        objc.evidence
    );

    // Nested conforming type columns: the module column is dropped and the
    // nested context kept.
    let nested = call(
        "merged_protocol_witness_for_FixtureApp_Outer_Inner_run_value_Swift_Int_in_conformance_FixtureApp_Outer_Inner_FixtureApp_FixtureProto_in_FixtureApp",
    );
    assert_eq!(nested.path, "Outer.Inner.run");
    assert_eq!(nested.owner.as_deref(), Some("Outer.Inner"));
    assert_eq!(nested.member, "run");

    // Malformed names stay unclaimed.
    assert!(swift_call_name("protocol_witness_for_").is_none());
    assert!(swift_call_name("merged_protocol_witness_for_").is_none());
    assert!(swift_call_name("protocol_witness_for_FixtureApp").is_none());
}

#[test]
fn printed_protocol_witness_accessor_and_initializer_normalize() {
    // `protocol witness for Swift.Hashable.hashValue.getter : Swift.Int in
    // conformance __C.NSURLResourceKey : Swift.Hashable in __C_Synthesized`:
    // the `.getter` tag is a trailing column, never part of the member.
    let getter = call(
        "protocol_witness_for_Swift_Hashable_hashValue_getter_Swift_Int_in_conformance___C_NSURLResourceKey_Swift_Hashable_in___C_Synthesized",
    );
    assert_eq!(getter.path, "NSURLResourceKey.hashValue");
    assert_eq!(getter.owner.as_deref(), Some("NSURLResourceKey"));
    assert_eq!(getter.member, "hashValue");
    assert_eq!(getter.module, "Swift");
    assert_eq!(getter.kind, SwiftCallKind::Thunk);
    assert!(
        getter
            .evidence
            .contains("conformance `NSURLResourceKey : Swift.Hashable in __C_Synthesized`"),
        "{}",
        getter.evidence
    );

    // `protocol witness for Swift.RawRepresentable.__allocating_init(rawValue:
    // A.RawValue) -> A? in conformance __C.CIContextOption :
    // Swift.RawRepresentable in __C_Synthesized` flattens
    // `__allocating_init` to the `allocating` and `init` columns; the
    // member is normalized to `init`.
    let initializer = call(
        "protocol_witness_for_Swift_RawRepresentable___allocating_init_rawValue_A_RawValue_A_in_conformance___C_CIContextOption_Swift_RawRepresentable_in___C_Synthesized",
    );
    assert_eq!(initializer.path, "CIContextOption.init");
    assert_eq!(initializer.owner.as_deref(), Some("CIContextOption"));
    assert_eq!(initializer.member, "init");
    assert_eq!(initializer.module, "Swift");
    assert!(
        initializer
            .evidence
            .contains("requirement `RawRepresentable.init`"),
        "{}",
        initializer.evidence
    );
    assert!(
        initializer
            .evidence
            .contains("conformance `CIContextOption : Swift.RawRepresentable in __C_Synthesized`"),
        "{}",
        initializer.evidence
    );
}

#[test]
fn demangled_protocol_witness_thunk_text_uses_the_conforming_type() {
    let text = "merged protocol witness for FixtureApp.FixtureProto.run(value: Swift.Int) -> () in conformance FixtureApp.Entry : FixtureApp.FixtureProto in FixtureApp";
    let decoded =
        super::swift_runtime::witness_text_call(text, text, text).expect("witness thunk text");
    assert_eq!(decoded.path, "Entry.run");
    assert_eq!(decoded.kind, SwiftCallKind::Thunk);
    assert!(decoded.is_thunk);
    assert!(decoded.is_static);
    assert_eq!(decoded.module, "FixtureApp");
    assert_eq!(decoded.owner.as_deref(), Some("Entry"));
    assert_eq!(decoded.member, "run");
    assert!(
        decoded.evidence.contains("merged protocol witness thunk"),
        "{}",
        decoded.evidence
    );
    assert!(
        decoded.evidence.contains("requirement `FixtureProto.run`"),
        "{}",
        decoded.evidence
    );
    assert!(
        decoded
            .evidence
            .contains("conformance `FixtureApp.Entry : FixtureApp.FixtureProto in FixtureApp`"),
        "{}",
        decoded.evidence
    );
    assert!(
        decoded
            .evidence
            .contains("signature `(value: Swift.Int) -> ()`"),
        "{}",
        decoded.evidence
    );

    let objc = "merged protocol witness for Swift.Hashable.hash(into: inout Swift.Hasher) -> () in conformance __C.FixtureClass : Swift.Hashable in __C_Synthesized";
    let decoded =
        super::swift_runtime::witness_text_call(objc, objc, objc).expect("objc witness thunk text");
    assert_eq!(decoded.path, "FixtureClass.hash");
    assert_eq!(decoded.module, "Swift");
    assert_eq!(decoded.owner.as_deref(), Some("FixtureClass"));
    assert_eq!(decoded.member, "hash");
    assert!(
        decoded
            .evidence
            .contains("conformance `FixtureClass : Hashable in __C_Synthesized`"),
        "{}",
        decoded.evidence
    );

    // A typed accessor witness: `.getter` is dropped and the declared type
    // is kept in the evidence.
    let getter = "protocol witness for Swift.Hashable.hashValue.getter : Swift.Int in conformance __C.NSURLResourceKey : Swift.Hashable in __C_Synthesized";
    let decoded = super::swift_runtime::witness_text_call(getter, getter, getter)
        .expect("accessor witness thunk text");
    assert_eq!(decoded.path, "NSURLResourceKey.hashValue");
    assert_eq!(decoded.owner.as_deref(), Some("NSURLResourceKey"));
    assert_eq!(decoded.member, "hashValue");
    assert!(
        decoded.evidence.contains("requirement `Hashable.hashValue`"),
        "{}",
        decoded.evidence
    );
    assert!(
        decoded.evidence.contains("signature `: Swift.Int`"),
        "{}",
        decoded.evidence
    );
    assert!(
        decoded
            .evidence
            .contains("conformance `NSURLResourceKey : Hashable in __C_Synthesized`"),
        "{}",
        decoded.evidence
    );

    // `__allocating_init` is normalized to `init`.
    let init = "protocol witness for Swift.RawRepresentable.__allocating_init(rawValue: A.RawValue) -> A? in conformance __C.CIContextOption : Swift.RawRepresentable in __C_Synthesized";
    let decoded = super::swift_runtime::witness_text_call(init, init, init)
        .expect("initializer witness thunk text");
    assert_eq!(decoded.path, "CIContextOption.init");
    assert_eq!(decoded.owner.as_deref(), Some("CIContextOption"));
    assert_eq!(decoded.member, "init");
    assert!(
        decoded.evidence.contains("requirement `RawRepresentable.init`"),
        "{}",
        decoded.evidence
    );
    assert!(
        decoded
            .evidence
            .contains("signature `(rawValue: A.RawValue) -> A?`"),
        "{}",
        decoded.evidence
    );

    // A generic parameter placeholder in the conformance type is not a
    // conforming type: the protocol path is used instead.
    let generic = "protocol witness for Swift.Hashable.hash(into: inout Swift.Hasher) -> () in conformance Swift.Array<A> : Swift.Hashable in Swift";
    let decoded = super::swift_runtime::witness_text_call(generic, generic, generic)
        .expect("generic conformance witness text");
    assert_eq!(decoded.path, "Hashable.hash");
    assert_eq!(decoded.owner.as_deref(), Some("Hashable"));
    assert!(
        decoded
            .evidence
            .contains("conformance `Array<A> : Hashable in Swift`"),
        "{}",
        decoded.evidence
    );

    // The raw witness-thunk mangling (`...TW`: `protocol witness for ...
    // in conformance ...`) demangles to the same requirement form and
    // names the conforming type (`FixtureKit.Panel`).
    let raw = call("$s10FixtureKit5PanelCAA5ThingA2aDP02doD0yyFTW");
    assert_eq!(raw.path, "Panel.doThing");
    assert_eq!(raw.kind, SwiftCallKind::Thunk);
    assert!(raw.is_thunk);
    assert_eq!(raw.module, "FixtureKit");
    assert_eq!(raw.owner.as_deref(), Some("Panel"));
    assert_eq!(raw.member, "doThing");
    assert!(
        raw.evidence.contains("signature `() -> ()`"),
        "{}",
        raw.evidence
    );
}
