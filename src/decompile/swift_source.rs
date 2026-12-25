//! Swift-language pseudocode for Swift-compiled functions (Objective-C
//! source layer).
//!
//! A function whose own symbol is a Swift callable of an application
//! module, and whose emitted text is the generic emitter's C, is rewritten
//! into Swift source form:
//!
//! * the header `T Name(params) {` becomes `func <Swift path>(...) {`
//!   from the function's Swift symbol (`crate::swift_names::function` on
//!   the raw mangling, or the readable identifier the Swift name layer
//!   printed: `AppDelegate_showPanel` is `AppDelegate.showPanel`). A
//!   parameter carries its label and type only when the symbol states
//!   them; otherwise the ABI register names the C header printed stand in
//!   without an invented type;
//! * declarations become `let name = ...`, `let name: T = ...` or
//!   `var name: T` with Swift type spellings (`swift_expr::swift_type`);
//!   synthesized `struct s_<addr>_<n>` preambles and
//!   `extern uint64_t direct_field_offset_for_...;` runs are dropped;
//! * stored-property offset symbols of the function's own class
//!   (`direct_field_offset_for_Owner_field...`, the owner run matching the
//!   function symbol's module and context) become `self.field`;
//!   another class's offset becomes `offset_field` (never `self.`);
//! * `*(T*)(x)` becomes `x.pointee` and `(T)x` becomes `T(x)` through
//!   `swift_expr::swift_expr`; `->` becomes `.`;
//! * implicit Swift runtime calls with no used result are removed
//!   (`swift_bridgeObjectRetain/Release`, `swift_retain/release`,
//!   `swift_beginAccess/endAccess`, `swift_isUniquelyReferenced*`,
//!   `swift_unknownObjectWeakDestroy/Assign`, `objc_retain/release`,
//!   `swift_once`); a bare `__trap()` becomes `fatalError()` (a real trap
//!   is not hidden);
//! * standard-library and Foundation calls printed from generic mangled
//!   symbols are spelled by the member name the symbol states
//!   (`_sSlsE9dropFirst...` → `dropFirst(...)`,
//!   `_ss17_NativeDictionaryV8setValue...` → `setValue(...)`); a name that
//!   cannot be read stays as printed;
//! * Objective-C message sends whose receiver class the Objective-C
//!   source layer resolved (`objc_messages::sends`) become Swift member
//!   calls with the SDK table's property or argument labels
//!   (`swift_expr::objc_selector_swift`): `receiver.foo(arg)`,
//!   `receiver.base(first: a, second: b)`, `receiver.property = value`.
//!   A send the class or SDK table does not settle stays as printed;
//! * `__result_rdx()`-style placeholders become `result_rdx`, flag
//!   predicates keep their operands (`overflow_add64(a, b)`), and hidden
//!   Swift small-string immediates decode to string literals when their
//!   bytes are printable text;
//! * a printed mangled Swift entity used as a value (an enum case's
//!   constructor witness `_s<module>...FWC`, an application global
//!   `_s<module>..._Wz`) is spelled by the runtime table and name layer
//!   (`DispatchQoS.QoSClass.userInitiated`, `Foo.shared`); an unreadable
//!   mangling stays as printed;
//! * a bare statement that is only a pure expression with no effect
//!   (`X.self`, `Type.member` such as an enum case or a class constant:
//!   `DispatchWorkItemFlags.self`, `DispatchQoS.unspecified`) is removed,
//!   and a self-assignment (`x = x`, `var_50.field_0 = var_50.field_0`)
//!   writes nothing.
//!
//! Provenance: every rewritten line's tokens cite the union of the origins
//! of the C line's tokens (the whole line was rewritten from that line; a
//! token that keeps a C token's spelling keeps its `EntityRef` and
//! assumption id). A dropped line's origins are merged into the next kept
//! line, or into the last kept line when the function ends. Every
//! instruction the C text cited stays cited, so `provenance::uncited` stays
//! clear.
//!
//! Nothing is matched by application name, path, address or expected
//! text: the Swift symbol, the field-offset owners, the receiver classes
//! and the selector labels all come from the image's own symbols and the
//! built-in `objc_api` table. A function whose symbol the tables do not
//! name as a Swift callable of an application module, or whose text has no
//! C function header, is left untouched.

use super::calls::{CallTable, CalleeSource, TableName};
use super::hir::Function as HirFunction;
use super::objc_api;
use super::objc_messages::{Receiver, sends};
use super::origin::{Basis, OriginId, OriginTable};
use super::swift_expr::{self, SwiftSelectorForm};
use super::tokens::{EntityRef, Token, TokenKind};
use super::{Decompilation, SourceLine};
use crate::swift_names::{self, SwiftNameKind, SwiftSymbol};
use std::collections::{BTreeMap, BTreeSet};

/// Longest line text rewritten; longer lines stay as printed.
const MAX_LINE: usize = 64 * 1024;

/// Replace the pseudocode of a Swift-compiled function with Swift source
/// text. Returns `false` and leaves `decompilation` untouched when the
/// function is not Swift or its text carries no C function header.
pub fn render(
    function: &mut HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    decompilation: &mut Decompilation,
) -> bool {
    let Some(lines) = rewrite(function, calls, callees, &decompilation.lines) else {
        return false;
    };
    decompilation.lines = lines;
    true
}

/// Rewrite the emitted lines of a Swift function, or `None`.
fn rewrite(
    function: &mut HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    lines: &[SourceLine],
) -> Option<Vec<SourceLine>> {
    let header_index = lines
        .iter()
        .position(|line| is_function_header(&line.text))?;
    let header_line = &lines[header_index];
    let (printed_name, params) = parse_c_header(&header_line.text)?;
    let entry = entry_of(callees, function, &printed_name)?;
    // The self-field pass first: the function's own HIR, raw symbol and
    // the emitted lines prove `self.field` for the Swift self register,
    // its spills and copies, and the owned field offsets.
    let mut working: Vec<SourceLine> = lines.to_vec();
    if !entry.raw.is_empty()
        && let Some(evidence) = super::swift_self_fields::evidence_with_lines(
            function, &entry.raw, "", callees, &working,
        )
    {
        super::swift_self_fields::rewrite_lines(&mut working, &evidence);
    }
    // A stack slot written once with a plain local is that local when it
    // is read back; the reload is not a Swift expression of its own.
    super::swift_spills::rewrite_spill_reads(&mut working);
    let self_register = self_register(function, &entry);
    let self_spills = self_spills(&working, self_register);
    let self_copies = self_copies(&working, &self_spills);
    let import_vars = import_variables(&working, callees);
    let instance_vars = instance_variables(lines, callees);
    let (param_decls, mut param_names) = swift_parameter_mapping(&entry, &entry.symbol, &params);
    // The self register names `self` in the body of a method (it is not a
    // parameter but the receiver).
    param_names
        .entry(self_register.to_owned())
        .or_insert_with(|| "self".to_owned());
    // A local assigned once directly from the self register (a reload of
    // a dropped prologue self save the spill pass resolved to `r13`/`x20`)
    // is an alias of `self`: its uses spell `self` directly
    // (`self.modeControl` rather than `(v13 + self.modeControl)`).
    for alias in self_register_aliases(&working, self_register) {
        param_names
            .entry(alias)
            .or_insert_with(|| "self".to_owned());
    }
    let suppress_globals = selector_reference_globals(&working, callees);
    let raw_callees = callee_raw_names(lines, callees);
    let facts = Facts {
        entry: &entry,
        printed_name: &printed_name,
        abi_params: &params,
        self_register,
        self_spills,
        self_copies,
        sends: send_classes(function, calls, callees),
        import_vars,
        reassigned: reassigned_names(&working),
        callees,
        send_facts: super::objc_messages::send_facts(function, calls, callees),
        class_vars: class_variables(&working),
        instance_vars,
        locals: local_types(&working),
        line_sends: std::cell::RefCell::new(Vec::new()),
        param_decls,
        param_names,
        module_name: entry.symbol.module.clone(),
        suppress_globals,
        raw_callees,
    };
    let mut origins = std::mem::take(&mut function.origins);
    let mut result = rewrite_all(
        &working,
        header_index,
        &facts,
        &mut origins,
        function.insns.len() as u32,
    );
    if let Some(lines) = result.as_mut() {
        inline_selector_slots(lines, &mut origins);
    }
    function.origins = origins;
    result
}

// ---------------------------------------------------------------------------
// The function's own Swift symbol
// ---------------------------------------------------------------------------

/// The Swift callable a function's own symbol names.
struct Entry {
    symbol: SwiftSymbol,
    /// The raw symbol spelling when the tables hand it over (`_$s...`).
    raw: String,
    /// An `@objc` thunk: enters in the Objective-C ABI (`self` in `rdi` /
    /// `x0`, `_cmd` in `rsi` / `x1`), not the Swift register convention.
    objc_thunk: bool,
    /// Whether the symbol states the parameter list (a parsed Swift
    /// function, including a zero-parameter `...yyF` method: Swift then
    /// takes no ABI argument registers). A readable identifier or a
    /// specialization fallback says nothing about the arity, so the header
    /// prints labelled-unknown placeholders (`_: /* unknown */`) for the
    /// ABI argument slots the C header shows, never register names.
    params_known: bool,
}

impl Entry {
    fn from_raw(raw: &str) -> Option<Self> {
        if !swift_names::is_swift_symbol(raw) {
            return None;
        }
        // A parsed callable carries its parameter list (an empty one for a
        // zero-parameter function); the metadata-code fallback below has no
        // statement of its arity.
        let (symbol, params_known) = match swift_names::function(raw) {
            Some(symbol) => (symbol, true),
            None => {
                // Compiler-generated Swift code symbols that are not source
                // callables: value witnesses (`Vwst`, `Vwxx`, ...), metadata
                // accessors (`Ma`), method lookup / metadata completion /
                // witness table accessors and outlined value-witness operations.
                let symbol = swift_names::symbol(raw)?;
                let callable = match symbol.kind {
                    SwiftNameKind::TypeMetadataAccessor => true,
                    SwiftNameKind::Metadata => {
                        const METADATA_CODE_TAGS: &[&str] = &[
                            "methodLookup",
                            "objcMetadataUpdate",
                            "typeMetadataInstantiation",
                            "typeMetadataCompletion",
                            "protocolWitnessTableAccessor",
                            "baseWitnessTable",
                            "outlinedInitWithCopy",
                            "outlinedInitWithTake",
                            "outlinedAssignWithTake",
                            "outlinedConsume",
                            "outlinedAssignWithCopy",
                            "outlinedDestroy",
                            "outlinedCopy",
                            "getEnumTagSinglePayload",
                            "storeEnumTagSinglePayload",
                            "getEnumTag",
                            "destructiveProjectEnumData",
                            "destructiveInjectEnumTag",
                            "initializeBufferWithCopyOfBuffer",
                            "destroy",
                            "initializeWithCopy",
                            "assignWithCopy",
                            "initializeWithTake",
                            "assignWithTake",
                        ];
                        METADATA_CODE_TAGS.iter().any(|tag| {
                            symbol.name == *tag || symbol.name.ends_with(&format!(".{tag}"))
                        }) || symbol.name.ends_with("ValueWitness")
                            || symbol.name.ends_with(".witness")
                            || symbol.signature == "witness"
                    }
                    _ => false,
                };
                if !callable {
                    return None;
                }
                (symbol, false)
            }
        };
        application_module(&symbol).then_some(Self {
            symbol,
            raw: raw.to_owned(),
            objc_thunk: raw.ends_with("FTo") || raw.ends_with("FToTm"),
            params_known,
        })
    }

    /// A Swift standard-library generic-specialization entry symbol
    /// (`_$sSTsSQ7ElementRpzrlE8containsySbABF..._Tg5`): Swift code compiled
    /// into the image. The member is the first length-prefixed lowercase
    /// identifier word of the mangling when the demangler leaves the thunk
    /// suffix undecoded.
    fn from_stdlib_raw(raw: &str) -> Option<Self> {
        if !swift_names::is_swift_symbol(raw) || raw.len() > 4096 {
            return None;
        }
        // Only a specialization or stdlib symbol (`STs...`, `Says...`,
        // `SS...`): the demangled text or the mangling proves Swift.
        let payload = raw.trim_start_matches('_').strip_prefix('$')?;
        let payload = payload
            .strip_prefix('s')
            .or_else(|| payload.strip_prefix('S'))?;
        let member = stdlib_raw_member(payload)?;
        let path = member.clone();
        Some(Self {
            raw: raw.to_owned(),
            objc_thunk: false,
            params_known: false,
            symbol: SwiftSymbol {
                kind: SwiftNameKind::Function,
                module: "Swift".to_owned(),
                context: Vec::new(),
                name: member.clone(),
                path,
                display: member.clone(),
                c_name: member.clone(),
                parameters: Vec::new(),
                result: None,
                is_static: false,
                signature: String::new(),
            },
        })
    }

    /// The type path of the class the function is an instance method of:
    /// `["AppDelegate"]`, `["Outer", "Inner"]`. `None` for a static method,
    /// a closure, a free function or a deinitializer of an unknown owner.
    fn owner_path(&self) -> Option<&[String]> {
        let symbol = &self.symbol;
        if symbol.is_static || symbol.context.is_empty() {
            return None;
        }
        let method = matches!(
            symbol.kind,
            SwiftNameKind::Function
                | SwiftNameKind::Accessor
                | SwiftNameKind::Initializer
                | SwiftNameKind::Deinitializer
                | SwiftNameKind::Thunk
        );
        method.then_some(symbol.context.as_slice())
    }

    /// Whether a stored property whose printed owner run is `owner_run`
    /// belongs to this function's class: the owner run is the module and
    /// the type context joined by `_` (when the module is known, it must
    /// be the function's module; a readable entry carries no module, so
    /// the owner run must end in `_<owner path>`), and the offset is not
    /// a generic instantiation's.
    fn owns(&self, owner_run: &str, module: Option<&str>, generic: bool) -> bool {
        if generic {
            return false;
        }
        let Some(owner) = self.owner_path() else {
            return false;
        };
        let path = owner.join("_");
        if !self.symbol.module.is_empty() {
            return module == Some(self.symbol.module.as_str())
                && owner_run == format!("{}_{path}", self.symbol.module);
        }
        owner_run == path || owner_run.ends_with(&format!("_{path}"))
    }
}

/// The module is the program's Swift code, not the standard library, not a
/// framework, not the Clang-imported Objective-C pseudo-module.
fn application_module(symbol: &SwiftSymbol) -> bool {
    // A type the compiler imports from C has the `__C.` pseudo-module,
    // which `swift_names` strips: its metadata and witness functions have
    // an empty module and are rendered as Swift like the rest.
    !symbol.module.starts_with("Builtin")
}

/// The first length-prefixed lowercase identifier in a Swift mangling
/// body (`STsSQ7ElementRpzrlE8containsy...` → `contains`): the member
/// column of a generic specialization whose thunk suffix the demangler
/// leaves undecoded.
fn stdlib_raw_member(payload: &str) -> Option<String> {
    let bytes = payload.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let Ok(length) = payload[start..index].parse::<usize>() else {
            continue;
        };
        if !(3..=48).contains(&length) || index + length > bytes.len() {
            continue;
        }
        let word = &payload[index..index + length];
        // The length prefix fixes the word's end; the mangling's next
        // character may be a return/throws marker (`containsy...`).
        if bytes[index].is_ascii_lowercase()
            && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && word.bytes().any(|b| b.is_ascii_alphabetic())
        {
            return Some(word.trim_matches('_').to_owned()).filter(|w| !w.is_empty());
        }
        index += length;
    }
    None
}

/// The function's entry. The Swift name layer answers the readable
/// identifier (`AppDelegate_showPanel`); a raw spelling (`_$s...`) is used
/// when the tables print one.
fn entry_of(
    callees: &dyn CalleeSource,
    function: &HirFunction,
    printed_name: &str,
) -> Option<Entry> {
    // The raw symbol table spelling, when the source layer exposes it: it
    // carries the parameter labels and types the header prints.
    if let Some(raw) = callees.swift_raw_name(TableName::Function(function.entry))
        && let Some(entry) = Entry::from_raw(&raw).or_else(|| Entry::from_stdlib_raw(&raw))
    {
        return Some(entry);
    }
    for name in [
        callees.defined_name(function.entry),
        callees.name(function.entry),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(entry) = Entry::from_raw(&name).or_else(|| Entry::from_stdlib_raw(&name)) {
            return Some(entry);
        }
        if name.starts_with("_s") && name.len() > 3 && name.as_bytes()[2].is_ascii_alphanumeric() {
            // A printed mangled standard-library or thunk definition whose
            // `_$s` prefix became `_s`.
            let raw = format!("_${}", &name[1..]);
            if let Some(entry) = Entry::from_raw(&raw).or_else(|| Entry::from_stdlib_raw(&raw)) {
                return Some(entry);
            }
        }
        if let Some(entry) = readable_entry(&name) {
            return Some(entry);
        }
        // The Swift name layer respells a Swift callable's definition with
        // its own readable identifier; the printed header carries the same
        // name when the definition's name was not usable.
        if callees
            .swift_name(TableName::Function(function.entry), &name)
            .is_some()
            && let Some(entry) = readable_entry(printed_name)
        {
            return Some(entry);
        }
    }
    None
}

/// A readable Swift callable identifier the name layer printed
/// (`AppDelegate_showPanel`, `AppDelegate_showPanel_closure1`,
/// `AppDelegate_showPanel_closure1_forwarder`) parsed into a callable
/// without typed parameters or a result.
fn readable_entry(shown: &str) -> Option<Entry> {
    if shown.is_empty() || shown.len() > 160 || !shown.contains('_') {
        return None;
    }
    if !shown
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let columns: Vec<&str> = shown
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.len() < 2 {
        return None;
    }
    let owner = columns[0];
    if !owner.starts_with(|c: char| c.is_ascii_uppercase())
        || !owner.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let closure_tail = |index: usize| -> Option<&str> {
        columns
            .get(index)
            .filter(|column| column.starts_with("closure"))
            .copied()
    };
    let owned;
    let name = if columns.len() == 2 && is_member_column(columns[1]) {
        columns[1]
    } else if columns.len() == 3 && columns[1] == "deallocating" && columns[2] == "deinit" {
        "deinit"
    } else if columns.len() >= 3 && is_member_column(columns[1]) && columns[1] != "closure" {
        let tail = closure_tail(2)?;
        // `Owner_method_closureN` or `Owner_method_closureN_forwarder/merged`
        if columns.len() > 3 && !matches!(columns[3], "forwarder" | "merged") {
            return None;
        }
        owned = format!("{}_{}", columns[1], tail);
        owned.as_str()
    } else {
        return None;
    };
    let kind = if name.contains("closure") {
        SwiftNameKind::Closure
    } else if name == "deinit" {
        SwiftNameKind::Deinitializer
    } else {
        SwiftNameKind::Function
    };
    let path = format!("{owner}.{name}");
    let context = vec![owner.to_owned()];
    Some(Entry {
        raw: String::new(),
        objc_thunk: false,
        params_known: false,
        symbol: SwiftSymbol {
            kind,
            module: String::new(),
            context,
            name: name.to_owned(),
            path,
            display: name.to_owned(),
            c_name: shown.to_owned(),
            parameters: Vec::new(),
            result: None,
            is_static: false,
            signature: String::new(),
        },
    })
}

/// A readable Swift member column: camelCase, starting lowercase.
fn is_member_column(column: &str) -> bool {
    column.starts_with(|c: char| c.is_ascii_lowercase())
        && column.bytes().all(|b| b.is_ascii_alphanumeric())
        && column.len() <= 80
}

/// A printed field-offset identifier parsed into its columns.
struct PrintedField {
    /// The identifier's owner run (`Module_Owner`, `Outer_Inner`).
    owner_run: String,
    /// The module column, when the identifier has an owner run.
    module: Option<String>,
    /// The property name.
    field: String,
    generic: bool,
}

/// Parse a printed offset identifier
/// (`direct_field_offset_for_Module_Owner_field_in__HASH_Type`). The
/// printed identifier is lossy (`field_offset_identifier` and
/// `field_offset_display` document what survives).
fn field_of_printed(name: &str) -> Option<PrintedField> {
    if name.len() > 512 {
        return None;
    }
    // A public stored property has no file-private discriminator
    // (`direct_field_offset_for_Module_Owner_field_TypeColumns`): the
    // module column, the capitalized owner path and the lowercase property
    // are readable; the type columns follow the property.
    if !name.contains("_in_") {
        let rest = name.strip_prefix("direct_field_offset_for_")?;
        let columns: Vec<&str> = rest
            .split('_')
            .filter(|column| !column.is_empty())
            .collect();
        if columns.len() >= 3
            && columns[0].starts_with(|c: char| c.is_ascii_uppercase())
            && columns[0].bytes().all(|b| b.is_ascii_alphanumeric())
        {
            let mut owner_end = 1;
            while owner_end < columns.len()
                && columns[owner_end].starts_with(|c: char| c.is_ascii_uppercase())
                && columns[owner_end]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric())
            {
                owner_end += 1;
            }
            if owner_end < columns.len()
                && columns[owner_end].starts_with(|c: char| c.is_ascii_lowercase())
                && columns[owner_end]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric())
            {
                let module = columns[0];
                let owner = columns[1..owner_end].join("_");
                let field = columns[owner_end];
                return Some(PrintedField {
                    owner_run: format!("{module}_{owner}"),
                    module: Some(module.to_owned()),
                    field: field.to_owned(),
                    generic: false,
                });
            }
        }
    }
    let field = swift_names::field_offset_identifier(name, None)?;
    let display = swift_names::field_offset_display(name);
    let owner_run = match display {
        Some(display) => display.owner_run,
        None => field.owner.clone(),
    };
    let module = if field.module.is_empty() {
        None
    } else {
        Some(field.module.clone())
    };
    Some(PrintedField {
        owner_run,
        module,
        field: field.field,
        generic: field.generic,
    })
}

// ---------------------------------------------------------------------------
// Rewrite facts
// ---------------------------------------------------------------------------

struct Facts<'a> {
    entry: &'a Entry,
    printed_name: &'a str,
    abi_params: &'a [String],
    self_register: &'static str,
    /// Stack slots the function stored the self register into and reads
    /// back (`rsp - 0x68`): copies of `self` the text itself shows.
    self_spills: Vec<String>,
    /// Locals the text assigned only from a self spill slot or another
    /// such local (`v70`).
    self_copies: Vec<String>,
    /// Selector → receiver classes of every send of the function.
    sends: BTreeMap<String, Vec<Option<String>>>,
    /// Locals loaded from an Objective-C global object pointer
    /// (`uint64_t v1 = ... &NSApp ...;` → `NSApp` is `NSApplication *`):
    /// variable → class name.
    import_vars: BTreeMap<String, String>,
    /// Names the function assigns after a declaration (`name = ...` or
    /// `name[...] = ...` as a statement): their declaration is `var`.
    reassigned: BTreeSet<String>,
    callees: &'a dyn CalleeSource,
    /// Receiver class facts of every message send, by call instruction.
    send_facts: Vec<super::objc_messages::SendFact>,
    /// Locals holding a class object (`let v12 = NSMenuItem.class`):
    /// variable → class name.
    class_vars: BTreeMap<String, String>,
    /// Locals holding an instance of a class (`v1` from `objc_alloc...`,
    /// `v2` from `v1.init`, `var_48 = v2`): variable → class name.
    instance_vars: BTreeMap<String, String>,
    /// Local variable → printed C type words of its declaration
    /// (`uint64_t v1` → `uint64_t`).
    locals: BTreeMap<String, String>,
    /// Receiver facts of the message sends printed on the line being
    /// rewritten, in that line's order (set by `rewrite_all`).
    line_sends: std::cell::RefCell<Vec<super::objc_messages::SendFact>>,
    /// The function's Swift module name (`FixtureApp`).
    module_name: String,
    /// Synthetic `g_<hex>` globals on lines that hold an Objective-C
    /// message send or `objc_msgSend` stub call: the selector/Method
    /// reference argument, removed with its call so no raw `#selector`
    /// spelling is invented for an unbound `SEL` word.
    suppress_globals: BTreeSet<String>,
    /// Printed callee token text → raw symbol (`_$s...`) of the call
    /// target, from the line tokens' `EntityRef::Address` and the callee
    /// source's raw symbol table. Lets a printed name the columns do not
    /// spell (a Clang-class extension, a thunk spelling) be read from its
    /// mangling (`callee_raw_names`, `raw_callee_path`, `raw_callee_call`).
    raw_callees: BTreeMap<String, String>,
    /// The Swift header's parameter declarations (labels and types where
    /// the symbol states them; ABI register names are not shown).
    param_decls: Vec<String>,
    /// ABI register name → Swift parameter name (`rdi` → `arg0`,
    /// `rdi` → `self` for an `@objc` thunk's ObjC receiver).
    param_names: BTreeMap<String, String>,
}

impl Facts<'_> {
    /// The class of a send with `selector`: the one class when every send
    /// of that selector has the same known receiver class.
    fn send_class(&self, selector: &str) -> Option<&str> {
        let classes = self.sends.get(selector)?;
        let first = classes.first()?.as_deref()?;
        classes
            .iter()
            .all(|class| class.as_deref() == Some(first))
            .then_some(first)
    }

    /// The receiver class the per-call send facts state for `selector`: the
    /// one class when every send fact of that selector names the same known
    /// class. Used when the line-level facts were not assigned (a rewritten
    /// expression rendered on its own, or a line whose printed calls the
    /// matcher did not attach); a selector with mixed or unknown classes
    /// gives `None` rather than a guess.
    fn send_fact_class(&self, selector: &str) -> Option<&str> {
        let mut found: Option<&str> = None;
        for fact in &self.send_facts {
            if fact.selector != selector {
                continue;
            }
            let class = fact.class.as_deref()?;
            if let Some(existing) = found
                && existing != class
            {
                return None;
            }
            found = Some(class);
        }
        found
    }

    /// Whether the per-call send facts state `selector` goes to a class
    /// object (a class method), when every send fact of the selector agrees.
    fn send_fact_class_method(&self, selector: &str) -> Option<bool> {
        let mut found: Option<bool> = None;
        for fact in &self.send_facts {
            if fact.selector != selector {
                continue;
            }
            if let Some(existing) = found
                && existing != fact.class_method
            {
                return None;
            }
            found = Some(fact.class_method);
        }
        found
    }
}

/// The Swift `self` register from the calling convention the function's
/// calls use: x86-64 Swift methods read `self` from `r13`, AArch64 ones
/// from `x20`. Without a call, the register names of the function's own
/// variables decide.
fn self_register(function: &HirFunction, entry: &Entry) -> &'static str {
    use super::hir::Op;
    use crate::ir::CallConvention;
    let mut convention = None;
    for value in &function.values {
        if let Op::Call(site) = &value.op
            && let Some(found) = site.convention
        {
            convention = Some(found);
            break;
        }
    }
    let arm = match convention {
        Some(CallConvention::Aapcs64) => true,
        Some(CallConvention::SysvAmd64) => false,
        _ => {
            let mut arm = false;
            let mut x86 = false;
            for var in &function.vars {
                if let crate::ssa::Variable::Register { root } = &var.variable {
                    if root == "x0" || root == "x20" {
                        arm = true;
                    }
                    if root == "rdi" || root == "r13" {
                        x86 = true;
                    }
                }
            }
            arm && !x86
        }
    };
    if entry.objc_thunk {
        // Objective-C ABI: the receiver is the first argument register.
        if arm { "x0" } else { "rdi" }
    } else if arm {
        "x20"
    } else {
        "r13"
    }
}

/// Stack slots the printed code stores the self register into
/// (`*(uint64_t*)(rsp - 0x68) = r13;`): a load of such a slot is a copy of
/// `self`, proved by the text itself.
fn self_spills(lines: &[SourceLine], register: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        let text = line.text.trim();
        let Some((lhs, rhs)) = text.split_once(" = ") else {
            continue;
        };
        if rhs.trim().trim_end_matches(';').trim() != register {
            continue;
        }
        let lhs = lhs.trim();
        for prefix in ["*(uint64_t*)(", "*(uint64_t *)("] {
            if let Some(inner) = lhs
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(')'))
            {
                let inner = inner.trim().to_owned();
                if !inner.is_empty() && !out.contains(&inner) {
                    out.push(inner);
                }
            }
        }
    }
    out
}

/// Locals the printed code assigns from a stack copy of `self`
/// (`uint64_t v70 = *(uint64_t*)(rsp - 0x68);`), repeatedly for chains
/// of copies. The text itself proves the copy.
fn self_copies(lines: &[SourceLine], spills: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let spill_loads: Vec<String> = spills
        .iter()
        .flat_map(|slot| {
            [
                format!("*(uint64_t*)({slot})"),
                format!("*(uint64_t *)({slot})"),
            ]
        })
        .collect();
    for _ in 0..4 {
        let mut changed = false;
        for line in lines {
            let text = line.text.trim();
            let Some((lhs, rhs)) = text.split_once(" = ") else {
                continue;
            };
            let rhs = rhs.trim().trim_end_matches(';').trim();
            let from_self =
                spill_loads.iter().any(|load| load == rhs) || names.iter().any(|name| name == rhs);
            if !from_self {
                continue;
            }
            let name = lhs.split_whitespace().last().unwrap_or("");
            let name = name.trim_start_matches('*');
            if is_decl_name(name) && name != "self" && !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    names
}

/// Locals assigned once directly from the self register (`uint64_t v13 =
/// r13;`, `uint64_t v2 = x20;`): immutable aliases of `self` whose uses
/// spell `self`.
fn self_register_aliases(lines: &[SourceLine], register: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in lines {
        let Some((lhs, rhs)) = line.text.trim().split_once(" = ") else {
            continue;
        };
        if rhs.trim().trim_end_matches(';').trim() != register {
            continue;
        }
        let name = lhs
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_start_matches('*');
        if is_decl_name(name)
            && name != "self"
            && !names.iter().any(|known| known == name)
            && assignment_count(lines, name) == 1
        {
            names.push(name.to_owned());
        }
    }
    names
}

/// How many lines assign to `name` as their target (`T name = rhs;`,
/// `name = rhs;`): a local assigned exactly once is an immutable alias.
fn assignment_count(lines: &[SourceLine], name: &str) -> usize {
    lines
        .iter()
        .filter(|line| {
            let Some((lhs, _)) = line.text.trim().split_once(" = ") else {
                return false;
            };
            lhs.split_whitespace()
                .last()
                .unwrap_or("")
                .trim_start_matches('*')
                == name
        })
        .count()
}

/// Selector → receiver classes of every send, from the Objective-C source
/// layer's receiver analysis.
fn send_classes(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
) -> BTreeMap<String, Vec<Option<String>>> {
    let mut out: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
    let (found, _) = sends(function, calls, callees);
    for send in found {
        let class = match &send.receiver {
            Receiver::Unknown => None,
            other => other.class().map(str::to_owned),
        };
        out.entry(send.selector.clone()).or_default().push(class);
    }
    out
}

/// The class an imported Objective-C global object pointer names
/// (`NSApp` → `NSApplication`), through the built-in declaration table.
fn global_object_class(name: &str) -> Option<String> {
    let declared = objc_api::global(name)?;
    let ty = declared.returns.trim();
    let ty = ty.strip_suffix('*').unwrap_or(ty).trim();
    (objc_api::is_known_type(ty)).then(|| ty.to_owned())
}

/// Locals the printed C lines load from an Objective-C global object
/// pointer: `uint64_t v1 = *(uint64_t*)&NSApp /* ... */;` proves `v1` is
/// the `NSApplication` the table declares for `NSApp`. The text and the
/// table are the evidence.
fn import_variables(lines: &[SourceLine], _callees: &dyn CalleeSource) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let text = line.text.as_str();
        let Some((lhs, rhs)) = text.split_once(" = ") else {
            continue;
        };
        let name = lhs
            .trim()
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_start_matches('*');
        if !is_decl_name(name) {
            continue;
        }
        for (at, _) in rhs.match_indices('&') {
            let after = &rhs[at + 1..];
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            let global = &after[..end];
            if let Some(class) = global_object_class(global) {
                out.insert(name.to_owned(), class);
                break;
            }
        }
    }
    out
}

/// Synthetic `g_<hex>` globals printed on lines that hold an Objective-C
/// message send or stub call: the `SEL`/Method argument of the send. The
/// member call the line becomes does not spell them (`setTarget:` →
/// `target =`), so a bare `g_<hex>` stays as a comment-only token instead
/// of becoming a guessed `#selector`.
fn selector_reference_globals(
    lines: &[SourceLine],
    callees: &dyn CalleeSource,
) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for line in lines {
        let text = line.text.as_str();
        if !text.contains("objc_msgSend") {
            continue;
        }
        let bytes = text.as_bytes();
        let mut index = 0usize;
        while index + 2 < bytes.len() {
            if bytes[index] == b'g' && bytes[index + 1] == b'_' {
                let mut end = index + 2;
                while end < bytes.len() && (bytes[end].is_ascii_hexdigit()) {
                    end += 1;
                }
                let name = &text[index..end];
                let valid = name.len() >= 8
                    && name.len() <= 18
                    && !bytes
                        .get(end)
                        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
                if valid
                    && let Ok(address) = u64::from_str_radix(&name[2..], 16)
                    && callees.objc_selector(address).is_some()
                {
                    out.insert(name.to_owned());
                }
                index = end.max(index + 1);
                continue;
            }
            index += 1;
        }
    }
    out
}

/// Printed callee name → raw symbol (`_$s...`) of the call target, for
/// every `Function` token that names an address on the printed lines. The
/// callee source's raw symbol table (`swift_raw_name`) answers by address;
/// only Swift manglings (`is_swift_symbol`) are kept. The first spelling of
/// a printed name wins.
fn callee_raw_names(lines: &[SourceLine], callees: &dyn CalleeSource) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        for token in &line.tokens {
            if token.kind != TokenKind::Function {
                continue;
            }
            let Some(EntityRef::Address { address }) = token.entity else {
                continue;
            };
            let start = token.start as usize;
            let end = start.saturating_add(usize::from(token.len));
            let Some(name) = line.text.get(start..end) else {
                continue;
            };
            if name.is_empty() || name.len() > 400 || out.contains_key(name) {
                continue;
            }
            let Some(raw) = callees.swift_raw_name(TableName::Function(address)) else {
                continue;
            };
            if swift_names::is_swift_symbol(&raw) {
                out.insert(name.to_owned(), raw);
            }
        }
    }
    out
}

/// Locals a printed line initializes with the class object of an
/// Objective-C class reference: `uint64_t v12 = objc_opt_self(g_100053320
/// /* NSMenuItem */);` or the class-reference load `v12 = *(uint64_t*)&...
/// /* NSMenuItem */`: the class-reference comment the emitter prints names
/// the class, and the call or load names the class object.
fn class_variables(lines: &[SourceLine]) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let text = line.text.trim();
        let Some((lhs, rhs)) = text.split_once(" = ") else {
            continue;
        };
        let name = lhs
            .trim()
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_start_matches('*');
        if !is_decl_name(name) {
            continue;
        }
        let rhs = rhs.trim().trim_end_matches(';').trim_end();
        if let Some(class) = out.get(rhs).cloned() {
            out.insert(name.to_owned(), class);
            continue;
        }
        let is_class = rhs.starts_with("objc_opt_self(")
            || rhs.starts_with("objc_opt_class(")
            || rhs.contains('&'); // class reference load
        if !is_class {
            continue;
        }
        if let Some((_, rest)) = rhs.split_once("/* ") {
            let class = rest.split(" */").next().unwrap_or("").trim();
            if !class.is_empty()
                && class
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && class.starts_with(|c: char| c.is_ascii_uppercase())
            {
                out.insert(name.to_owned(), class.to_owned());
            }
        }
    }
    out
}

/// Locals holding an instance of an Objective-C class, in line order: an
/// allocator on a class reference (`let v1 = objc_allocWithZone(g_... /*
/// NSMenu */)`), an `init...` message whose receiver class is known
/// (`let v2 = objc_msgSend(v1, "init")`), and aliases of known locals
/// (`var_48 = v2`). The text and the class-reference comments are the
/// evidence; nothing is guessed for an unknown receiver.
fn instance_variables(
    lines: &[SourceLine],
    callees: &dyn CalleeSource,
) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let text = line.text.trim();
        let Some((lhs, rhs)) = text.split_once(" = ") else {
            continue;
        };
        let name = lhs
            .trim()
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_start_matches('*');
        if !is_decl_name(name) {
            continue;
        }
        let rhs = rhs.trim().trim_end_matches(';').trim_end();
        let class = if rhs.starts_with("objc_allocWithZone(")
            || rhs.starts_with("objc_alloc(")
            || rhs.starts_with("objc_opt_new(")
            || rhs.starts_with("objc_alloc_init(")
        {
            class_reference_name(rhs)
        } else if rhs.contains("direct_field_offset_for_") {
            // A load from a stored-property offset: the offset slot's
            // declared Swift type names the class (`FixtureApp.LaunchPanel`).
            line.text
                .split_once("/* 0x")
                .and_then(|(_, rest)| rest.split(" */").next())
                .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                .and_then(|address| callees.data_swift_field(address))
                .and_then(|field| {
                    let ty = field.field_type.trim();
                    let short = ty.rsplit('.').next().unwrap_or(ty).trim();
                    (short.starts_with(|c: char| c.is_ascii_uppercase())
                        && short
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                    .then(|| short.to_owned())
                })
        } else if let Some(args) = rhs
            .strip_prefix("objc_msgSend(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let args = split_args(args);
            let receiver = args.first().map(String::as_str).unwrap_or("");
            let selector = args.get(1).and_then(|arg| string_literal(arg));
            match selector.as_deref() {
                Some(sel) if sel == "init" || sel.starts_with("initWith") => {
                    out.get(receiver).cloned()
                }
                _ => None,
            }
        } else if let Some(inner) = rhs
            .strip_prefix("objc_retainAutoreleasedReturnValue(")
            .or_else(|| rhs.strip_prefix("objc_retain("))
            .or_else(|| rhs.strip_prefix("objc_claimAutoreleasedReturnValue("))
            .and_then(|rest| rest.strip_suffix(')'))
        {
            out.get(inner.trim()).cloned()
        } else {
            out.get(rhs).cloned()
        };
        if let Some(class) = class {
            out.insert(name.to_owned(), class);
        }
    }
    out
}

/// Local variable → printed C type words of its declaration (`uint64_t v1`
/// → `uint64_t`).
fn local_types(lines: &[SourceLine]) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let text = line.text.trim();
        let Some((lhs, _)) = text.split_once(" = ") else {
            continue;
        };
        let lhs = lhs.trim().trim_start_matches('*');
        let Some((ty, name)) = lhs.rsplit_once(char::is_whitespace) else {
            continue;
        };
        let name = name.trim();
        if !is_decl_name(name) {
            continue;
        }
        let ty = ty.trim();
        if ty.is_empty() || ty.starts_with("return") {
            continue;
        }
        out.insert(name.to_owned(), ty.to_owned());
    }
    out
}

/// Names assigned as plain statements (`name = ...`, `name[...] = ...`)
/// after their declaration: a Swift declaration of such a name is `var`.
fn reassigned_names(lines: &[SourceLine]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in lines {
        let text = line.text.trim();
        let Some(eq) = text.find(" = ") else {
            continue;
        };
        let lhs = text[..eq].trim();
        // An assignment statement's left side: an identifier, optionally
        // indexed (`v95[4]`). A declaration starts with a type word.
        let name_end = lhs
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(lhs.len());
        let name = &lhs[..name_end];
        if !is_decl_name(name) {
            continue;
        }
        let rest = lhs[name_end..].trim();
        let indexed = rest.starts_with('[') && rest.ends_with(']');
        if !rest.is_empty() && !indexed {
            continue;
        }
        out.insert(name.to_owned());
    }
    out
}

/// The type path without its leading module component
/// (`FixtureApp.AppItem` → `AppItem`, `FixtureApp.Outer.Inner` →
/// `Outer.Inner`; a single component is kept).
fn short_type_path(path: &str) -> String {
    // A generic type path keeps its arguments intact: the dots inside
    // `<...>` are not module separators (`Array<FixtureApp.Item>`
    // stays whole; `FixtureApp.Array<FixtureApp.Item>` drops only the
    // leading module).
    let first_dot = path.find('.');
    if let Some(dot) = first_dot
        && path.starts_with("__C.")
    {
        return path[dot + 1..].to_owned();
    }
    if let Some(lt) = path.find('<') {
        // The module (when present) precedes the first `<`; drop the
        // module prefix before it if there is one, keep the rest.
        let head = &path[..lt];
        if let Some(dot) = head.find('.') {
            return path[dot + 1..].to_owned();
        }
        return path.to_owned();
    }
    let parts: Vec<&str> = path.split('.').collect();
    if parts.len() >= 2 && parts[0] != "__C" {
        parts[1..].join(".")
    } else {
        path.to_owned()
    }
}

/// The short type a printed type metadata accessor names and whether it
/// is a `merged` accessor, or `None` when the name is not one or its
/// columns do not parse.
///
/// The plain accessor (`type_metadata_accessor_for_...`) and the `merged`
/// accessor (`merged_type_metadata_accessor_for_...`, the accessor
/// specialized for a type that is already complete) are both read by the
/// name layer's metadata heuristic.
fn metadata_accessor_short(name: &str) -> Option<(String, bool)> {
    let meta = swift_names::metadata_accessor_display(name)?;
    let merged = name
        .trim_start_matches('_')
        .starts_with("merged_type_metadata_accessor_for_");
    Some((short_type_path(&meta.type_path), merged))
}

/// Whether a rewritten argument of a merged metadata accessor is fixed
/// data of the accessor: the metadata request (`0`, `1`), a metatype
/// (`X.self`, the lazy cache variable of a type's metadata), a constant
/// address (`0x...`, `g_...`), with any trailing emitter comment ignored.
fn is_metadata_accessor_fixed(arg: &str) -> bool {
    let trimmed = without_comments(arg);
    let trimmed = trimmed.trim().trim_start_matches('&').trim_start();
    if trimmed == "0" || trimmed == "1" {
        return true;
    }
    if let Some(hex) = trimmed.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(rest) = trimmed.strip_prefix("g_") {
        return rest.len() >= 6 && rest.len() <= 16 && rest.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(base) = trimmed.strip_suffix(".self") {
        return !base.is_empty()
            && base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
    }
    false
}

/// `text` without its `/* ... */` comments.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        let Some(close) = rest[start + 2..].find("*/") else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start + 2 + close + 2..];
    }
    out.push_str(rest);
    out
}

/// The type printed by a metadata accessor's arguments
/// (`&lazy_cache_variable_for_type_metadata_for_X` → `X.self`), or `None`.
/// The lazy cache variable is the storage the accessor checks before it
/// builds the metadata: it names the same type as the accessor itself.
fn metadata_cache_argument_short(arg: &str) -> Option<String> {
    let trimmed = without_comments(arg);
    let trimmed = trimmed.trim().trim_start_matches('&').trim_start();
    if !trimmed.starts_with("lazy_cache_variable_for_type_metadata_for_")
        && !trimmed.starts_with("merged_lazy_cache_variable_for_type_metadata_for_")
    {
        return None;
    }
    let display = swift_names::type_metadata_display(trimmed)?;
    Some(format!(
        "{}.self",
        short_type_path(&display.metadata.type_path)
    ))
}

// ---------------------------------------------------------------------------
// The whole function
// ---------------------------------------------------------------------------

fn rewrite_all(
    lines: &[SourceLine],
    header_index: usize,
    facts: &Facts<'_>,
    origins: &mut OriginTable,
    instructions: u32,
) -> Option<Vec<SourceLine>> {
    let mut out: Vec<SourceLine> = Vec::with_capacity(lines.len() + 1);
    let mut pending: Vec<OriginId> = Vec::new();
    let mut in_struct = false;
    let mut in_extern = false;
    let mut opaque_run: Option<(String, Vec<OriginId>, usize)> = None;
    let mut used_facts: Vec<bool> = vec![false; facts.send_facts.len()];
    for (index, line) in lines.iter().enumerate() {
        if index == header_index {
            let header = swift_header(line, facts, origins, instructions);
            let mut header = header;
            attach_pending(&mut header, &mut pending, origins);
            out.push(header);
            continue;
        }
        let trimmed = line.text.trim();
        if is_opaque_statement(trimmed) {
            let lead = line.text.len() - line.text.trim_start().len();
            let indent = line.text[..lead].to_owned();
            let run = opaque_run.get_or_insert((indent, Vec::new(), 0));
            run.1.extend(line_origins(line));
            run.2 += 1;
            continue;
        }
        flush_opaque(&mut out, &mut opaque_run, origins);
        if index > header_index && is_frame_bookkeeping(trimmed) {
            pending.extend(line_origins(line));
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        if in_struct {
            if trimmed.ends_with("};") {
                in_struct = false;
            }
            pending.extend(line_origins(line));
            continue;
        }
        if is_struct_preamble(trimmed) {
            in_struct = !trimmed.ends_with("};");
            pending.extend(line_origins(line));
            continue;
        }
        if in_extern || trimmed.starts_with("extern ") {
            // File-scope `extern` declarations the emitter prints with the
            // function (Swift globals, offset symbols): dropped.
            in_extern = !trimmed.ends_with(';');
            pending.extend(line_origins(line));
            continue;
        }
        let lead = line.text.len() - line.text.trim_start().len();
        let indent = &line.text[..lead];
        if trimmed.starts_with("//") {
            match clean_comment(trimmed) {
                Some(comment) => {
                    let mut rewritten = comment_line(indent, &comment);
                    attach_pending(&mut rewritten, &mut pending, origins);
                    out.push(rewritten);
                }
                None => pending.extend(line_origins(line)),
            }
            continue;
        }
        if index < header_index {
            // Other code before the definition: kept as printed.
            let mut kept = line.clone();
            attach_pending(&mut kept, &mut pending, origins);
            out.push(kept);
            continue;
        }
        if index > header_index && line.text.contains("objc_msgSend") {
            // Fill the line's send facts from the function's sends in print
            // order: each printed `objc_msgSend(recv, "sel", ...)` of the
            // line takes the next unused fact with that selector. A stub
            // call offers every selector its identifier can spell, so the
            // recovered selector matches whether the printer kept or dropped
            // the trailing underscore.
            let mut sends = facts.line_sends.borrow_mut();
            sends.clear();
            for candidates in printed_message_selectors(&line.text) {
                let at =
                    if candidates.is_empty() {
                        facts
                            .send_facts
                            .iter()
                            .enumerate()
                            .position(|(i, _)| !used_facts[i])
                    } else {
                        candidates
                            .iter()
                            .find_map(|selector| {
                                facts.send_facts.iter().enumerate().position(|(i, fact)| {
                                    !used_facts[i] && fact.selector == *selector
                                })
                            })
                            .or_else(|| {
                                candidates.iter().find_map(|selector| {
                                    facts.send_facts.iter().enumerate().position(|(i, fact)| {
                                        !used_facts[i]
                                            && stub_selector_matches(&fact.selector, selector)
                                    })
                                })
                            })
                    };
                if let Some(at) = at {
                    used_facts[at] = true;
                    sends.push(facts.send_facts[at].clone());
                }
            }
        }
        match rewrite_line_text(line, trimmed, indent, facts) {
            LineOutcome::Drop => pending.extend(line_origins(line)),
            LineOutcome::Keep(text) => {
                let mut rebuilt = build_line(line, &text, origins);
                attach_pending(&mut rebuilt, &mut pending, origins);
                out.push(rebuilt);
            }
        }
    }
    if out.last().is_none_or(|line| line.text.trim() != "}") {
        out.push(SourceLine {
            text: "}".to_owned(),
            source: None,
            call_sites: Vec::new(),
            stack_accesses: Vec::new(),
            tokens: Vec::new(),
        });
    }
    if !pending.is_empty() {
        let origin = fold(origins, &pending);
        if let Some(target) = out.iter_mut().rev().find(|line| !line.tokens.is_empty()) {
            target.tokens.push(empty_token(origin));
        }
    }
    flush_opaque(&mut out, &mut opaque_run, origins);
    wrap_float_lane_locals(&mut out, origins);
    fold_small_string_words(&mut out, origins);
    drop_dead_self_aliases(&mut out, facts, origins);
    fold_allocated_initializers(&mut out, origins);
    inline_self_offset_stores(&mut out, origins);
    fold_alias_bindings(&mut out, origins);
    fold_slot_metatype_receivers(&mut out, origins);
    fold_metatype_self_receivers(&mut out, origins);
    drop_dead_selector_bindings(&mut out, origins);
    Some(out)
}

/// Fold a stack slot that only holds a metatype for a later receiver call:
/// `(rsp - 0x68).pointee = NSLayoutConstraint.self` followed (in the same
/// top-level block) by `(rsp - 0x68).pointee.activate(constraints: v261)`
/// is the receiver `NSLayoutConstraint.activate(constraints: v261)` (the
/// store is otherwise dead). Only a metatype chain (`Type.self`), a slot
/// mentioned exactly twice in the table (the store and the one receiver
/// read), top-level store and read with no control-flow line between them,
/// and a read followed by `.` are folded. The store line's origins move to
/// the line it folds into.
fn fold_slot_metatype_receivers(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    loop {
        let mut depths: Vec<i32> = Vec::with_capacity(lines.len());
        let mut depth = 0i32;
        for line in lines.iter() {
            depths.push(depth);
            depth += brace_depth_delta(&line.text);
        }
        let mut folded = false;
        for store in 0..lines.len() {
            let Some((slot, value)) = slot_metatype_store(&lines[store]) else {
                continue;
            };
            if depths[store] != 1 || !is_metatype_chain(&value) {
                continue;
            }
            // The slot must be named nowhere else than the store and one
            // receiver read (no second write, no address taken).
            let paren = format!("({slot})");
            let needle = format!("({slot}).pointee");
            let occurrences: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| {
                    (line.text.matches(paren.as_str()).count() > 0).then_some(index)
                })
                .collect();
            let [a, b] = occurrences.as_slice() else {
                continue;
            };
            if *a != store && *b != store {
                continue;
            }
            let use_index = if *a == store { *b } else { *a };
            if use_index <= store || depths[use_index] != 1 {
                continue;
            }
            if lines[store].text.matches(paren.as_str()).count() != 1
                || lines[use_index].text.matches(paren.as_str()).count() != 1
                || lines[use_index].text.matches(needle.as_str()).count() != 1
            {
                continue;
            }
            // No control-flow line may sit between the store and the read
            // at the function's top level (a branch could skip the store).
            let control = |text: &str| {
                let trimmed = text.trim_start();
                [
                    "if ", "else", "while ", "for ", "switch ", "case ", "do", "{", "}",
                ]
                .iter()
                .any(|word| trimmed.starts_with(word))
                    || trimmed.starts_with("// goto")
                    || trimmed.starts_with("// L_")
            };
            if (store + 1..use_index).any(|line| depths[line] != 1 || control(&lines[line].text)) {
                continue;
            }
            let use_line = &lines[use_index];
            // The read must be a receiver: followed by `.` and not on the
            // left side of an assignment.
            let Some(at) = use_line.text.find(&needle) else {
                continue;
            };
            let after = use_line.text.as_bytes().get(at + needle.len()).copied();
            if after != Some(b'.') {
                continue;
            }
            // Also fold `(slot).pointee.self.method(...)`: the `self` suffix
            // on a metatype receiver names the same type.
            let suffix_self = use_line.text[at + needle.len()..]
                .strip_prefix(".self.")
                .is_some();
            let consumed = if suffix_self {
                needle.len() + ".self".len()
            } else {
                needle.len()
            };
            if split_top_level_assign(use_line.text.trim())
                .is_some_and(|(lhs, _)| lhs.contains(needle.as_str()))
            {
                continue;
            }
            let receiver = value
                .strip_suffix(".self")
                .map(str::to_owned)
                .unwrap_or_default();
            if receiver.is_empty() {
                continue;
            }
            let new_text = format!(
                "{}{}{}",
                &use_line.text[..at],
                receiver,
                &use_line.text[at + consumed..]
            );
            let old = lines[use_index].clone();
            let dropped = lines.remove(store);
            let merged = fold(
                origins,
                &line_origins(&old)
                    .into_iter()
                    .chain(line_origins(&dropped))
                    .collect::<Vec<_>>(),
            );
            let mut rebuilt = build_line(&old, &new_text, origins);
            rebuilt.tokens.clear();
            rebuilt.tokens = map_tokens(&old, &new_text, merged);
            rebuilt
                .tokens
                .push(empty_token(fold(origins, &line_origins(&dropped))));
            lines[use_index - 1] = rebuilt;
            folded = true;
            break;
        }
        if !folded {
            break;
        }
    }
}

/// A static member call on a metatype spelled `Type.self.method(...)`:
/// Swift's `Type.method(...)` is the same static call. Only a capitalized
/// type chain (`NSLayoutConstraint.self.activate(`) is folded, so an
/// instance value's `.self` is never touched. The `.self` bytes are dropped
/// in place; token origins stay on the line.
fn fold_metatype_self_receivers(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    for index in 0..lines.len() {
        let old = lines[index].clone();
        let text = old.text.as_str();
        if !text.contains(".self.") {
            continue;
        }
        let mut new_text = String::with_capacity(text.len());
        let mut rest = text;
        let mut changed = false;
        while let Some(at) = rest.find(".self.") {
            let before = &rest[..at];
            let start = before
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .map_or(0, |pos| pos + 1);
            let chain = &before[start..];
            let capitalized = chain
                .rsplit('.')
                .next()
                .is_some_and(|part| part.starts_with(|c: char| c.is_ascii_uppercase()))
                && !chain.is_empty();
            new_text.push_str(before);
            if capitalized {
                // Drop the `.self` before the member call.
                new_text.push('.');
                rest = &rest[at + ".self.".len()..];
                changed = true;
            } else {
                new_text.push_str(".self.");
                rest = &rest[at + ".self.".len()..];
            }
        }
        new_text.push_str(rest);
        if !changed {
            continue;
        }
        let merged = fold(origins, &line_origins(&old));
        let mut rebuilt = build_line(&old, &new_text, origins);
        rebuilt.tokens = map_tokens(&old, &new_text, merged);
        lines[index] = rebuilt;
    }
}

/// Fold a Swift small-string immediate the emitter split into two 64-bit
/// words back into its string literal.
///
/// A small string is 16 bytes carried in two 64-bit words (`vLow =
/// 0x<low>`, `vHigh = 0x<high>`; the little-endian bytes are the UTF-8
/// text, the top byte of the high word holds the flags and length, see
/// [`small_string_pair`]). The emitter prints each word as its own
/// assignment (or its own value expression) and the joined string is
/// passed to a call such as `String._bridgeToObjectiveC` as `(lowExpr,
/// highExpr[, ...])` — the text word first, the flags word second.
///
/// Two shapes are folded:
///
/// * **Word assignments.** Two adjacent lines at the same block depth
///   assign plain 64-bit hex literals to two variables (`vLow = 0x<low>`,
///   `vHigh = 0x<high>`), in straight-line code or in one branch per pair
///   of an `if`/`else if` chain. A pair set qualifies when the pair
///   decodes by [`small_string_pair`] (in assignment order, or reversed:
///   the emitter is free to assign the high word first); neither variable
///   is mentioned anywhere else (its declaration line aside) than those
///   assignments and one call whose first two arguments are exactly
///   `(vLow, vHigh)`; all assignments target the same pair of variables;
///   and each variable's declaration, when present, is the emitter's
///   plain `UInt64` `var` list (never another type).
///   Inside a branch chain, the low word's assignment becomes the literal
///   (`vLow = "text"`), the high word's assignment is dropped (its origins
///   move onto the low-word line), and the call passes `vLow` alone with
///   the same trailing arguments (a literal argument keeps its residual
///   argument position, unlike a call spelled from a full argument list).
///   For a straight-line pair immediately before its call in the same
///   block, the call takes the literal in the text word's argument
///   position (`Name("text", vHigh, ...)`), keeping every later argument
///   in its position, and `collapse_string_bridges` then turns a bridge
///   whose first argument is the literal into the literal alone (`let
///   v113 = "Fixture"`); both assignment lines are dropped (their origins
///   move onto the call line). The declaration lines of the folded
///   variables lose the folded names (the stale `UInt64` type goes with
///   them).
///
/// * **Branch conditionals.** A conditional expression whose branches
///   are the word literals of one small string is a single value
///   expression per word:
///   `let vHigh = c1 ? 0x<a1> : UInt64(c2 ? 0x<a2> : 0x<a3>)` and
///   `String._bridgeToObjectiveC((c1 ? 0x<b1> : UInt64(c2 ? 0x<b2> :
///   0x<b3>)), vHigh)`, or both word conditionals inline in the call
///   (`Name(condLow, condHigh[, ...])`), or both bound to locals. The call
///   line drives the fold: its first two arguments are the text word and
///   the flags word (each a conditional written inline after unwrapping
///   balanced parentheses and a `UInt64(...)` emitter cast, or a variable
///   bound to a conditional by a nearby `let|var <name> = <conditional>`
///   line in the same straight-line block above the call). Both
///   conditional trees must have the same conditions in the same shape
///   (the `UInt64(...)` emitter cast around a nested conditional dropped),
///   and every branch word pair must decode by [`small_string_pair`] —
///   the pairing of one validity mask with the matching text words, never
///   a mix across branches; any failure leaves the lines untouched. A
///   bound variable must be named in exactly one surviving line besides its
///   binding line: the call line itself (a plain `UInt64` declaration is
///   not a use; any other mention leaves the pair untouched). The call's
///   first argument is normally the text word; a reversed pair (text word
///   second) is recognized when it decodes the other way round.
///   The text word's conditional is rewritten to the rendered decoded tree
///   (`c1 ? "text1" : (c2 ? "text2" : "text3")`, nested branches
///   parenthesized, the `UInt64(...)` cast dropped): in its binding line
///   when bound (the call then passes the variable name), or in place in
///   the call line when inline. The flags word's argument is dropped from
///   the call with its separating comma, and its binding line, when bound,
///   is dropped too (its origins move onto the call line). Later arguments
///   of the call stay.
///
/// Every dropped line's origins move to the line it folds into (through
/// [`add_dropped_origins`], like the other folding passes).
fn fold_small_string_words(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    if lines.is_empty() {
        return;
    }
    // The branch-conditional shape is a separate fold on the same lines:
    // it rewrites the conditions' literals and never depends on the word
    // assignment shape.
    fold_small_string_conditionals(lines, origins);
    let mut depths: Vec<i32> = Vec::with_capacity(lines.len());
    let mut depth = 0i32;
    for line in lines.iter() {
        depths.push(depth);
        depth += brace_depth_delta(&line.text);
    }
    // Lines that declare named variables without an initializer
    // (`var v111, v112: UInt64`): excluded from the mention count, since a
    // declaration is not a use.
    let declaration_lines: BTreeSet<usize> = (0..lines.len())
        .filter(|&index| is_plain_declaration(&lines[index].text))
        .collect();
    // Candidate pairs: (low name, high name) → (low line, high line,
    // decoded text) for each adjacent pair found.
    let mut pairs: BTreeMap<(String, String), Vec<(usize, usize, String)>> = BTreeMap::new();
    for index in 0..lines.len().saturating_sub(1) {
        let Some((first, first_value)) = hex_word_assignment(&lines[index].text) else {
            continue;
        };
        if depths[index + 1] != depths[index] {
            continue;
        }
        let Some((second, second_value)) = hex_word_assignment(&lines[index + 1].text) else {
            continue;
        };
        if second == first {
            continue;
        }
        let decoded = if let Some(text) = small_string_pair(first_value, second_value) {
            Some(((first.clone(), second.clone()), (index, index + 1), text))
        } else {
            small_string_pair(second_value, first_value)
                .map(|text| ((second.clone(), first.clone()), (index + 1, index), text))
        };
        if let Some(((low, high), (low_line, high_line), text)) = decoded {
            pairs
                .entry((low, high))
                .or_default()
                .push((low_line, high_line, text));
        }
    }
    // A pair set qualifies when both variables are mentioned nowhere but
    // in their word assignments and one call taking `(low, high)` first,
    // and the variables are not assigned outside these pairs.
    let mut accepted: Vec<(String, String, Vec<(usize, usize, String)>, usize)> = Vec::new();
    for ((low, high), entries) in &pairs {
        let mut mentions_low: Vec<usize> = Vec::new();
        let mut mentions_high: Vec<usize> = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            if declaration_lines.contains(&index) {
                continue;
            }
            if count_word_sites(&line.text, low) > 0 {
                mentions_low.push(index);
            }
            if count_word_sites(&line.text, high) > 0 {
                mentions_high.push(index);
            }
        }
        let low_lines: BTreeSet<usize> = entries.iter().map(|&(low_line, _, _)| low_line).collect();
        let high_lines: BTreeSet<usize> =
            entries.iter().map(|&(_, high_line, _)| high_line).collect();
        let low_outsides: Vec<usize> = mentions_low
            .iter()
            .copied()
            .filter(|index| !low_lines.contains(index))
            .collect();
        let high_outsides: Vec<usize> = mentions_high
            .iter()
            .copied()
            .filter(|index| !high_lines.contains(index))
            .collect();
        let ([use_line], [high_use]) = (low_outsides.as_slice(), high_outsides.as_slice()) else {
            continue;
        };
        if use_line != high_use {
            continue;
        }
        if bridge_string_pair_arguments(&lines[*use_line].text, low, high).is_none() {
            continue;
        }
        // Each assignment line mentions only its own target variable.
        let assignments_ok = entries.iter().all(|&(low_line, high_line, _)| {
            count_word_sites(&lines[low_line].text, low) == 1
                && count_word_sites(&lines[low_line].text, high) == 0
                && count_word_sites(&lines[high_line].text, high) == 1
                && count_word_sites(&lines[high_line].text, low) == 0
        });
        if !assignments_ok {
            continue;
        }
        // The call line mentions each once: as its two string-word args.
        let call_text = &lines[*use_line].text;
        if count_word_sites(call_text, low) != 1 || count_word_sites(call_text, high) != 1 {
            continue;
        }
        // The variables must not be declared with a type other than the
        // emitter's plain `UInt64`.
        if !declaration_is_plain_u64(lines, &declaration_lines, low)
            || !declaration_is_plain_u64(lines, &declaration_lines, high)
        {
            continue;
        }
        accepted.push((low.clone(), high.clone(), entries.clone(), *use_line));
    }
    if accepted.is_empty() {
        return;
    }
    let mut drop: BTreeSet<usize> = BTreeSet::new();
    // Rewrites by original line index: the new text for the line.
    let mut rewrites: BTreeMap<usize, String> = BTreeMap::new();
    // Dropped line → surviving line it folds into (for origins).
    let mut folds_into: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    // Names no surviving line mentions after the fold: the branch low
    // words (now strings, still needed) and every high / straight-line
    // variable (unused) are recorded separately.
    let mut folded_names: BTreeSet<String> = BTreeSet::new();
    let mut string_names: BTreeSet<String> = BTreeSet::new();
    for (low, high, entries, use_line) in accepted {
        folded_names.insert(low.clone());
        folded_names.insert(high.clone());
        let straight = entries.len() == 1
            && entries[0].0.abs_diff(entries[0].1) == 1
            && entries[0].0.max(entries[0].1) + 1 == use_line
            && depths[use_line] == depths[entries[0].0];
        if straight {
            let text = &entries[0].2;
            // The literal takes the text word's argument position; the
            // flags word keeps its own, and `rewrite_expression` then
            // collapses the two-argument bridge (`Name("text", vHigh)` →
            // `"text"`), dropping the stale residual argument.
            rewrites.insert(
                use_line,
                collapse_string_bridges(&replace_bridge_string_arguments(
                    &lines[use_line].text,
                    &low,
                    &high,
                    &format!("\"{}\"", escape_string_literal(text)),
                )),
            );
            drop.insert(entries[0].0);
            drop.insert(entries[0].1);
            folds_into
                .entry(use_line)
                .or_default()
                .extend([entries[0].0, entries[0].1]);
            continue;
        }
        string_names.insert(low.clone());
        for &(low_line, high_line, ref text) in &entries {
            rewrites.insert(
                low_line,
                literal_assignment_text(&lines[low_line].text, text),
            );
            drop.insert(high_line);
            folds_into.entry(low_line).or_default().push(high_line);
        }
        rewrites.insert(
            use_line,
            replace_bridge_string_arguments(&lines[use_line].text, &low, &high, &low),
        );
    }
    // Update the declaration lists: a folded name that now holds strings
    // is a `String` variable; a folded name no surviving line mentions
    // leaves the declaration. A declaration left with no names goes away
    // (origins move to the next kept line). When an integer-class name
    // stays beside a `String` name, the `String` declaration follows the
    // original declaration as a line of its own.
    let mut extra_lines: BTreeMap<usize, Vec<SourceLine>> = BTreeMap::new();
    if !folded_names.is_empty() {
        let mut folded_decl = Vec::new();
        for &index in &declaration_lines {
            let line = &lines[index];
            let trimmed = line.text.trim();
            let keyword = if trimmed.starts_with("let ") {
                "let"
            } else {
                "var"
            };
            let rest = trimmed
                .strip_prefix("var ")
                .or_else(|| trimmed.strip_prefix("let "))
                .unwrap_or(trimmed);
            let Some((names_part, ty)) = rest.split_once(':') else {
                continue;
            };
            let ty = ty.trim();
            let names: Vec<&str> = names_part.split(',').map(str::trim).collect();
            if !names.iter().any(|name| folded_names.contains(*name)) {
                continue;
            }
            let kept: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| !folded_names.contains(*name))
                .collect();
            // Live string names are mutually exclusive with the kept
            // integer-class names (a name is either folded to a string or
            // left alone); each name appears once.
            let string_kept: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| !kept.contains(name) && string_names.contains(*name))
                .collect();
            let indent = &line.text[..line.text.len() - line.text.trim_start().len()];
            if kept.is_empty() && string_kept.is_empty() {
                drop.insert(index);
                folded_decl.push(index);
                continue;
            }
            if !kept.is_empty() {
                rewrites.insert(
                    index,
                    format!("{indent}{keyword} {}: {ty}", kept.join(", ")),
                );
                if !string_kept.is_empty() {
                    let origin = fold(origins, &line_origins(line));
                    extra_lines.entry(index).or_default().push(SourceLine {
                        text: format!("{indent}{keyword} {}: String", string_kept.join(", ")),
                        source: None,
                        call_sites: Vec::new(),
                        stack_accesses: Vec::new(),
                        tokens: vec![empty_token(origin)],
                    });
                }
            } else {
                rewrites.insert(
                    index,
                    format!("{indent}{keyword} {}: String", string_kept.join(", ")),
                );
            }
        }
        // A wholly dropped declaration's origins go to the next surviving
        // line.
        for &index in &folded_decl {
            if let Some(target) = (index + 1..lines.len()).find(|at| !drop.contains(at)) {
                folds_into.entry(target).or_default().push(index);
            }
        }
    }
    // Rebuild surviving lines in order; fold dropped lines' origins into
    // their targets through `add_dropped_origins`, like the other folding
    // passes.
    let old = std::mem::take(lines);
    let dropped: Vec<Option<SourceLine>> = old
        .iter()
        .enumerate()
        .map(|(index, line)| drop.contains(&index).then(|| line.clone()))
        .collect();
    let mut new_lines: Vec<SourceLine> = Vec::with_capacity(old.len());
    for (index, mut line) in old.into_iter().enumerate() {
        if drop.contains(&index) {
            continue;
        }
        if let Some(text) = rewrites.get(&index) {
            let old_line = line.clone();
            let merged = fold(origins, &line_origins(&old_line));
            line = build_line(&old_line, text, origins);
            line.tokens = map_tokens(&old_line, text, merged);
        }
        if let Some(sources) = folds_into.get(&index) {
            for source in sources {
                if let Some(dropped_line) = dropped.get(*source).and_then(Option::as_ref) {
                    add_dropped_origins(&mut line, dropped_line, origins);
                }
            }
        }
        new_lines.push(line);
        if let Some(added) = extra_lines.remove(&index) {
            new_lines.extend(added);
        }
    }
    *lines = new_lines;
}

// ---------------------------------------------------------------------------
// Small-string conditional expressions
// ---------------------------------------------------------------------------

/// A conditional-expression tree over word literals: `condition ? when_true
/// : when_false` where each branch is a word literal or a nested
/// conditional. The two word conditionals of one small string share the same
/// condition tree, so their word leaves pair branch by branch.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConditionalTree {
    Word(u64),
    Branch {
        condition: String,
        when_true: Box<ConditionalTree>,
        when_false: Box<ConditionalTree>,
    },
}

impl ConditionalTree {
    /// Whether the two trees have the same conditions in the same shape
    /// (their word leaves may differ): the shared skeleton a small string's
    /// two word conditionals must agree on.
    fn same_conditions(&self, other: &ConditionalTree) -> bool {
        match (self, other) {
            (ConditionalTree::Word(_), ConditionalTree::Word(_)) => true,
            (
                ConditionalTree::Branch {
                    condition: left,
                    when_true: left_true,
                    when_false: left_false,
                },
                ConditionalTree::Branch {
                    condition: right,
                    when_true: right_true,
                    when_false: right_false,
                },
            ) => {
                left == right
                    && left_true.same_conditions(right_true)
                    && left_false.same_conditions(right_false)
            }
            _ => false,
        }
    }

    /// Decode the pair of word conditionals branch by branch: every leaf
    /// pair must decode by [`small_string_pair`]. Returns a tree of decoded
    /// strings with the same conditions, or `None` if any branch pair does
    /// not decode.
    fn decode_pairs(&self, other: &ConditionalTree) -> Option<DecodedTree> {
        match (self, other) {
            (ConditionalTree::Word(low), ConditionalTree::Word(high)) => {
                Some(DecodedTree::Word(small_string_pair(*low, *high)?))
            }
            (
                ConditionalTree::Branch {
                    condition: left,
                    when_true: left_true,
                    when_false: left_false,
                },
                ConditionalTree::Branch {
                    condition: right,
                    when_true: right_true,
                    when_false: right_false,
                },
            ) if left == right => Some(DecodedTree::Branch {
                condition: left.clone(),
                when_true: Box::new(left_true.decode_pairs(right_true)?),
                when_false: Box::new(left_false.decode_pairs(right_false)?),
            }),
            _ => None,
        }
    }
}

/// A decoded conditional tree: the same conditions, with each word leaf
/// replaced by its decoded string.
#[derive(Debug, Clone)]
enum DecodedTree {
    Word(String),
    Branch {
        condition: String,
        when_true: Box<DecodedTree>,
        when_false: Box<DecodedTree>,
    },
}

impl DecodedTree {
    /// Render as Swift: `c1 ? "a" : (c2 ? "b" : "c")` — a nested branch
    /// conditional is parenthesized so the grouping stays explicit.
    fn render(&self) -> String {
        match self {
            DecodedTree::Word(text) => format!("\"{}\"", escape_string_literal(text)),
            DecodedTree::Branch {
                condition,
                when_true,
                when_false,
            } => {
                let when_true = render_branch(when_true);
                let when_false = render_branch(when_false);
                format!("{condition} ? {when_true} : {when_false}")
            }
        }
    }
}

/// A branch of a decoded conditional tree: a string literal or a
/// parenthesized nested conditional.
fn render_branch(tree: &DecodedTree) -> String {
    match tree {
        DecodedTree::Word(text) => format!("\"{}\"", escape_string_literal(text)),
        branch @ DecodedTree::Branch { .. } => format!("({})", branch.render()),
    }
}

/// Where a conditional word argument of the call came from.
enum ConditionalArgument {
    /// Written inline in the call's argument list.
    Inline,
    /// A variable bound by a `let|var <name> = <conditional>` line: the
    /// binding line index, the byte offset of the conditional text within
    /// that line, and the conditional text.
    Bound {
        line: usize,
        at: usize,
        text: String,
    },
}

/// An accepted branch-conditional pair found on one call line.
struct ConditionalCallPair {
    low: ConditionalArgument,
    high: ConditionalArgument,
    decoded: DecodedTree,
    /// Which of the call's first two arguments (0 or 1) is the text word:
    /// the emitter prints it first; a call printed the other way round is
    /// still recognized (the text word is whichever argument's words pair
    /// with the other's flags).
    low_slot: usize,
}

/// Fold a small string the emitter spelled as two conditional expressions
/// over the same conditions: the text word and the flags word are each a
/// `cond ? 0x<word> : ...` branch tree, passed to a call such as
/// `String._bridgeToObjectiveC(low, high[, ...])`. Both conditionals must
/// have the same condition tree and every branch pair must decode by
/// [`small_string_pair`]; see [`fold_small_string_words`] for the rules.
///
/// The call line drives the fold: its first two arguments are the text word
/// and the flags word. Each argument is either a conditional expression
/// written inline in the call (possibly parenthesized or wrapped in
/// `UInt64(...)`), or a variable bound by a nearby `let|var <name> =
/// <conditional>` line above the call in the same straight-line block. A
/// bound variable must be named in exactly one surviving line besides its
/// binding line: the call line itself.
///
/// The text word's conditional is rewritten to the rendered decoded tree
/// (in its binding line when bound, in place in the call when inline). The
/// flags word's argument is dropped from the call; its binding line, when
/// it has one, is dropped too and its origins move onto the call line.
fn fold_small_string_conditionals(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    if lines.is_empty() {
        return;
    }
    let mut drop: BTreeSet<usize> = BTreeSet::new();
    let mut rewrites: BTreeMap<usize, String> = BTreeMap::new();
    let mut folds_into: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for index in 0..lines.len() {
        if drop.contains(&index) {
            continue;
        }
        let Some(accepted) = conditional_call_pair(lines, index) else {
            continue;
        };
        let ConditionalCallPair {
            low,
            high,
            decoded,
            low_slot,
        } = accepted;
        let call_text = &lines[index].text;
        let Some((args, spans, close)) = first_call_with_close(call_text) else {
            continue;
        };
        if args.len() < 2 {
            continue;
        }
        // 1. A bound text word is rewritten in its binding line: the
        // conditional becomes the rendered decoded tree.
        if let ConditionalArgument::Bound { line, at, text } = &low {
            rewrites.insert(
                *line,
                replace_conditional_in_line(&lines[*line].text, text, *at, &decoded),
            );
        }
        // 2. The call line: the text word's argument becomes the rendered
        // tree (inline text word) or stays the bound variable name; the
        // flags word's argument is dropped, later arguments stay. The text
        // word is the call's first argument in the emitter's output; a
        // reversed pair (text word second) replaces the second slot.
        let low_replacement = match &low {
            ConditionalArgument::Inline => decoded.render(),
            ConditionalArgument::Bound { .. } => args[low_slot].clone(),
        };
        let Some(new_call) = rewrite_call_conditional_pair(
            call_text,
            low_slot,
            &low_replacement,
            &spans,
            close,
        ) else {
            continue;
        };
        rewrites.insert(index, new_call);
        // A bound flags word's binding line is dropped; its origins move
        // onto the call line.
        if let ConditionalArgument::Bound { line, .. } = &high
            && *line != index
        {
            drop.insert(*line);
            folds_into.entry(index).or_default().push(*line);
        }
    }
    if rewrites.is_empty() {
        return;
    }
    let old = std::mem::take(lines);
    let dropped: Vec<Option<SourceLine>> = old
        .iter()
        .enumerate()
        .map(|(index, line)| drop.contains(&index).then(|| line.clone()))
        .collect();
    let mut new_lines: Vec<SourceLine> = Vec::with_capacity(old.len());
    for (index, mut line) in old.into_iter().enumerate() {
        if drop.contains(&index) {
            continue;
        }
        if let Some(text) = rewrites.get(&index) {
            let old_line = line.clone();
            let merged = fold(origins, &line_origins(&old_line));
            line = build_line(&old_line, text, origins);
            line.tokens = map_tokens(&old_line, text, merged);
        }
        if let Some(sources) = folds_into.get(&index) {
            for source in sources {
                if let Some(dropped_line) = dropped.get(*source).and_then(Option::as_ref) {
                    add_dropped_origins(&mut line, dropped_line, origins);
                }
            }
        }
        new_lines.push(line);
    }
    *lines = new_lines;
}

/// Rewrite a call line whose first two arguments are `spans[0]` and
/// `spans[1]`: the text word's slot (`low_slot`) becomes `low_replacement`
/// and the flags word's slot is dropped (its separating comma included),
/// keeping the prefix and all later arguments.
fn rewrite_call_conditional_pair(
    text: &str,
    low_slot: usize,
    low_replacement: &str,
    spans: &[(usize, usize)],
    close: usize,
) -> Option<String> {
    if spans.len() < 2 || low_slot > 1 {
        return None;
    }
    let (first, second) = (spans[0], spans[1]);
    if first.1 > second.0 || close > text.len() || second.1 > close.saturating_sub(1) {
        return None;
    }
    // Everything between the second argument's span end and the call's
    // closing `)` is the separator and any later arguments. The sum of the
    // two spans (the later one, which is `second` in printed order, or
    // `first` when the text word came second) decides which arguments are
    // kept. Both arguments are in the first two slots: any later argument
    // starts after `second`'s end.
    let mut trailing = text[second.1..close - 1].trim_start();
    if let Some(rest) = trailing.strip_prefix(',') {
        trailing = rest.trim_start();
    }
    let separator = if trailing.is_empty() { "" } else { ", " };
    // The prefix ends where the first argument starts: when the text word
    // is the second argument (a reversed pair) the flags word (first
    // argument and its comma) is dropped with it.
    let prefix = &text[..first.0];
    Some(format!(
        "{prefix}{low_replacement}{separator}{trailing}{}",
        &text[close - 1..]
    ))
}

/// Find (at the call line `index`) a call whose first two arguments are the
/// text word and the flags word, each a conditional expression either inline
/// or bound by a nearby `let|var` line, over the same conditions, with every
/// branch pair decoding.
fn conditional_call_pair(lines: &[SourceLine], index: usize) -> Option<ConditionalCallPair> {
    let call_text = &lines[index].text;
    // Only the emitter's Objective-C string bridge call carries the two
    // word arguments of a small string.
    if !call_text.contains("_bridgeToObjectiveC(") && !call_text.contains("bridgeToObjectiveC(") {
        return None;
    }
    let (args, spans) = first_call_arguments(call_text)?;
    if args.len() < 2 {
        return None;
    }
    // The text word is normally the call's first argument; also accept the
    // reverse order (first argument flags word), whichever way the two
    // conditionals' branch words decode.
    for low_slot in [0usize, 1usize] {
        let high_slot = 1 - low_slot;
        let Some(low) = resolve_conditional_argument(
            lines,
            index,
            args[low_slot].trim(),
            call_text,
            spans[low_slot],
        ) else {
            continue;
        };
        let Some(high) = resolve_conditional_argument(
            lines,
            index,
            args[high_slot].trim(),
            call_text,
            spans[high_slot],
        ) else {
            continue;
        };
        let Some(low_tree) = conditional_tree_of(&low, call_text, spans[low_slot]) else {
            continue;
        };
        let Some(high_tree) = conditional_tree_of(&high, call_text, spans[high_slot]) else {
            continue;
        };
        if !low_tree.same_conditions(&high_tree) {
            continue;
        }
        let Some(decoded) = low_tree.decode_pairs(&high_tree) else {
            continue;
        };
        let mut bound_ok = true;
        for (arg, slot) in [(&low, low_slot), (&high, high_slot)] {
            if let ConditionalArgument::Bound { line, .. } = arg
                && (!bound_name_used_only_here(lines, *line, args[slot].trim(), index, call_text)
                    || *line == index)
            {
                bound_ok = false;
            }
        }
        if !bound_ok {
            continue;
        }
        return Some(ConditionalCallPair {
            low,
            high,
            decoded,
            low_slot,
        });
    }
    None
}

/// The conditional tree of a resolved argument.
fn conditional_tree_of(
    arg: &ConditionalArgument,
    call_text: &str,
    span: (usize, usize),
) -> Option<ConditionalTree> {
    match arg {
        ConditionalArgument::Inline => {
            let text = &call_text[span.0..span.1];
            conditional_parse(unwrap_conditional_cast(strip_outer_parens(text)))
        }
        ConditionalArgument::Bound { text, .. } => conditional_parse(text),
    }
}

/// Resolve one call argument as a conditional argument: a conditional
/// written inline (after unwrapping parentheses and an `UInt64(...)` cast),
/// or a plain variable bound by a nearby `let|var <name> = <conditional>`
/// line above the call in the same straight-line block.
fn resolve_conditional_argument(
    lines: &[SourceLine],
    call_line: usize,
    arg: &str,
    call_text: &str,
    span: (usize, usize),
) -> Option<ConditionalArgument> {
    let arg_text = &call_text[span.0..span.1];
    let unwrapped = unwrap_conditional_cast(strip_outer_parens(arg_text));
    if top_level_char(unwrapped, '?').is_some() {
        return conditional_parse(unwrapped).map(|_| ConditionalArgument::Inline);
    }
    if !is_decl_name(arg) {
        return None;
    }
    for back in (0..call_line).rev() {
        let trimmed = lines[back].text.trim();
        if trimmed == "}"
            || trimmed.ends_with('{')
            || trimmed.starts_with("if ")
            || trimmed.starts_with("else")
        {
            break;
        }
        if let Some((bound_name, text)) = conditional_binding(&lines[back].text)
            && bound_name == arg
        {
            let at = binding_rhs_at(&lines[back].text, &text)?;
            return Some(ConditionalArgument::Bound {
                line: back,
                at,
                text,
            });
        }
    }
    None
}

/// Unwrap the emitter's `UInt64(...)` cast around a conditional text.
fn unwrap_conditional_cast(text: &str) -> &str {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("UInt64(")
        && matching_close(rest) == Some(rest.len())
    {
        return rest[..rest.len() - 1].trim();
    }
    text
}

/// A bound variable `name` (bound at line `binding`) is named in the call
/// line once and nowhere else outside its binding line and plain
/// declarations.
fn bound_name_used_only_here(
    lines: &[SourceLine],
    binding: usize,
    name: &str,
    call_line: usize,
    call_text: &str,
) -> bool {
    for (index, line) in lines.iter().enumerate() {
        if index == binding || index == call_line || is_plain_declaration(&line.text) {
            continue;
        }
        if count_word_sites(&line.text, name) > 0 {
            return false;
        }
    }
    count_word_sites(call_text, name) == 1
}

/// A `let|var <name> = <conditional>` (or `<name> = <conditional>`) line
/// whose right-hand side is a conditional expression over word literals:
/// the variable name and the conditional text (balanced outer parentheses
/// stripped).
fn conditional_binding(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim().trim_end_matches(';').trim_end();
    let (lhs, rhs) = split_top_level_assign(trimmed)?;
    let lhs = lhs.trim();
    let name = lhs
        .strip_prefix("let ")
        .or_else(|| lhs.strip_prefix("var "))
        .unwrap_or(lhs)
        .trim();
    if !is_decl_name(name) {
        return None;
    }
    let rhs = strip_outer_parens(rhs.trim());
    conditional_parse(rhs)?;
    Some((name.to_owned(), rhs.to_owned()))
}

/// The byte offset in `line` of the binding's right-hand side `conditional`
/// (the text after `name = `, outer parentheses already stripped).
fn binding_rhs_at(line: &str, conditional: &str) -> Option<usize> {
    let (lhs, rhs) = split_top_level_assign(line)?;
    let at = rhs.find(conditional)?;
    // Everything before the conditional on the right-hand side is
    // whitespace and opening parentheses (the outer `(` of `let v = (...)`).
    let prefix = rhs[..at].trim();
    if !prefix.chars().all(|c| c == '(' || c.is_ascii_whitespace()) {
        return None;
    }
    let rhs_start = line.len() - rhs.len();
    Some(rhs_start + at).filter(|_| !lhs.is_empty())
}

/// Strip balanced outer parentheses around a whole expression
/// (`(a ? b : c)` → `a ? b : c`).
fn strip_outer_parens(text: &str) -> &str {
    let mut text = text.trim();
    while let Some((inner, _)) = strip_outer_parens_at(text) {
        text = inner;
    }
    text
}

/// Parse a conditional expression over word literals:
/// `cond ? word : word`, `cond ? word : UInt64(cond ? word : word)`, the
/// same with a nested conditional in the `?` branch or both branches, and
/// any nesting depth. `None` for anything that is not exactly one such
/// conditional.
fn conditional_parse(text: &str) -> Option<ConditionalTree> {
    parse_conditional(text.trim())
}

/// Recursive conditional parser: `condition ? <then> : <else>` where each
/// branch is a word literal, a nested conditional, optionally wrapped in
/// the emitter's `UInt64(...)` cast and balanced parentheses.
fn parse_conditional(text: &str) -> Option<ConditionalTree> {
    let question = top_level_char(text, '?')?;
    let condition = text[..question].trim();
    if condition.is_empty() {
        return None;
    }
    let after_question = &text[question + 1..];
    let colon = top_level_char(after_question, ':')?;
    let when_true = &after_question[..colon];
    let when_false = &after_question[colon + 1..];
    if when_true.trim().is_empty() || when_false.trim().is_empty() {
        return None;
    }
    Some(ConditionalTree::Branch {
        condition: condition.to_owned(),
        when_true: Box::new(parse_conditional_branch(when_true)?),
        when_false: Box::new(parse_conditional_branch(when_false)?),
    })
}

/// One branch of a conditional: a word literal or a nested conditional,
/// after unwrapping balanced outer parentheses and the emitter's
/// `UInt64(...)` cast in any order.
fn parse_conditional_branch(text: &str) -> Option<ConditionalTree> {
    let mut body = text.trim();
    loop {
        if let Some((inner, _)) = strip_outer_parens_at(body) {
            body = inner;
            continue;
        }
        if let Some(rest) = body.strip_prefix("UInt64(")
            && matching_close(rest) == Some(rest.len())
        {
            body = rest[..rest.len() - 1].trim();
            continue;
        }
        break;
    }
    if let Some(word) = word_literal_value(body) {
        return Some(ConditionalTree::Word(word));
    }
    parse_conditional(body)
}

/// If `text` is wrapped in one pair of balanced outer parentheses, the
/// inner trimmed text and its offset within `text`.
fn strip_outer_parens_at(text: &str) -> Option<(&str, usize)> {
    let text = text.trim();
    if !text.starts_with('(') || !text.ends_with(')') {
        return None;
    }
    if matching_close(&text[1..]) != Some(text.len() - 1) {
        return None;
    }
    let inner = &text[1..text.len() - 1];
    let lead = inner.len() - inner.trim_start().len();
    Some((inner.trim(), 1 + lead))
}

/// The top-level (outside parentheses and brackets) position of `needle`.
fn top_level_char(text: &str, needle: char) -> Option<usize> {
    let mut depth = 0i32;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ if ch == needle && depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

/// The value of a 64-bit word literal (`0x...`, up to 16 hex digits).
fn word_literal_value(text: &str) -> Option<u64> {
    let text = text.trim();
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

/// Replace the conditional text at `at` in `line_text` with the rendered
/// decoded conditional tree (`c1 ? "a" : (c2 ? "b" : "c")`, a nested
/// conditional branch parenthesized, the emitter's `UInt64(...)` cast
/// dropped), keeping everything around it on the line.
fn replace_conditional_in_line(
    line_text: &str,
    conditional: &str,
    at: usize,
    decoded: &DecodedTree,
) -> String {
    if line_text.get(at..at + conditional.len()) != Some(conditional) {
        return line_text.to_owned();
    }
    let mut out = line_text.to_owned();
    out.replace_range(at..at + conditional.len(), &decoded.render());
    out
}

/// Whether a line declares named variables without an initializer
/// (`var v111, v112: UInt64`, `let v1: UInt64`): a type declaration, not a
/// use of its names.
fn is_plain_declaration(text: &str) -> bool {
    let trimmed = text.trim().trim_end_matches(';').trim_end();
    let Some(rest) = trimmed
        .strip_prefix("var ")
        .or_else(|| trimmed.strip_prefix("let "))
    else {
        return false;
    };
    let Some((names_part, ty)) = rest.split_once(':') else {
        return false;
    };
    if ty.trim().is_empty() || trimmed.contains('=') {
        return false;
    }
    let names: Vec<&str> = names_part.split(',').map(str::trim).collect();
    !names.is_empty()
        && names
            .iter()
            .all(|name| is_decl_name(name) && !name.starts_with("var ") && !name.contains(' '))
}

/// Whether `name` has no declaration line, or its declaration is the
/// emitter's plain `UInt64` `var`/`let` list.
fn declaration_is_plain_u64(
    lines: &[SourceLine],
    declaration_lines: &BTreeSet<usize>,
    name: &str,
) -> bool {
    for &index in declaration_lines {
        let trimmed = lines[index].text.trim().trim_end_matches(';').trim_end();
        let rest = trimmed
            .strip_prefix("var ")
            .or_else(|| trimmed.strip_prefix("let "))
            .unwrap_or(trimmed);
        let Some((names_part, ty)) = rest.split_once(':') else {
            continue;
        };
        if names_part.split(',').any(|part| part.trim() == name) {
            return ty.trim() == "UInt64";
        }
    }
    true
}

/// A decoded text escaped for a double-quoted Swift string literal.
fn escape_string_literal(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The rewritten text of a word assignment whose value became the decoded
/// string literal: the original line's left-hand side, the literal.
fn literal_assignment_text(line_text: &str, decoded: &str) -> String {
    let trimmed = line_text.trim().trim_end_matches(';').trim_end();
    let lhs = split_top_level_assign(trimmed)
        .map(|(lhs, _)| lhs.trim())
        .unwrap_or(trimmed);
    let indent = &line_text[..line_text.len() - line_text.trim_start().len()];
    format!("{indent}{lhs} = \"{}\"", escape_string_literal(decoded))
}

/// A plain hex literal assignment `[let|var] <name> = 0x<64-bit>`: the
/// variable name and value. `None` for anything else (a cast, an
/// expression, a non-64-bit literal).
fn hex_word_assignment(text: &str) -> Option<(String, u64)> {
    let trimmed = text.trim().trim_end_matches(';').trim_end();
    let (lhs, rhs) = split_top_level_assign(trimmed)?;
    let rhs = rhs.trim();
    let hex = rhs.strip_prefix("0x").or_else(|| rhs.strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u64::from_str_radix(hex, 16).ok()?;
    if value <= u64::from(u32::MAX) {
        return None;
    }
    let lhs = lhs.trim();
    let name = lhs
        .strip_prefix("let ")
        .or_else(|| lhs.strip_prefix("var "))
        .unwrap_or(lhs)
        .trim();
    is_decl_name(name).then(|| (name.to_owned(), value))
}

/// The call on `text` whose first two arguments are `low`, `high` — the
/// text word then the flags word, the order the emitter passes a String's
/// two-word storage: the call name (e.g. `String._bridgeToObjectiveC`)
/// and the span of its argument list within `text` (the `(` and past the
/// `)`). `None` when no such call is present.
fn bridge_string_pair_arguments(
    text: &str,
    low: &str,
    high: &str,
) -> Option<(String, usize, usize)> {
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find('(') {
        let open = cursor + offset;
        let Some(len) = matching_close(&text[open + 1..]) else {
            break;
        };
        let close = open + 1 + len;
        let args = split_args(&text[open + 1..close - 1]);
        if args.len() >= 2 && args[0].trim() == low && args[1].trim() == high {
            let before = &text[..open];
            let start = before
                .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .map_or(0, |at| at + 1);
            let name = before[start..].to_owned();
            if !name.is_empty() {
                return Some((name, open, close));
            }
        }
        cursor = open + 1;
    }
    None
}

/// Split a call's argument list into trimmed arguments and their byte spans
/// within `text` (`args[i]` and `spans[i]`). `open` is the index of the `(`
/// in `text`; `None` when it has no matching `)`.
fn split_args_with_spans(text: &str, open: usize) -> Option<(Vec<String>, Vec<(usize, usize)>)> {
    // `matching_close` returns the offset just past the `)` within the
    // slice after the opening `(`: the call's `)` is at `open + len`.
    let len = matching_close(&text[open + 1..])?;
    let inner_start = open + 1;
    let inner_end = open + 1 + len;
    let inner = &text[inner_start..inner_end - 1];
    let mut args: Vec<String> = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < inner.len() {
        if inner[index..].starts_with("/*") {
            match inner[index + 2..].find("*/") {
                Some(close) => {
                    index += 2 + close + 2;
                    continue;
                }
                None => return None,
            }
        }
        let ch = inner[index..].chars().next()?;
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                push_argument(inner, start, index, inner_start, &mut args, &mut spans);
                start = index + 1;
            }
            _ => {}
        }
        index += ch.len_utf8();
    }
    if !inner[start..].trim().is_empty() {
        push_argument(inner, start, inner.len(), inner_start, &mut args, &mut spans);
    }
    Some((args, spans))
}

/// One trimmed argument and its span in the call line.
fn push_argument(
    inner: &str,
    start: usize,
    end: usize,
    inner_start: usize,
    args: &mut Vec<String>,
    spans: &mut Vec<(usize, usize)>,
) {
    let piece = &inner[start..end];
    let lead = piece.len() - piece.trim_start().len();
    let trimmed = piece.trim();
    if trimmed.is_empty() {
        return;
    }
    let from = inner_start + start + lead;
    args.push(trimmed.to_owned());
    spans.push((from, from + trimmed.len()));
}

/// The first call on `text` on a named call (`Name(`) with a matching `)`
/// and at least two arguments: its argument texts and spans, and the index
/// of the call's closing `)`.
fn first_call_arguments(text: &str) -> Option<(Vec<String>, Vec<(usize, usize)>)> {
    let (args, spans, _) = first_call_with_close(text)?;
    Some((args, spans))
}

/// `first_call_arguments` plus the index just past the call's closing `)`.
fn first_call_with_close(text: &str) -> Option<(Vec<String>, Vec<(usize, usize)>, usize)> {
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find('(') {
        let open = cursor + offset;
        let before = &text[..open];
        let named = before
            .trim_end()
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if named
            && let Some((args, spans)) = split_args_with_spans(text, open)
            && let Some(len) = matching_close(&text[open + 1..])
            && args.len() >= 2
        {
            // Index just past the call's closing `)`.
            return Some((args, spans, open + 1 + len));
        }
        cursor = open + 1;
    }
    None
}

/// Rewrite a call taking `(low, high, ...)` to take `replacement_text` as
/// its first argument in place of `low` (dropping `high`, the second
/// argument): `Name(vLow, vHigh, extra...)` → `Name(replacement, extra...)`.
/// The trailing arguments stay in their positions: a residual register the
/// emitter appended after the two string words is still that call's next
/// argument slot, exactly as for a literal argument (a literal argument
/// keeps its residual argument, e.g. `String.hasPrefix("folder:user:", v1,
/// v2)`).
fn replace_bridge_string_arguments(
    text: &str,
    low: &str,
    high: &str,
    replacement_text: &str,
) -> String {
    let Some((name, open, close)) = bridge_string_pair_arguments(text, low, high) else {
        return text.to_owned();
    };
    let args_text = &text[open + 1..close - 1];
    // The first argument's span within the call's argument list.
    let Some(offset) = args_text.find(low) else {
        return text.to_owned();
    };
    let arg_end = offset + low.len();
    let mut trailing = args_text[arg_end..].trim_start();
    if let Some(rest) = trailing.strip_prefix(',') {
        trailing = rest.trim_start();
    }
    // The second argument (`high`) follows: drop it and its separator.
    if let Some(rest) = trailing.strip_prefix(high) {
        trailing = rest.trim_start();
        if let Some(rest) = trailing.strip_prefix(',') {
            trailing = rest.trim_start();
        }
    } else {
        return text.to_owned();
    }
    let head = &text[..open];
    let call_head = &head[..head.len().saturating_sub(name.len())];
    let separator = if trailing.is_empty() { "" } else { ", " };
    format!(
        "{call_head}{name}({replacement_text}{separator}{trailing}){}",
        &text[close..]
    )
}

/// `(slot).pointee = <value>` with a stack slot `rsp - 0x...` / `sp - 0x...`:
/// the slot and the stored value text. `None` for any other line.
fn slot_metatype_store(line: &SourceLine) -> Option<(String, String)> {
    let trimmed = line.text.trim();
    let rest = trimmed.strip_prefix('(')?;
    let close = rest.find(").pointee = ")?;
    let slot = rest[..close].trim();
    if !is_stack_slot_text(slot) {
        return None;
    }
    let value = rest[close + ").pointee = ".len()..]
        .trim_end_matches(';')
        .trim_end();
    Some((slot.to_owned(), value.to_owned()))
}

/// Whether `slot` is a stack slot address (`rsp - 0x...`, `sp - 0x...`).
fn is_stack_slot_text(slot: &str) -> bool {
    let Some(rest) = slot
        .strip_prefix("rsp ")
        .or_else(|| slot.strip_prefix("sp "))
    else {
        return false;
    };
    let Some(rest) = rest.trim_start().strip_prefix('-') else {
        return false;
    };
    let Some(hex) = rest.trim_start().strip_prefix("0x") else {
        return false;
    };
    !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `value` is a type metatype chain ending `.self`
/// (`NSLayoutConstraint.self`): a capitalized identifier path.
fn is_metatype_chain(value: &str) -> bool {
    let Some(base) = value.strip_suffix(".self") else {
        return false;
    };
    !base.is_empty()
        && base.len() <= 120
        && base.starts_with(|c: char| c.is_ascii_uppercase())
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
        && !base.ends_with('.')
}

/// Net `{` minus `}` of a line outside string/char literals.
fn brace_depth_delta(text: &str) -> i32 {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    let mut delta = 0i32;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'"' || b == b'\'' {
            let quote = b;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                    continue;
                }
                if bytes[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if b == b'{' {
            delta += 1;
        } else if b == b'}' {
            delta -= 1;
        }
        index += 1;
    }
    delta
}

/// A pure alias binding `let <name> = <chain>` (`var` too): the local's
/// name and the simple identifier or dotted chain right-hand side (no
/// call, operator, literal or cast). `None` for any other line.
fn alias_binding(line: &SourceLine) -> Option<(String, String)> {
    let trimmed = line.text.trim();
    let rest = trimmed
        .strip_prefix("let ")
        .or_else(|| trimmed.strip_prefix("var "))?;
    let (name, rhs) = rest.split_once(" = ")?;
    let name = name.trim();
    let rhs = rhs.trim().trim_end_matches(';').trim_end();
    if !is_decl_name(name) || rhs.is_empty() || rhs.len() > 160 || rhs.contains(' ') {
        return None;
    }
    if rhs == name || !is_simple_chain(rhs) {
        return None;
    }
    Some((name.to_owned(), rhs.to_owned()))
}

/// Visit every identifier word of `text` outside string/char literals and
/// comments, in order.
fn for_each_word(text: &str, mut visit: impl FnMut(usize, usize)) {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'"' || b == b'\'' {
            let quote = b;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                    continue;
                }
                if bytes[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(index + 1) == Some(&b'/') {
            break;
        }
        if b == b'/' && bytes.get(index + 1) == Some(&b'*') {
            match text[index + 2..].find("*/") {
                Some(close) => index = index + 2 + close + 2,
                None => break,
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'$')
            {
                index += 1;
            }
            visit(start, index);
            continue;
        }
        index += 1;
    }
}

/// How many times `word` appears in `text` as an identifier outside
/// literals and comments.
fn count_word_sites(text: &str, word: &str) -> usize {
    let mut count = 0usize;
    for_each_word(text, |start, end| {
        if &text[start..end] == word {
            count += 1;
        }
    });
    count
}

/// `text` with every identifier occurrence of `word` replaced by
/// `replacement`; `None` when `word` does not occur. Literals and comments
/// are left untouched.
fn replace_word_sites(text: &str, word: &str, replacement: &str) -> Option<String> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for_each_word(text, |start, end| {
        if &text[start..end] == word {
            spans.push((start, end));
        }
    });
    if spans.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len() + replacement.len());
    let mut cursor = 0usize;
    for (start, end) in spans {
        out.push_str(&text[cursor..start]);
        out.push_str(replacement);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}

/// Whether `line_text` assigns to `name` (`name = ...`, `name.field = ...`,
/// `name[i] = ...`): the single top-level assignment's left side mentions
/// it.
fn line_assigns_name(line_text: &str, name: &str) -> bool {
    split_top_level_assign(line_text.trim()).is_some_and(|(lhs, _)| count_word_sites(lhs, name) > 0)
}

/// Add the origins of a dropped line as a zero-length token on `target`.
fn add_dropped_origins(target: &mut SourceLine, dropped: &SourceLine, origins: &mut OriginTable) {
    let list = line_origins(dropped);
    if list.is_empty() {
        return;
    }
    let origin = fold(origins, &list);
    if origin != 0 {
        target.tokens.push(empty_token(origin));
    }
}

/// Fold pure local aliases in place:
///
/// * a dead alias (`let vA = vB`, `let vA = self.field`: no other
///   surviving line names `vA`) is dropped — the copy is pure and unused;
/// * a single-use alias of a plain local (`let vA = vB`) whose only
///   mention is on the immediately following line, not as that line's
///   assignment target, is substituted there (`let vC = vA` becomes
///   `let vC = vB`, `vX.foo(vA)` becomes `vX.foo(vB)`) and the alias line
///   is dropped. A dotted right-hand side or any call/operand expression
///   is not substituted (re-reading a field or call at another point is
///   not the same value), and a non-adjacent use keeps the binding.
///
/// A dropped line's origins move onto the line it folds into (or the next
/// kept line for a dead alias), so every instruction the C line cited
/// stays cited. The pass repeats until the table is stable, so chains
/// (`let vA = vB; let vC = vA`) collapse to one binding.
fn fold_alias_bindings(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    loop {
        let mut changed = false;
        let mut index = 0usize;
        while index < lines.len() {
            let Some((name, rhs)) = alias_binding(&lines[index]) else {
                index += 1;
                continue;
            };
            let mut uses = 0usize;
            let mut use_line = None;
            for (other, line) in lines.iter().enumerate() {
                if other == index {
                    continue;
                }
                let count = count_word_sites(&line.text, &name);
                if count > 0 {
                    uses += count;
                    use_line = Some(other);
                }
            }
            if uses == 0 {
                if index == 0 && lines.len() == 1 {
                    index += 1;
                    continue;
                }
                let dropped = lines.remove(index);
                let target = if index < lines.len() {
                    index
                } else {
                    index - 1
                };
                add_dropped_origins(&mut lines[target], &dropped, origins);
                changed = true;
                continue;
            }
            if uses == 1
                && use_line == Some(index + 1)
                && is_decl_name(&rhs)
                && !lines[index + 1].text.contains("/*")
                && !line_assigns_name(&lines[index + 1].text, &name)
                && let Some(new_text) = replace_word_sites(&lines[index + 1].text, &name, &rhs)
            {
                let old = lines[index + 1].clone();
                let dropped = lines.remove(index);
                let merged = fold(
                    origins,
                    &line_origins(&old)
                        .into_iter()
                        .chain(line_origins(&dropped))
                        .collect::<Vec<_>>(),
                );
                let mut rebuilt = build_line(&old, &new_text, origins);
                rebuilt.tokens.clear();
                rebuilt.tokens = map_tokens(&old, &new_text, merged);
                rebuilt
                    .tokens
                    .push(empty_token(fold(origins, &line_origins(&dropped))));
                lines[index] = rebuilt;
                changed = true;
                continue;
            }
            index += 1;
        }
        if !changed {
            break;
        }
    }
}

/// Drop `let <name> = #selector(...)` / `let <name> = Selector("...")`
/// lines whose `<name>` no later surviving line mentions: the selector-ref
/// load into a dead local is not a Swift statement. Only lines after the
/// binding count as uses (a name mentioned before its declaration belongs
/// to another binding/scope). The dropped line's origins move onto the
/// next surviving line (or the nearest earlier one at the end of the
/// table), so every instruction the C line cited stays cited.
fn drop_dead_selector_bindings(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    // Index → binding name, for the selector-binding lines.
    let mut bindings: BTreeMap<usize, String> = BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(name) = selector_binding(line) {
            bindings.insert(index, name);
        }
    }
    if bindings.is_empty() {
        inline_selector_slots(lines, origins);
        return;
    }
    // Each binding is live when a later surviving line (not a dropped
    // binding) mentions its name as a word; a mention inside another dead
    // binding only keeps that one alive, so the fixed point drops the
    // whole dead chain.
    let mut dead: BTreeSet<usize> = BTreeSet::new();
    loop {
        let mut next_dead: BTreeSet<usize> = BTreeSet::new();
        for (&index, name) in &bindings {
            if dead.contains(&index) || !is_decl_name(name) {
                continue;
            }
            let used = lines
                .iter()
                .enumerate()
                .skip(index + 1)
                .any(|(other, line)| !dead.contains(&other) && contains_word(&line.text, name));
            if !used {
                next_dead.insert(index);
            }
        }
        if next_dead.is_empty() {
            break;
        }
        dead.extend(next_dead);
    }
    if dead.is_empty() {
        inline_selector_slots(lines, origins);
        return;
    }
    let header_index = lines.iter().position(|line| is_function_header(&line.text));
    let mut pending: Vec<OriginId> = Vec::new();
    let mut kept: Vec<SourceLine> = Vec::with_capacity(lines.len());
    for (index, line) in std::mem::take(lines).into_iter().enumerate() {
        if dead.contains(&index) {
            pending.extend(line_origins(&line));
            continue;
        }
        let mut line = line;
        if Some(index) != header_index {
            attach_pending(&mut line, &mut pending, origins);
        }
        kept.push(line);
    }
    if !pending.is_empty() {
        let origin = fold(origins, &pending);
        if let Some(target) = kept.iter_mut().rev().find(|line| !line.tokens.is_empty()) {
            target.tokens.push(empty_token(origin));
        }
    }
    *lines = kept;
    inline_selector_slots(lines, origins);
}

/// Selector values spilled to a stack slot and reloaded
/// (`(rsp - 0x70).pointee = #selector(handleTogglesChanged)` then
/// `v133.setAction((rsp - 0x70).pointee)`): the store is compiler
/// bookkeeping for a compile-time selector reference; replace every later
/// read of the slot with the selector expression and drop the store line.
fn inline_selector_slots(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    use std::collections::BTreeMap;
    let mut stores: Vec<(String, String, usize)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let text = line.text.trim();
        let Some((lhs, rhs)) = text.split_once(" = ") else {
            continue;
        };
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if !rhs.starts_with("#selector(") && !rhs.starts_with("Selector(\"") {
            continue;
        }
        let Some(inner) = lhs
            .strip_prefix("(rsp - 0x")
            .or_else(|| lhs.strip_prefix("(sp - 0x"))
        else {
            continue;
        };
        let Some(hex) = inner.strip_suffix(").pointee") else {
            continue;
        };
        let base = if lhs.starts_with("(sp") { "sp" } else { "rsp" };
        let key = format!("({base} - 0x{hex}).pointee");
        if stores.iter().any(|(k, _, _)| k == &key) {
            stores.push((key, rhs.to_owned(), index));
        } else {
            stores.push((key, rhs.to_owned(), index));
        }
    }
    if stores.is_empty() {
        return;
    }
    // Only slots written with one consistent selector expression.
    let mut unique: BTreeMap<String, (String, usize)> = BTreeMap::new();
    let mut conflicts: Vec<String> = Vec::new();
    for (key, value, index) in &stores {
        match unique.get(key) {
            Some((existing, _)) if existing != value => conflicts.push(key.clone()),
            _ => {
                unique.entry(key.clone()).or_insert((value.clone(), *index));
            }
        }
    }
    for key in &conflicts {
        unique.remove(key);
    }
    if unique.is_empty() {
        return;
    }
    let mut dropped: BTreeMap<usize, Vec<OriginId>> = BTreeMap::new();
    for (key, (value, store_index)) in &unique {
        let mut replaced_any = false;
        for (index, line) in lines.iter_mut().enumerate() {
            if index == *store_index || !line.text.contains(key.as_str()) {
                continue;
            }
            // Never rewrite another store of the same slot.
            let trimmed = line.text.trim();
            if trimmed.starts_with(key.as_str()) && trimmed.contains(" = ") {
                continue;
            }
            if !line.text.contains(key.as_str()) {
                continue;
            }
            replaced_any = true;
            line.text = line.text.replace(key.as_str(), value);
        }
        let _ = replaced_any;
        dropped.insert(*store_index, Vec::new());
    }
    if dropped.is_empty() {
        return;
    }
    let mut pending: Vec<OriginId> = Vec::new();
    let mut kept: Vec<SourceLine> = Vec::with_capacity(lines.len());
    for (index, line) in std::mem::take(lines).into_iter().enumerate() {
        if dropped.contains_key(&index) {
            pending.extend(line_origins(&line));
            continue;
        }
        let mut line = line;
        attach_pending(&mut line, &mut pending, origins);
        kept.push(line);
    }
    if !pending.is_empty() {
        let origin = fold(origins, &pending);
        if let Some(target) = kept.iter_mut().rev().find(|line| !line.tokens.is_empty()) {
            target.tokens.push(empty_token(origin));
        }
    }
    *lines = kept;
}

/// The local name of a `let <name> = #selector(...)` /
/// `let <name> = Selector("...")` line (also `var`); `None` for any other
/// line.
fn selector_binding(line: &SourceLine) -> Option<String> {
    let trimmed = line.text.trim();
    let rest = trimmed
        .strip_prefix("let ")
        .or_else(|| trimmed.strip_prefix("var "))?;
    let (name, rhs) = rest.split_once(" = ")?;
    let name = name.trim();
    let rhs = rhs.trim().trim_end_matches(';').trim_end();
    let is_selector = (rhs.starts_with("#selector(") && rhs.ends_with(')'))
        || (rhs.starts_with("Selector(\"") && rhs.ends_with("\")"));
    (is_selector && !name.is_empty()).then(|| name.to_owned())
}

/// Whether a printed line is the emitter's opaque-instruction placeholder.
fn is_opaque_statement(trimmed: &str) -> bool {
    let core = trimmed
        .trim_end_matches(';')
        .trim_end()
        .trim_start_matches("__");
    core.starts_with("opaque(")
}

/// Emit the pending run of opaque-instruction placeholders as one comment
/// line carrying every dropped line's origins.
fn flush_opaque(
    out: &mut Vec<SourceLine>,
    run: &mut Option<(String, Vec<OriginId>, usize)>,
    origins: &mut OriginTable,
) {
    let Some((indent, list, count)) = run.take() else {
        return;
    };
    let origin = fold(origins, &list);
    out.push(SourceLine {
        text: format!("{indent}// opaque: {count} 条指令语义未建模"),
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens: vec![empty_token(origin)],
    });
}

/// Prologue/epilogue stack bookkeeping the emitted C shows as register
/// save/restore of callee-saved registers: machine framing, not Swift
/// statements.
fn is_frame_bookkeeping(trimmed: &str) -> bool {
    let core = trimmed.trim_end_matches(';').trim_end();
    let Some((lhs, rhs)) = core.split_once(" = ") else {
        return false;
    };
    let lhs = lhs.trim();
    let rhs = rhs.trim();
    const CALLEE_SAVED: &[&str] = &[
        "rbp", "rbx", "r12", "r13", "r14", "r15", "x19", "x20", "x21", "x22", "x23", "x24", "x25",
        "x26", "x27", "x28",
    ];
    if lhs.contains("rsp") && CALLEE_SAVED.contains(&rhs) {
        return true;
    }
    if CALLEE_SAVED.contains(&lhs) {
        let rhs_core = rhs.trim_end_matches(".pointee").trim_end();
        if rhs_core.starts_with("(rsp")
            || rhs_core.starts_with("*(uint64_t*)(rsp")
            || rhs_core.starts_with("*(uint64_t *)(rsp")
        {
            return true;
        }
        if rhs == "rsp" || lhs == "rbp" && rhs == "rsp" {
            return true;
        }
    }
    core == "rbp = rsp" || core == "rsp = rbp"
}

/// Fold `let vN = Class()` followed by `let vM = vN.init(...)` (the only
/// use of `vN`) into `let vM = Class(...)`: Swift source initializes in one
/// expression, and the allocator/init pair the compiler emits would
/// otherwise print as a temporary.
fn fold_allocated_initializers(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    // (alloc line index, init line index, variable, class)
    let mut pairs: Vec<(usize, usize, String, String)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.text.trim();
        let Some(rest) = trimmed.strip_prefix("let ") else {
            continue;
        };
        let Some((name, rhs)) = rest.split_once(" = ") else {
            continue;
        };
        let rhs = rhs.trim_end_matches(';').trim_end();
        let Some(class) = rhs.strip_suffix("()") else {
            continue;
        };
        if !is_decl_name(name)
            || class.is_empty()
            || !class.starts_with(|c: char| c.is_ascii_uppercase())
            || !class
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }
        let mut uses = Vec::new();
        for (other_index, other) in lines.iter().enumerate() {
            if other_index == index {
                continue;
            }
            if contains_word(&other.text, name) {
                uses.push(other_index);
            }
        }
        let [init_index] = uses.as_slice() else {
            continue;
        };
        let init_line = lines[*init_index].text.clone();
        let needle = format!("{name}.init(");
        if !init_line.contains(&needle) {
            continue;
        }
        pairs.push((index, *init_index, name.to_owned(), class.to_owned()));
    }
    if pairs.is_empty() {
        return;
    }
    let mut removed: BTreeSet<usize> = BTreeSet::new();
    for (alloc_index, init_index, name, class) in &pairs {
        if removed.contains(alloc_index) || removed.contains(init_index) {
            continue;
        }
        let old = lines[*init_index].clone();
        let new_text = old
            .text
            .replacen(&format!("{name}.init("), &format!("{class}("), 1);
        let merged = fold(
            origins,
            &line_origins(&old)
                .into_iter()
                .chain(line_origins(&lines[*alloc_index]))
                .collect::<Vec<_>>(),
        );
        let mut rebuilt = build_line(&old, &new_text, origins);
        rebuilt.tokens.clear();
        rebuilt.tokens = map_tokens(&old, &new_text, merged);
        rebuilt.tokens.push(empty_token(fold(
            origins,
            &line_origins(&lines[*alloc_index]),
        )));
        lines[*init_index] = rebuilt;
        removed.insert(*alloc_index);
    }
    let mut index = 0usize;
    lines.retain(|_| {
        let keep = !removed.contains(&index);
        index += 1;
        keep
    });
}

/// The binding of a Swift field offset kept in a local (`let v9 =
/// self.didDrag`): the x86-64 emitter hoists the offset load of a stored
/// property used through `(self + offset)` into a temporary, which the
/// rewrite spells `self.<field>`. Returns `(variable, field)`.
fn self_offset_binding(line: &SourceLine) -> Option<(String, String)> {
    let trimmed = line.text.trim();
    let rest = trimmed.strip_prefix("let ")?;
    let (name, rhs) = rest.split_once(" = ")?;
    let name = name.trim();
    let rhs = rhs.trim().trim_end_matches(';').trim_end();
    if !is_decl_name(name) {
        return None;
    }
    let field = rhs.strip_prefix("self.")?;
    if field.is_empty()
        || !field
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || !field.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
    {
        return None;
    }
    Some((name.to_owned(), field.to_owned()))
}

/// Drop a dead alias of `self` (`let v13 = self`, `let v13 = (rsp -
/// 0x38).pointee`) that no other surviving line names: a self-copy local
/// is spelled `self` at its uses, so the binding is only a leftover
/// declaration. Its origins move to the next kept line like any other
/// dropped line.
fn drop_dead_self_aliases(
    lines: &mut Vec<SourceLine>,
    facts: &Facts<'_>,
    origins: &mut OriginTable,
) {
    let mut dead: BTreeSet<usize> = BTreeSet::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.text.trim();
        let name = if let Some((lhs, _)) = split_top_level_assign(trimmed) {
            lhs.trim()
                .strip_prefix("let ")
                .or_else(|| lhs.trim().strip_prefix("var "))
                .map(str::trim)
        } else if let Some(rest) = trimmed
            .strip_prefix("var ")
            .or_else(|| trimmed.strip_prefix("let "))
        {
            // A declaration without initializer (`var v13: UInt64`); only
            // a single-name declaration is matched.
            rest.split_once(':').map(|(name, _)| name.trim())
        } else {
            None
        };
        let Some(name) = name else {
            continue;
        };
        if !is_decl_name(name) || facts.param_names.get(name).map(String::as_str) != Some("self") {
            continue;
        }
        let used = lines
            .iter()
            .enumerate()
            .any(|(other, other_line)| other != index && contains_word(&other_line.text, name));
        if !used {
            dead.insert(index);
        }
    }
    if dead.is_empty() {
        return;
    }
    let header_index = lines.iter().position(|line| is_function_header(&line.text));
    let mut pending: Vec<OriginId> = Vec::new();
    let mut kept: Vec<SourceLine> = Vec::with_capacity(lines.len());
    for (index, line) in std::mem::take(lines).into_iter().enumerate() {
        if dead.contains(&index) {
            pending.extend(line_origins(&line));
            continue;
        }
        let mut line = line;
        if Some(index) != header_index {
            attach_pending(&mut line, &mut pending, origins);
        }
        kept.push(line);
    }
    if !pending.is_empty() {
        let origin = fold(origins, &pending);
        if let Some(target) = kept.iter_mut().rev().find(|line| !line.tokens.is_empty()) {
            target.tokens.push(empty_token(origin));
        }
    }
    *lines = kept;
}

/// Fold a hoisted field-offset temporary back into the field it names:
/// `let v9 = self.didDrag` followed by `(self + v9).pointee = 0` (the
/// x86-64 emitter keeps the offset in a local) is the store `self.didDrag = 0`
/// the AArch64 slice prints directly. Every `(self + vN).pointee` use of a
/// local bound once by `let vN = self.<field>` (and not assigned anywhere
/// else) becomes `self.<field>`; the binding is dropped when nothing else
/// names it, its origins moving to the next kept line.
fn inline_self_offset_stores(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    let mut bindings: Vec<(String, String, usize)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some((name, field)) = self_offset_binding(line) {
            bindings.push((name, field, index));
        }
    }
    if bindings.is_empty() {
        return;
    }
    let mut removed: BTreeSet<usize> = BTreeSet::new();
    for (name, field, definition) in &bindings {
        // The local is bound exactly once: a second binding or any
        // assignment to the name means the value is reused for something
        // else (`var v1 = self.totalPages` then `v1 = ...`).
        let rebound = bindings
            .iter()
            .filter(|(other, _, _)| other == name)
            .count()
            > 1
            || lines
                .iter()
                .enumerate()
                .any(|(index, line)| index != *definition && is_assignment_to(&line.text, name));
        if rebound {
            continue;
        }
        let needle = format!("(self + {name}).pointee");
        let replacement = format!("self.{field}");
        let mut used = false;
        for (index, line) in lines.iter_mut().enumerate() {
            if index == *definition
                || removed.contains(&index)
                || !line.text.contains(needle.as_str())
            {
                continue;
            }
            let new_text = line.text.replace(needle.as_str(), &replacement);
            *line = build_line(line, &new_text, origins);
            used = true;
        }
        if !used {
            continue;
        }
        let still_used = lines.iter().enumerate().any(|(index, line)| {
            index != *definition && !removed.contains(&index) && contains_word(&line.text, name)
        });
        if !still_used {
            removed.insert(*definition);
        }
    }
    if removed.is_empty() {
        return;
    }
    let header_index = lines.iter().position(|line| is_function_header(&line.text));
    let mut pending: Vec<OriginId> = Vec::new();
    let mut kept: Vec<SourceLine> = Vec::with_capacity(lines.len());
    for (index, line) in std::mem::take(lines).into_iter().enumerate() {
        if removed.contains(&index) {
            pending.extend(line_origins(&line));
            continue;
        }
        let mut line = line;
        if Some(index) != header_index {
            attach_pending(&mut line, &mut pending, origins);
        }
        kept.push(line);
    }
    if !pending.is_empty() {
        let origin = fold(origins, &pending);
        if let Some(target) = kept.iter_mut().rev().find(|line| !line.tokens.is_empty()) {
            target.tokens.push(empty_token(origin));
        }
    }
    *lines = kept;
}

/// Whether `text` is a statement assigning to `name` (`name = ...`,
/// `name.f = ...`, `name[x] = ...`): a top-level assignment whose target
/// starts with `name`. A `let`/`var` declaration, a comparison or a read
/// is not an assignment.
fn is_assignment_to(text: &str, name: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.starts_with("let ") || trimmed.starts_with("var ") {
        return false;
    }
    let Some((lhs, _)) = split_top_level_assign(trimmed) else {
        return false;
    };
    let lhs = lhs.trim();
    let Some(rest) = lhs.strip_prefix(name) else {
        return false;
    };
    rest.is_empty() || rest.starts_with(['.', '['])
}

/// Whether `word` appears in `text` as a whole C identifier.
fn contains_word(text: &str, word: &str) -> bool {
    let mut from = 0usize;
    while let Some(offset) = text[from..].find(word) {
        let start = from + offset;
        let end = start + word.len();
        let before_ok = start == 0
            || !text.as_bytes()[start - 1].is_ascii_alphanumeric()
                && text.as_bytes()[start - 1] != b'_';
        let after_ok = end >= text.len()
            || !text.as_bytes()[end].is_ascii_alphanumeric() && text.as_bytes()[end] != b'_';
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

fn fold(origins: &mut OriginTable, list: &[OriginId]) -> OriginId {
    let mut out = 0;
    for &origin in list {
        if origin == 0 {
            continue;
        }
        out = if out == 0 {
            origin
        } else {
            origins.union(out, origin)
        };
    }
    out
}

fn line_origins(line: &SourceLine) -> Vec<OriginId> {
    line.tokens.iter().map(|token| token.origin).collect()
}

fn empty_token(origin: OriginId) -> Token {
    Token {
        start: 0,
        len: 0,
        kind: TokenKind::Unknown,
        origin,
        basis: Basis::Derived,
        origin_truncated: false,
        entity: None,
        assumption: None,
    }
}

fn attach_pending(line: &mut SourceLine, pending: &mut Vec<OriginId>, origins: &mut OriginTable) {
    if pending.is_empty() {
        return;
    }
    let origin = fold(origins, pending);
    pending.clear();
    line.tokens.insert(0, empty_token(origin));
}

fn is_struct_preamble(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("struct s_") else {
        return false;
    };
    let Some(open) = rest.find('{') else {
        return false;
    };
    let head = rest[..open].trim();
    !head.is_empty()
        && head.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_')
        && rest.trim_end().ends_with(['{', ';'])
}

fn clean_comment(comment: &str) -> Option<String> {
    if let Some(rest) = comment.strip_prefix("// assumes:") {
        let mut text = rest.trim().to_owned();
        for phrase in [
            " with inferred arguments",
            " at 0 calls;",
            " a callee given a frame address touches only the object there;",
            " the stack-alignment push of rax not shown;",
        ] {
            text = text.replace(phrase, "");
        }
        let text = text.trim().trim_start_matches(';').trim();
        return (!text.is_empty()).then(|| format!("// assumes: {text}"));
    }
    Some(comment.to_owned())
}

fn comment_line(indent: &str, comment: &str) -> SourceLine {
    SourceLine {
        text: format!("{indent}{comment}"),
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// The Swift header
// ---------------------------------------------------------------------------

fn is_function_header(text: &str) -> bool {
    if text.is_empty() || text.starts_with([' ', '\t', '/', '#']) {
        return false;
    }
    parse_c_header(text).is_some()
}

/// `T Name(params) {` → `(name, parameter names)`.
fn parse_c_header(text: &str) -> Option<(String, Vec<String>)> {
    let body = text.trim_end().strip_suffix('{')?.trim_end();
    let open = body.find('(')?;
    if !body.ends_with(')') {
        return None;
    }
    let head = body[..open].trim_end();
    let split = head.rfind(|c: char| c.is_whitespace() || c == '*')?;
    let name = head[split + 1..].trim();
    let returns = head[..=split].trim();
    if name.is_empty()
        || returns.is_empty()
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || !returns
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b' ' | b'*'))
    {
        return None;
    }
    let params = split_params(&body[open + 1..body.len() - 1]);
    Some((name.to_owned(), params))
}

fn split_params(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                push_param_name(&text[start..index], &mut out);
                start = index + 1;
            }
            _ => {}
        }
    }
    push_param_name(&text[start..], &mut out);
    out
}

fn push_param_name(part: &str, params: &mut Vec<String>) {
    let part = part.trim();
    if part.is_empty() || part == "void" || part == "..." {
        return;
    }
    if let Some(at) = part.find("(*") {
        if let Some(end) = part[at + 2..].find(')') {
            let name = &part[at + 2..at + 2 + end];
            if !name.is_empty() {
                params.push(name.to_owned());
                return;
            }
        }
    }
    if let Some(name) = part
        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|word| !word.is_empty())
    {
        params.push(name.to_owned());
    }
}

/// `func <Swift path>(<params>) [-> Result] {`.
fn swift_header(
    line: &SourceLine,
    facts: &Facts<'_>,
    origins: &mut OriginTable,
    instructions: u32,
) -> SourceLine {
    let symbol = &facts.entry.symbol;
    let path = if symbol.path.is_empty() {
        facts.printed_name.to_owned()
    } else {
        symbol.path.clone()
    };
    let mut text = format!("func {path}");
    let params = if !facts.param_decls.is_empty() {
        facts.param_decls.clone()
    } else if facts.entry.params_known && symbol.parameters.is_empty() {
        // A parsed Swift symbol with no parameters (`...yyF`) states an
        // empty parameter list: Swift passes no argument registers, so
        // the ABI names the C header printed are not Swift parameters.
        Vec::new()
    } else {
        swift_parameters(symbol, facts.abi_params)
    };
    // A Swift function declaration always carries its parameter list, even
    // when the symbol has none (no parens would not parse as Swift).
    text.push('(');
    text.push_str(&params.join(", "));
    text.push(')');
    // The symbol's normalized signature tail (`(types) async throws -> R`)
    // states the effect clauses the demangler printed before the arrow;
    // the header carries them between the parameter list and the result.
    let effect = symbol.effect_clause();
    if !effect.is_empty() && effect.len() <= 32 {
        text.push(' ');
        text.push_str(&effect);
    }
    if let Some(result) = swift_result(symbol) {
        text.push_str(" -> ");
        text.push_str(&result);
    }
    text.push_str(" {");
    let _ = instructions;
    let list = line_origins(line);
    let origin = fold(origins, &list);
    let entity = line
        .tokens
        .iter()
        .find(|token| token.kind == TokenKind::Function)
        .and_then(|token| token.entity);
    let len = text.len().min(usize::from(u16::MAX)) as u16;
    SourceLine {
        text,
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens: vec![Token {
            start: 0,
            len,
            kind: TokenKind::Function,
            origin,
            basis: Basis::Observed,
            origin_truncated: false,
            entity,
            assumption: None,
        }],
    }
}

fn swift_parameters(symbol: &SwiftSymbol, abi: &[String]) -> Vec<String> {
    if symbol.parameters.is_empty() {
        // The symbol states no parameter list: the ABI argument slots the
        // C header printed (`rdi`, `rsi`, `x0`, ...) are not Swift
        // parameter names. Each printed slot becomes one clearly-unknown
        // unlabeled placeholder, so the arity stays visible and the
        // names and types stay labelled unknown.
        return abi
            .iter()
            .filter(|parameter| !parameter.is_empty())
            .enumerate()
            .map(|(index, _)| format!("_ arg{index}: /* unknown */"))
            .collect();
    }
    let mut out = Vec::new();
    for (index, parameter) in symbol.parameters.iter().enumerate() {
        let label = parameter.label_text();
        let ty = swift_expr::swift_type_from_metadata(&parameter.ty)
            .unwrap_or_else(|| parameter.ty.clone());
        let ty = shorten_sdk_type_names(&ty);
        let ty = if ty.is_empty() { None } else { Some(ty) };
        match (label, ty) {
            // Swift's mangling carries no source name for an unlabeled
            // parameter: a neutral `argN` stands in, never an ABI register.
            ("_", Some(ty)) => out.push(format!("_ arg{index}: {ty}")),
            ("_", None) => out.push(format!("_ arg{index}")),
            (label, Some(ty)) => out.push(format!("{label}: {ty}")),
            (label, None) => out.push(label.to_owned()),
        }
    }
    out
}

/// Apple SDK modules whose types Swift source writes unqualified
/// (`CoreGraphics.CGFloat` → `CGFloat`, `Foundation.URL` → `URL`,
/// `Swift.Int` → `Int`, `Dispatch.DispatchQueue` → `DispatchQueue`).
/// A type of any other module (such as the application's own) stays
/// qualified.
const SDK_TYPE_MODULES: [&str; 16] = [
    "Swift",
    "Foundation",
    "CoreGraphics",
    "CoreFoundation",
    "QuartzCore",
    "CoreAnimation",
    "CoreData",
    "CoreImage",
    "CoreText",
    "Dispatch",
    "ObjectiveC",
    "Darwin",
    "_Concurrency",
    "AppKit",
    "UIKit",
    "Combine",
];

/// Swift standard-library value and collection types whose unqualified
/// spelling is unambiguous so Swift source writes them without `Swift.`
/// (`Swift.Int` → `Int`, `Swift.Array<Swift.String>` → `[String]`,
/// `Swift.Result<Swift.String, Swift.Error>` → `Result<String, Error>`).
/// Other Swift-module names keep their qualification (`Swift.Encoder`,
/// `Swift.Decoder`, `Swift.Hashable`, `Swift.Encodable`): their short
/// names could collide with a type in scope, so stripping `Swift.` there
/// is not safe.
const SWIFT_UNQUALIFIED_TYPES: [&str; 33] = [
    "Int",
    "UInt",
    "Int8",
    "UInt8",
    "Int16",
    "UInt16",
    "Int32",
    "UInt32",
    "Int64",
    "UInt64",
    "Double",
    "Float",
    "Bool",
    "String",
    "Character",
    "Substring",
    "Array",
    "Dictionary",
    "Set",
    "Optional",
    "Result",
    "Void",
    "Any",
    "AnyObject",
    "AnyHashable",
    "Never",
    "Range",
    "ClosedRange",
    "Error",
    "Int128",
    "UInt128",
    "Float16",
    "Float80",
];

/// Whether the component starting at `rest` is one of the standard
/// library value and collection types whose `Swift.` qualification Swift
/// source omits ([`SWIFT_UNQUALIFIED_TYPES`]).
fn swift_type_unqualified(rest: &str) -> bool {
    let component: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    SWIFT_UNQUALIFIED_TYPES.contains(&component.as_str())
}

/// Shorten module-qualified Apple SDK type names in a Swift type spelling:
/// Foundation, CoreGraphics and the other framework modules drop their
/// qualification (`CoreGraphics.CGFloat` → `CGFloat`,
/// `Foundation.URL` → `URL`), and the standard library's value and
/// collection types drop `Swift.` (`Swift.Array<Foundation.URL>` →
/// `[URL]`, `Swift.Optional<Swift.Error>` → `Error?`). Other Swift-module
/// names keep `Swift.` (`Swift.Encoder`, `Swift.Decoder`,
/// `Swift.Hashable`, `Swift.Encodable`), as does a module qualification of
/// another module (`FixtureApp.AppItem`).
fn shorten_sdk_type_names(ty: &str) -> String {
    if ty.is_empty() || ty.len() > MAX_LINE {
        return ty.to_owned();
    }
    let bytes = ty.as_bytes();
    let mut out = String::with_capacity(ty.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let boundary = index == 0
            || !(bytes[index - 1].is_ascii_alphanumeric()
                || bytes[index - 1] == b'_'
                || bytes[index - 1] == b'.');
        if boundary {
            let mut skipped = None;
            for module in SDK_TYPE_MODULES {
                if ty[index..].starts_with(module) && bytes.get(index + module.len()) == Some(&b'.')
                {
                    let after = index + module.len() + 1;
                    if bytes
                        .get(after)
                        .is_some_and(|b| b.is_ascii_uppercase() || *b == b'_')
                    {
                        if module == "Swift" && !swift_type_unqualified(&ty[after..]) {
                            break;
                        }
                        skipped = Some(after);
                        break;
                    }
                }
            }
            if let Some(after) = skipped {
                index = after;
                continue;
            }
        }
        let ch = ty[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// The Swift header parameter declarations and the ABI register → Swift
/// parameter name map of one function. An `@objc` thunk enters with the
/// Objective-C convention: the first two arguments are `self` and `_cmd`,
/// so its Swift parameters start at the third register.
fn swift_parameter_mapping(
    entry: &Entry,
    symbol: &SwiftSymbol,
    abi: &[String],
) -> (Vec<String>, BTreeMap<String, String>) {
    let mut names = BTreeMap::new();
    if entry.objc_thunk
        && let Some(receiver) = abi.first()
    {
        names.insert(receiver.clone(), "self".to_owned());
    }
    if symbol.parameters.is_empty() {
        if !entry.params_known || entry.objc_thunk {
            // The header printed `_ argN: /* unknown */` placeholders for
            // the ABI slots: the body names those same slots `argN`, never
            // the ABI register names.
            for (index, register) in abi.iter().filter(|p| !p.is_empty()).enumerate() {
                if register != "self" && !register.is_empty() {
                    names.insert(register.clone(), format!("arg{index}"));
                }
            }
        }
        return (Vec::new(), names);
    }
    let skip = if entry.objc_thunk { 2 } else { 0 };
    let decls = swift_parameters(
        symbol,
        &abi.get(skip..)
            .map(|rest| rest.to_vec())
            .unwrap_or_default(),
    );
    for (index, parameter) in symbol.parameters.iter().enumerate() {
        let label = parameter.label_text();
        let name = if label == "_" || label.is_empty() {
            format!("arg{index}")
        } else {
            label.to_owned()
        };
        if let Some(register) = abi.get(skip + index)
            && register != "self"
        {
            names.insert(register.clone(), name);
        }
    }
    (decls, names)
}

fn swift_result(symbol: &SwiftSymbol) -> Option<String> {
    // Metadata records and compiler-generated value witnesses / metadata
    // accessors carry their type in `result`, not a return type.
    if matches!(
        symbol.kind,
        SwiftNameKind::Metadata
            | SwiftNameKind::TypeMetadataAccessor
            | SwiftNameKind::TypeDescriptor
    ) {
        return None;
    }
    let result = symbol.result.as_deref()?;
    if result.is_empty() || result == "()" || result == "Swift.Void" {
        return None;
    }
    swift_expr::swift_type_from_metadata(result)
        .map(|ty| shorten_sdk_type_names(&ty))
        .filter(|ty| ty != "Void" && ty != "()")
}

/// Whether a Void function's `return <value>` line prints a bare
/// `return`: `returned` is the text after `return `, and only a plain
/// identifier, constant or literal (`v3`, `0`, `1`, `nil`) is dropped.
/// A non-Void function keeps its returned value, and a call or compound
/// expression (`return foo()`, `return a + b`) stays as written.
fn void_return_is_bare(returned: &str, facts: &Facts<'_>) -> bool {
    if swift_result(&facts.entry.symbol).is_some() {
        return false;
    }
    is_simple_return_value(returned.trim())
}

/// Whether `text` is a plain identifier, integer constant or literal
/// keyword (`v3`, `arg0`, `0`, `0x10`, `nil`, `true`, `false`): no call,
/// parentheses, operators or member access.
fn is_simple_return_value(text: &str) -> bool {
    if text.is_empty() || text.len() > 64 {
        return false;
    }
    if matches!(text, "nil" | "true" | "false") {
        return true;
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        return text.len() <= 20;
    }
    let mut chars = text.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ---------------------------------------------------------------------------
// Rewriting one line
// ---------------------------------------------------------------------------

enum LineOutcome {
    Drop,
    Keep(String),
}

/// Rewrite one non-comment code line (its trimmed text and indent).
fn rewrite_line_text(
    line: &SourceLine,
    trimmed: &str,
    indent: &str,
    facts: &Facts<'_>,
) -> LineOutcome {
    let cleaned = strip_emitter_notes(trimmed);
    let cleaned = cleaned.trim_end();
    let cleaned = if cleaned.ends_with(';') {
        format!("{};", cleaned.trim_end_matches(';').trim_end())
    } else {
        cleaned.to_owned()
    };
    let core = cleaned.trim_end_matches(';').trim_end();
    if matches!(core, "}" | "{" | "};") {
        return LineOutcome::Keep(line.text.trim_end().to_owned());
    }
    if let Some(outcome) = rewrite_control(core, indent, facts) {
        return outcome;
    }
    if let Some(outcome) = rewrite_declaration(core, indent, facts) {
        return outcome;
    }
    if is_implicit_statement(core) || is_noisy_swift_runtime_statement(core) {
        return LineOutcome::Drop;
    }
    if core == "__trap()" {
        return LineOutcome::Keep(format!("{indent}fatalError()"));
    }
    if let Some(returned) = core.strip_prefix("return ") {
        let returned = returned.trim();
        if is_implicit_statement(returned) {
            // `return swift_release(v)`: the release is implicit in Swift;
            // the function returns nothing there.
            return LineOutcome::Keep(format!("{indent}return"));
        }
        if void_return_is_bare(returned, facts) {
            // A Void function returns no value: `return v3` is `return`.
            return LineOutcome::Keep(format!("{indent}return"));
        }
    }
    let rewritten = rewrite_expression(core, facts);
    if is_implicit_rewritten_statement(&rewritten)
        || is_bare_swift_arc_statement(&rewritten)
        || is_pure_expression_statement(&rewritten)
        || is_self_assignment(&rewritten)
        || is_stack_probe_statement(&rewritten)
    {
        return LineOutcome::Drop;
    }
    LineOutcome::Keep(format!("{indent}{rewritten}"))
}

/// Whether a rewritten statement is solely a `__chkstk_darwin(...)`
/// stack-probe call (the Swift stack check reserves frame space; it has no
/// Swift spelling and the function header already notes the calls). Only a
/// bare call statement matches: an assignment (`let v2 = __chkstk_darwin()`)
/// or a larger expression around the probe stays.
fn is_stack_probe_statement(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("__chkstk_darwin(") else {
        return false;
    };
    matching_close(rest) == Some(rest.len())
}

/// Whether a rewritten bare statement is a pure expression with no
/// effect: a metatype reference (`DispatchWorkItemFlags.self`) or a
/// static member reference whose base is a capitalized type name
/// (`DispatchQoS.unspecified`, `CharacterSet.whitespacesAndNewlines`,
/// `AppItem.self`). Swift warns that such a statement has no effect; the
/// compiler emitted a static-metadata or enum-case access the generic
/// emitter printed as a bare call. A lowercase base (`v1.description`, a
/// function call `foo()` with parentheses) is not matched.
fn is_pure_expression_statement(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.len() > 160 || text.contains(['(', ')', ' ', '+', '=', '&', '|']) {
        return false;
    }
    let Some((base, member)) = text.rsplit_once('.') else {
        return false;
    };
    if member.is_empty()
        || !member
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || !member.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
    {
        return false;
    }
    let Some(base_type) = base.rsplit('.').next() else {
        return false;
    };
    !base_type.is_empty() && base_type.starts_with(|c: char| c.is_ascii_uppercase())
}

/// Whether a rewritten statement is a self-assignment `L = L`: the same
/// text on both sides of the top-level assignment (`var_50.field_0 =
/// var_50.field_0`, `(rsp - 0x58).pointee = (rsp - 0x58).pointee`). A
/// write of a value to itself changes nothing.
fn is_self_assignment(text: &str) -> bool {
    let Some((lhs, rhs)) = split_top_level_assign(text) else {
        return false;
    };
    let lhs = lhs.trim();
    let rhs = rhs.trim();
    !lhs.is_empty() && lhs == rhs
}

/// Swift's frozen stdlib precondition helpers report a trap and do not
/// return; the following `fatalError()` is the trap itself, so the helper
/// call is not a statement Swift source spells. These names are exact
/// stdlib identifiers (the dictionary key hashable precondition).
const STDLIB_PRECONDITION_TRAPS: [&str; 1] =
    ["KEY_TYPE_OF_DICTIONARY_VIOLATES_HASHABLE_REQUIREMENTS"];

/// A bare statement whose Swift spelling is still an implicit runtime
/// helper (`LaunchSettings.witnessTable()`, `Representation_consume(v1)`,
/// `Swift.retain(v3)`): dropped only when that call is the whole statement
/// (its opening `(` closes at the very end). A wrapper around a value that
/// is used (`Swift.retain(v3) + 1`, `x = Swift.retain(v3)`) and an assigned
/// result (`let v2 = Swift.beginAccess(...)`) stay.
fn is_implicit_rewritten_statement(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(open) = trimmed.find('(') else {
        return false;
    };
    if !trimmed.ends_with(')') {
        return false;
    }
    let inner = &trimmed[open + 1..];
    if matching_close(inner) != Some(inner.len()) {
        return false;
    }
    let name = trimmed[..open].trim();
    if matches!(
        name,
        "Swift.beginAccess"
            | "Swift.endAccess"
            | "Swift.retain"
            | "Swift.release"
            | "Swift.bridgeObjectRetain"
            | "Swift.bridgeObjectRelease"
    ) {
        return true;
    }
    // A rewritten stdlib precondition helper (`Swift_KEY_TYPE_...` printed
    // as its readable member): the following `fatalError()` is the trap.
    if STDLIB_PRECONDITION_TRAPS.contains(&name) {
        return true;
    }
    name.ends_with(".witnessTable") || outlined_operation(name.rsplit('.').next().unwrap_or(name))
}

/// Control lines: `if (c) {`, `else if (c) {`, `while (c) {`, `if (c) stmt;`,
/// `if (c) __trap();`, `} while (c);`, `goto L;`, `L:` labels, `do {`,
/// `else {`, `break`, `continue`.
fn rewrite_control(core: &str, indent: &str, facts: &Facts<'_>) -> Option<LineOutcome> {
    match core {
        "else" | "else {" | "do {" => {
            return Some(LineOutcome::Keep(format!("{indent}{core}")));
        }
        "while (true)" => {
            return Some(LineOutcome::Keep(format!("{indent}while true {{")));
        }
        "break" | "continue" => {
            return Some(LineOutcome::Keep(format!("{indent}{core}")));
        }
        _ => {}
    }
    if let Some(label) = core.strip_suffix(':')
        && label.starts_with("L_")
    {
        return Some(LineOutcome::Keep(format!("{indent}// {label}:")));
    }
    if let Some(target) = core.strip_prefix("goto ") {
        return Some(LineOutcome::Keep(format!("{indent}// goto {target}")));
    }
    // `} while (cond);` — the tail of a do-while loop.
    if let Some(rest) = core.strip_prefix("} while (") {
        let cond_text = rest.strip_suffix(')')?;
        let cond = rewrite_expression(cond_text, facts);
        return Some(LineOutcome::Keep(format!("{indent}}} while {cond}")));
    }
    for keyword in ["else if", "if", "while"] {
        let Some(after_keyword) = core.strip_prefix(keyword) else {
            continue;
        };
        let Some(after_space) = after_keyword.chars().next().filter(|c| c.is_whitespace()) else {
            continue;
        };
        let _ = after_space;
        let rest = after_keyword.trim_start();
        let Some(after_open) = rest.strip_prefix('(') else {
            continue;
        };
        let Some(close) = matching_close(after_open) else {
            continue;
        };
        let cond_text = &after_open[..close - 1];
        let cond = rewrite_expression(cond_text, facts);
        let tail = after_open[close..].trim();
        let prefix = if keyword == "else if" {
            "else if"
        } else {
            keyword
        };
        if tail == "{" {
            return Some(LineOutcome::Keep(format!("{indent}{prefix} {cond} {{")));
        }
        let stmt = tail.trim_end_matches(';').trim();
        if stmt == "__trap()" {
            return Some(LineOutcome::Keep(format!(
                "{indent}{prefix} {cond} {{ fatalError() }}"
            )));
        }
        if stmt == "break" || stmt == "continue" {
            return Some(LineOutcome::Keep(format!(
                "{indent}{prefix} {cond} {{ {stmt} }}"
            )));
        }
        if stmt.starts_with("goto ") {
            return Some(LineOutcome::Keep(format!(
                "{indent}{prefix} {cond} {{ {stmt} }}"
            )));
        }
        if is_implicit_statement(stmt) {
            // `if (once != done) swift_once(...)`: the whole statement is
            // the runtime's one-time initialization.
            return Some(LineOutcome::Drop);
        }
        let rewritten = rewrite_expression(stmt, facts);
        let rewritten = match rewritten.strip_prefix("return ") {
            Some(returned) if void_return_is_bare(returned, facts) => "return".to_owned(),
            _ => rewritten,
        };
        return Some(LineOutcome::Keep(format!(
            "{indent}{prefix} {cond} {{ {rewritten} }}"
        )));
    }
    None
}

fn matching_close(text: &str) -> Option<usize> {
    // `text` is the content after an opening `(`.
    let mut depth = 1i32;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether a statement is an implicit Swift/Objective-C runtime call with
/// no used result: removed from the output.
fn is_implicit_statement(core: &str) -> bool {
    let Some(open) = core.find('(') else {
        return false;
    };
    if !core.trim_end().ends_with(')') {
        return false;
    }
    let name = core[..open].trim();
    // The runtime table's exact classification: retain/release/access
    // guards/uniqueness/boxed-existential helpers/one-time initialization
    // and the rest of the compiler-inserted calls Swift source does not
    // spell. Two legacy lowering names the table leaves to callers stay
    // omitted as before.
    super::swift_runtime::is_implicit_swift_runtime(name)
        || STDLIB_PRECONDITION_TRAPS.contains(&name)
        || STDLIB_PRECONDITION_TRAPS
            .iter()
            .any(|trap| name.starts_with(&format!("Swift_{trap}")))
        || matches!(name, "swift_destroy" | "swift_initStrongPointer")
        || name.starts_with("lazy_protocol_witness_table_accessor_for_")
        || name.starts_with("protocol_witness_table_accessor_for_")
        || outlined_operation(name)
}

/// A bare `Swift.<runtime>` call statement the emitter's own rewriting
/// leaves (`Swift.beginAccess(...)`, `Swift.retain(...)`): Swift source does
/// not spell these runtime lifetime/access calls, and their result is not
/// used. A used or assigned result is not a bare statement and stays.
fn is_noisy_swift_runtime_statement(core: &str) -> bool {
    const PREFIXES: [&str; 10] = [
        "Swift.beginAccess(",
        "Swift.endAccess(",
        "Swift.retain(",
        "Swift.retain_n(",
        "Swift.release(",
        "Swift.release_n(",
        "Swift.retainAutoreleasedReturnValue(",
        "Swift.bridgeObjectRetain(",
        "Swift.bridgeObjectRelease(",
        "Swift.unknownObjectRelease(",
    ];
    let Some(prefix) = PREFIXES.iter().find(|prefix| core.starts_with(**prefix)) else {
        return false;
    };
    let rest = &core[prefix.len()..];
    matching_close(rest).is_some_and(|len| prefix.len() + len == core.len())
}

/// The argument of a Swift ARC runtime call (`Swift.release(x)`,
/// `Swift.retain(x)`, `Swift.retainAutoreleasedReturnValue(x)`,
/// `Swift.bridgeObjectRetain(x)`, `Swift.bridgeObjectRelease(x)`): the
/// call that spans all of `text` and takes one simple identifier or chain
/// (`v140`, `v3.field`, `self.window`). `None` for any other call.
fn swift_arc_call_argument(text: &str) -> Option<&str> {
    const CALLS: [&str; 7] = [
        "Swift.release(",
        "Swift.release_n(",
        "Swift.retain(",
        "Swift.retain_n(",
        "Swift.retainAutoreleasedReturnValue(",
        "Swift.bridgeObjectRetain(",
        "Swift.bridgeObjectRelease(",
    ];
    let text = text.trim();
    let prefix = CALLS.iter().find(|call| text.starts_with(**call))?;
    let open = prefix.len() - 1;
    let close = open + 1 + matching_close(&text[open + 1..])?;
    if close != text.len() {
        return None;
    }
    let arg = text[open + 1..close - 1].trim();
    (!arg.is_empty() && is_simple_chain(arg)).then_some(arg)
}

/// Whether a rewritten statement is a bare `Swift.release(x)` /
/// `Swift.retain(x)` / `Swift.retainAutoreleasedReturnValue(x)` call with
/// a simple value argument: compiler ARC bookkeeping, not a Swift
/// statement (a self-assignment `v3 = Swift.release(v3)` drops too). An
/// assigned declaration (`let v2 = Swift.retain(v3)`) and an expression
/// the value is used in (`Swift.foo(Swift.release(v140))`, `x = wrapper`)
/// keep their shape with the wrapper unwrapped.
fn is_bare_swift_arc_statement(text: &str) -> bool {
    if swift_arc_call_argument(text).is_some() {
        return true;
    }
    if let Some((lhs, rhs)) = split_top_level_assign(text) {
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        return is_simple_chain(lhs) && swift_arc_call_argument(rhs) == Some(lhs);
    }
    false
}

/// Unwrap `Swift.release(x)` / `Swift.retain(x)` /
/// `Swift.retainAutoreleasedReturnValue(x)` around a simple identifier or
/// chain wherever it appears as a complete call inside `text`:
/// `Self.foo(Swift.release(v140))` → `Self.foo(v140)`. A call whose
/// argument is a compound expression, or whose parentheses do not close,
/// is kept.
fn unwrap_swift_arc_calls(text: &str) -> String {
    if text.len() > MAX_LINE || !text.contains("Swift.") {
        return text.to_owned();
    }
    // A bare ARC statement (or a self-assignment `v3 = Swift.release(v3)`)
    // is dropped by the caller, not unwrapped into `v3 = v3`.
    if is_bare_swift_arc_statement(text) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find("Swift.") {
        let start = cursor + offset;
        // The call must start at a token boundary (not inside another
        // identifier).
        let boundary = start == 0
            || !(text.as_bytes()[start - 1].is_ascii_alphanumeric()
                || text.as_bytes()[start - 1] == b'_'
                || text.as_bytes()[start - 1] == b'.');
        if !boundary {
            out.push_str(&text[cursor..start + "Swift.".len()]);
            cursor = start + "Swift.".len();
            continue;
        }
        let rest = &text[start..];
        let Some(open_at) = rest.find('(') else {
            break;
        };
        let call_name = &rest[..open_at];
        let is_wrapper = matches!(
            call_name,
            "Swift.release" | "Swift.retain" | "Swift.retainAutoreleasedReturnValue"
        );
        if !is_wrapper {
            out.push_str(&text[cursor..start + "Swift.".len()]);
            cursor = start + "Swift.".len();
            continue;
        }
        let Some(len) = matching_close(&rest[open_at + 1..]) else {
            out.push_str(&text[cursor..start + "Swift.".len()]);
            cursor = start + "Swift.".len();
            continue;
        };
        let close = open_at + 1 + len;
        let arg = rest[open_at + 1..close - 1].trim();
        if arg.is_empty() || !is_simple_chain(arg) {
            out.push_str(&text[cursor..start + "Swift.".len()]);
            cursor = start + "Swift.".len();
            continue;
        }
        out.push_str(&text[cursor..start]);
        out.push_str(arg);
        cursor = start + close;
    }
    out.push_str(&text[cursor..]);
    out
}

/// A printed outlined value-witness operation (`Representation_consume`,
/// `Panel_copy`, ...): a runtime lifetime copy, not Swift source.
fn outlined_operation(name: &str) -> bool {
    let Some((type_name, operation)) = name.rsplit_once('_') else {
        return false;
    };
    matches!(operation, "consume" | "destroy" | "copy" | "initialize")
        && type_name.starts_with(|c: char| c.is_ascii_uppercase())
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

fn is_type_word(word: &str) -> bool {
    matches!(
        word,
        "void"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "bool"
            | "_Bool"
            | "size_t"
            | "ssize_t"
            | "ptrdiff_t"
            | "intptr_t"
            | "uintptr_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "uint128_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "int128_t"
            | "__int128"
            | "BOOL"
            | "NSInteger"
            | "NSUInteger"
            | "id"
            | "SEL"
            | "CGFloat"
    )
}

fn is_qualifier(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "volatile"
            | "restrict"
            | "static"
            | "unsigned"
            | "signed"
            | "struct"
            | "union"
            | "enum"
    )
}

fn is_decl_name(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A synthesized struct name `s_<hex>_<n>`.
fn is_struct_tag(word: &str) -> bool {
    let Some(rest) = word.strip_prefix("s_") else {
        return false;
    };
    let Some((hex, tail)) = rest.split_once('_') else {
        return false;
    };
    !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_digit())
}

/// Rewrite a declaration: `T name = init;`, `T name;`, `T a, b;`,
/// `T *name = ...;`, `struct s_... *name = (struct s_...)x;`.
fn rewrite_declaration(core: &str, indent: &str, facts: &Facts<'_>) -> Option<LineOutcome> {
    for skip in [
        "return", "goto", "if", "while", "for", "else", "do", "switch", "case",
    ] {
        if let Some(rest) = core.strip_prefix(skip)
            && !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        {
            return None;
        }
    }
    let bytes = core.as_bytes();
    let mut index = 0usize;
    let mut type_words: Vec<String> = Vec::new();
    let mut stars = 0usize;
    let mut name_start: Option<usize> = None;
    while index < bytes.len() {
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let b = bytes[index];
        if b == b'*' {
            if name_start.is_some() {
                return None;
            }
            stars += 1;
            index += 1;
            continue;
        }
        if !(b.is_ascii_alphabetic() || b == b'_') {
            return None;
        }
        let start = index;
        while index < bytes.len() && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
        {
            index += 1;
        }
        let word = &core[start..index];
        let type_like = is_type_word(word) || is_qualifier(word) || is_struct_tag(word);
        if type_like && name_start.is_none() {
            type_words.push(word.to_owned());
            continue;
        }
        if type_words.is_empty() {
            return None;
        }
        name_start = Some(start);
        break;
    }
    let name_start = name_start?;
    if type_words.is_empty() {
        return None;
    }
    // The C type as written (without the `struct` keyword for the Swift
    // map; a synthesized struct pointer is `UnsafeMutableRawPointer`).
    let c_base: Vec<&str> = type_words
        .iter()
        .map(String::as_str)
        .filter(|word| !is_struct_tag(word))
        .collect();
    let is_struct = type_words.iter().any(|word| is_struct_tag(word))
        || type_words.iter().any(|word| word == "struct");
    let c_type = if stars > 0 {
        let joined = c_base.join(" ");
        let base = if c_base.is_empty() {
            "void".to_owned()
        } else {
            joined
        };
        format!("{base} {}", "*".repeat(stars))
    } else if is_struct {
        "void".to_owned()
    } else {
        c_base.join(" ")
    };
    let swift_type = if is_struct {
        "UnsafeMutableRawPointer".to_owned()
    } else {
        swift_expr::swift_type(&c_type)
    };
    let rest = &core[name_start..];
    let declarator_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let name = &rest[..declarator_end];
    if !is_decl_name(name) {
        return None;
    }
    let tail = rest[declarator_end..].trim();
    // `T name = expr;`
    if let Some(rhs) = tail.strip_prefix('=')
        && !tail.starts_with("==")
    {
        let rhs = rhs.trim().trim_end_matches(';').trim_end();
        // Two assignments on one line (`a = b = c`): not a declaration
        // this pass rewrites.
        if has_top_level_assign(rhs) {
            return None;
        }
        let mut value = rewrite_expression(rhs, facts);
        // A C integer cast of a pointer value assigned to a pointer-typed
        // binding (`let v234: UnsafeMutableRawPointer = (uint64_t)v206`) is
        // only the emitter's width conversion: the Swift value is the
        // pointer itself.
        if swift_type.starts_with("UnsafeMutable") || swift_type.starts_with("Unsafe") {
            if let Some(inner) = value
                .strip_prefix("(uint64_t)")
                .or_else(|| value.strip_prefix("(uint64_t) "))
                .or_else(|| {
                    value
                        .strip_prefix("UInt64(")
                        .and_then(|rest| rest.strip_suffix(')'))
                })
            {
                let inner = inner.trim();
                if !inner.is_empty() && !inner.contains([' ', '(', ')', '?', ':']) {
                    value = inner.to_owned();
                }
            }
        }
        if value.starts_with("(self.") && value.ends_with(')') {
            let inner = &value[1..value.len() - 1];
            if !inner.contains(['(', ')']) {
                value = inner.to_owned();
            }
        }
        let from_self = value.starts_with("self.");
        let annotated = (is_struct
            || c_type.contains('*')
            || !is_type_word(c_base.first().copied().unwrap_or("")))
            && !from_self;
        let binding = if facts.reassigned.contains(name) {
            "var"
        } else {
            "let"
        };
        let line = if annotated {
            format!("{indent}{binding} {name}: {swift_type} = {value}")
        } else {
            format!("{indent}{binding} {name} = {value}")
        };
        return Some(LineOutcome::Keep(line));
    }
    // `T name;`
    if tail.is_empty() || tail == ";" {
        return Some(LineOutcome::Keep(format!(
            "{indent}var {name}: {swift_type}"
        )));
    }
    // `T a, b, c;`
    if tail.starts_with(',') && !tail.contains('=') {
        let names: Vec<&str> = rest
            .trim_end_matches(';')
            .split(',')
            .map(trim_decl_name)
            .collect();
        if names.len() > 1 && names.iter().all(|name| is_decl_name(name)) {
            let joined = names.join(", ");
            return Some(LineOutcome::Keep(format!(
                "{indent}var {joined}: {swift_type}"
            )));
        }
    }
    None
}

fn trim_decl_name(part: &str) -> &str {
    part.trim()
        .split(['[', ' ', '*'])
        .next()
        .unwrap_or(part.trim())
}

/// Whether `text` has an assignment `=` at top level (not `==`, `!=`,
/// `<=`, `>=`, `+=`, ...).
fn has_top_level_assign(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    for (index, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let before = index.checked_sub(1).and_then(|i| bytes.get(i)).copied();
                let after = bytes.get(index + 1).copied();
                if after != Some(b'=')
                    && !matches!(
                        before,
                        Some(b'!')
                            | Some(b'<')
                            | Some(b'>')
                            | Some(b'=')
                            | Some(b'+')
                            | Some(b'-')
                            | Some(b'*')
                            | Some(b'/')
                            | Some(b'%')
                            | Some(b'&')
                            | Some(b'|')
                            | Some(b'^')
                    )
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

/// Rewrite a C expression (a statement without its `;`, or a right-hand
/// side).
fn rewrite_expression(text: &str, facts: &Facts<'_>) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LINE {
        return trimmed.to_owned();
    }
    let out = strip_emitter_notes(trimmed);
    let out = wrap_float_lane_literals(&out);
    // A residual exact `self + 0self` (a zero offset on the `self` base):
    // the zero offset adds nothing.
    let out = out.replace("self + 0self", "self");
    let out = unwrap_retainers(&out);
    // Empty collection singletons (`(uint64_t)&_swiftEmptyArrayStorage`):
    // the runtime table spells their Swift literals `[]`, `Set()`, `[:]`.
    let out = super::swift_runtime::rewrite_empty_collection_operands(&out);
    let out = rewrite_names_and_fields(&out, facts);
    let out = rewrite_messages(&out, facts);
    let out = swift_expr::swift_expr(&out);
    let out = out.replace("->", ".");
    let out = strip_pointer_casts(&out);
    let out = out.replace("(uint64_t)&", "&").replace("(uint64_t) &", "&");
    let out = deref_pointee(&out);
    let out = simplify_pointee(&out);
    let out = simplify_parenthesized_callees(&out);
    let out = rewrite_compiler_helpers(&out);
    let out = rewrite_float_bits_helpers(&out);
    let out = decode_small_strings(&out, facts);
    let out = collapse_string_bridges(&out);
    let out = collapse_initializer_calls(&out);
    let out = collapse_metadata_casts(&out);
    // A cast split off a generic metatype expression
    // (`UInt64(Array)<Array<...>>.self`): the cast wraps the type name only,
    // the generic arguments belong to the type.
    let out = super::swift_runtime::collapse_generic_metadata_casts(&out);
    // A remaining retain/release wrapper around a value inside an
    // expression (`Self.foo(Swift.retain(v1))`, `Swift.retain(v1)` alone):
    // the pass-through wrappers hide ownership, so the value is shown.
    // `Swift.release` is dropped only around a simple value (the call is
    // implicit); the wrapper itself is stripped.
    let out = unwrap_swift_arc_calls(&out);
    collapse_text(&out)
}

/// `UInt64(Double.self)` → `Double.self`: a cast of a type-metadata
/// reference names the type itself in Swift.
fn collapse_metadata_casts(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find("UInt64(") {
        let start = cursor + offset;
        let open = start + "UInt64(".len();
        let Some(len) = matching_close(&text[open..]) else {
            break;
        };
        let close = open + len;
        let inner = text[open..close - 1].trim();
        if inner.ends_with(".self")
            && inner[..inner.len() - 5]
                .rsplit('.')
                .next()
                .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_uppercase()))
        {
            out.push_str(&text[cursor..start]);
            out.push_str(inner);
            cursor = close;
            continue;
        }
        out.push_str(&text[cursor..open]);
        cursor = open;
    }
    out.push_str(&text[cursor..]);
    out
}

/// `Type.init(...)` → `Type(...)`: Swift initializers are called as the/// `Type.init(...)` → `Type(...)`: Swift initializers are called as the
/// type (`Data(contentsOf: ...)`, `NSMenu()`).
fn collapse_initializer_calls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find(".init(") {
        let at = cursor + offset;
        // The receiver is the qualified type path immediately before.
        let before = &text[cursor..at];
        let start = before
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .map(|i| i + 1)
            .unwrap_or(0);
        let receiver = &before[start..];
        let ty = receiver.rsplit('.').next().unwrap_or(receiver);
        if ty.is_empty() || !ty.starts_with(|c: char| c.is_ascii_uppercase()) {
            out.push_str(&text[cursor..at + ".init".len()]);
            cursor = at + ".init".len();
            continue;
        }
        out.push_str(&text[cursor..at]);
        // Keep the opening parenthesis: the call becomes `Type(...)`.
        out.push('(');
        cursor = at + ".init(".len();
    }
    out.push_str(&text[cursor..]);
    out
}

/// `String.bridgeToObjectiveC("text")` → `"text"`: a String literal passed
/// to Objective-C bridges implicitly, and the bridge call is a runtime
/// detail.
fn collapse_string_bridges(text: &str) -> String {
    const HEADS: [&str; 2] = ["String.bridgeToObjectiveC(", "String._bridgeToObjectiveC("];
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some((start, head)) = HEADS
        .iter()
        .filter_map(|head| {
            text[cursor..]
                .find(head)
                .map(|offset| (cursor + offset, *head))
        })
        .min_by_key(|(start, _)| *start)
    {
        let open = start + head.len();
        let Some(len) = matching_close(&text[open..]) else {
            break;
        };
        let close = open + len;
        let inner = text[open..close - 1].trim();
        if inner.starts_with('"') && inner.ends_with('"') && string_literal(inner).is_some() {
            out.push_str(&text[cursor..start]);
            out.push_str(inner);
            cursor = close;
            continue;
        }
        // Two-argument bridge (`String._bridgeToObjectiveC("text", vFlags)`)
        // whose first argument is the literal: the literal is the whole
        // string, the second argument is a leftover word argument.
        let first = split_args(inner).into_iter().next().unwrap_or_default();
        let first = first.trim();
        if first.starts_with('"') && first.ends_with('"') && string_literal(first).is_some() {
            out.push_str(&text[cursor..start]);
            out.push_str(first);
            cursor = close;
            continue;
        }
        out.push_str(&text[cursor..open]);
        cursor = open;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Whether `literal` is a 64-bit hex integer literal (`0x` + up to 16 hex
/// digits, no suffix).
fn is_hex_u64_literal(text: &str) -> bool {
    let text = text.trim();
    let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) else {
        return false;
    };
    !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Wrap a raw 64-bit constant in `Double(bitPattern: 0x...)` when the
/// emitted call marks the argument's floating-point lane (`/*xmm0*/ 0x3ff0...`,
/// `/*d0*/ 0x3ff0...`): the lane comment is the emitter's evidence that
/// the bits are a floating-point value, and `swift_expr` then prints the
/// finite bit pattern as a decimal literal.
///
/// A conditional value in a floating-point lane (`cond ? 0x... : 0x...`)
/// has both branches wrapped for the same reason.
fn wrap_float_lane_literals(text: &str) -> String {
    if text.len() > MAX_LINE || !text.contains("/*") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        let Some(close) = rest[start + 2..].find("*/") else {
            break;
        };
        let comment = &rest[start..start + 2 + close + 2];
        let inner = rest[start + 2..start + 2 + close].trim();
        out.push_str(&rest[..start]);
        rest = &rest[start + comment.len()..];
        if !is_double_lane(inner) {
            out.push_str(comment);
            continue;
        }
        // The lane comment applies to the argument that follows it up to
        // the next top-level comma or closing parenthesis.
        let end = lane_operand_end(rest);
        let operand = &rest[..end];
        let wrapped = if has_double_bit_pattern(operand) {
            wrap_float_ternary(operand)
        } else {
            None
        };
        match wrapped {
            Some(wrapped) => {
                // The lane label is an emitter annotation; a Swift
                // floating literal needs no label. The space between a
                // named lane label (`xmm1=/*double*/ 0x...`) and its
                // value was only the comment separator: keep the label
                // tight (`xmm1=0.28`), as the sibling lane values are.
                if out.trim_end().ends_with('=') {
                    out.push_str(wrapped.trim_start());
                } else {
                    out.push_str(&wrapped);
                }
            }
            None => {
                out.push_str(comment);
                out.push_str(operand);
            }
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The byte length of the argument starting at `text[0]` up to its
/// top-level comma or closing bracket (not including it).
fn lane_operand_end(text: &str) -> usize {
    let mut depth = 0i32;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                if depth == 0 {
                    return index;
                }
                depth -= 1;
            }
            ',' if depth == 0 => return index,
            _ => {}
        }
    }
    text.len()
}

/// Whether every line but the definition that names `name` uses it only as
/// the operand of a double lane (`/*xmm0*/ v4`), ignoring a declaration
/// without an initializer (`var v4: UInt128`). A non-lane use keeps the
/// local's original integer bit-pattern spelling.
fn mentioned_only_as_lane(lines: &[SourceLine], name: &str, definition: usize) -> bool {
    for (index, line) in lines.iter().enumerate() {
        if index == definition || !contains_word(&line.text, name) {
            continue;
        }
        let trimmed = line.text.trim();
        if split_top_level_assign(trimmed).is_none()
            && (trimmed.starts_with("var ") || trimmed.starts_with("let "))
        {
            // The local's own declaration.
            continue;
        }
        let mut remaining = String::new();
        let mut rest = line.text.as_str();
        while let Some(start) = rest.find("/*") {
            let Some(close) = rest[start + 2..].find("*/") else {
                break;
            };
            let comment_end = start + 2 + close + 2;
            let inner = rest[start + 2..start + 2 + close].trim();
            let after = &rest[comment_end..];
            remaining.push_str(&rest[..start]);
            if is_double_lane(inner) {
                let end = lane_operand_end(after);
                if after[..end].trim() == name {
                    rest = &after[end..];
                    continue;
                }
            }
            remaining.push_str(&rest[start..comment_end]);
            rest = after;
        }
        remaining.push_str(rest);
        if contains_word(&remaining, name) {
            return false;
        }
    }
    true
}

/// Wrap a floating-point local whose value is passed in a double-lane
/// argument. The lane label is printed on the use (`call(/*xmm0*/ v4)`),
/// while the value comes from an earlier assignment the emitter prints
/// without a label (`v4 = cond ? 0x3ff1... : 0x3ff0...`). When the local is
/// defined exactly once by a 64-bit binary floating-point bit pattern (a
/// literal or a ternary whose branches are both patterns), the
/// definition's branches are wrapped in `Double(bitPattern: ...)` — printed
/// as decimal literals by `swift_expr` — a `UInt128` declaration of the
/// local becomes `Double`, and the lane label on the use is dropped: the
/// value is a Swift floating literal, not a raw register.
fn wrap_float_lane_locals(lines: &mut Vec<SourceLine>, origins: &mut OriginTable) {
    // Locals passed as the operand of a double lane (`/*xmm0*/ v4`).
    let mut lane_names: BTreeSet<String> = BTreeSet::new();
    for line in lines.iter() {
        let mut rest = line.text.as_str();
        while let Some(start) = rest.find("/*") {
            let Some(close) = rest[start + 2..].find("*/") else {
                break;
            };
            let inner = rest[start + 2..start + 2 + close].trim();
            let after = &rest[start + 2 + close + 2..];
            if is_double_lane(inner) {
                let end = lane_operand_end(after);
                let operand = after[..end].trim();
                if is_decl_name(operand) {
                    lane_names.insert(operand.to_owned());
                }
            }
            rest = after;
        }
    }
    if lane_names.is_empty() {
        return;
    }
    // Definitions of those locals: `name = rhs`, `let name = rhs`, `var name = rhs`.
    let mut definitions: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.text.trim();
        let Some((lhs, rhs)) = split_top_level_assign(trimmed) else {
            continue;
        };
        let lhs = lhs.trim();
        let name = if lane_names.contains(lhs) {
            lhs
        } else if let Some(rest) = lhs
            .strip_prefix("let ")
            .or_else(|| lhs.strip_prefix("var "))
        {
            let rest = rest.trim();
            if lane_names.contains(rest) {
                rest
            } else {
                continue;
            }
        } else {
            continue;
        };
        if !is_decl_name(name) {
            continue;
        }
        definitions
            .entry(name.to_owned())
            .or_default()
            .push((index, rhs.trim().to_owned()));
    }
    let mut wrapped_names: BTreeSet<String> = BTreeSet::new();
    for (name, defs) in &definitions {
        let [(index, rhs)] = defs.as_slice() else {
            continue;
        };
        if !has_double_bit_pattern(rhs) || !mentioned_only_as_lane(lines, name, *index) {
            continue;
        }
        let Some(wrapped) = wrap_float_ternary(rhs) else {
            continue;
        };
        let converted = super::swift_expr::swift_expr(&wrapped);
        if converted.is_empty() {
            continue;
        }
        let old = lines[*index].clone();
        let trimmed = old.text.trim();
        let lhs = split_top_level_assign(trimmed)
            .map(|(lhs, _)| lhs.trim())
            .unwrap_or(name.as_str());
        let indent = &old.text[..old.text.len() - old.text.trim_start().len()];
        let new_text = format!("{indent}{lhs} = {converted}");
        let mut rebuilt = build_line(&old, &new_text, origins);
        let union = fold(origins, &line_origins(&old));
        if union != 0 {
            rebuilt.tokens.push(empty_token(union));
        }
        lines[*index] = rebuilt;
        wrapped_names.insert(name.clone());
    }
    if wrapped_names.is_empty() {
        return;
    }
    // The local now holds a Swift floating literal: its marked `UInt128`
    // declaration (the raw XMM register width) is `Double`.
    for index in 0..lines.len() {
        let replacement = {
            let trimmed = lines[index].text.trim();
            trimmed
                .strip_prefix("var ")
                .map(|rest| ("var", rest))
                .or_else(|| trimmed.strip_prefix("let ").map(|rest| ("let", rest)))
                .and_then(|(keyword, rest)| {
                    let (name, ty) = rest.split_once(':')?;
                    let name = name.trim();
                    (wrapped_names.contains(name) && ty.trim() == "UInt128")
                        .then(|| (keyword, name.to_owned()))
                })
        };
        let Some((keyword, name)) = replacement else {
            continue;
        };
        let old = lines[index].clone();
        let indent = &old.text[..old.text.len() - old.text.trim_start().len()];
        let new_text = format!("{indent}{keyword} {name}: Double");
        let mut rebuilt = build_line(&old, &new_text, origins);
        let union = fold(origins, &line_origins(&old));
        if union != 0 {
            rebuilt.tokens.push(empty_token(union));
        }
        lines[index] = rebuilt;
    }
    // Drop the lane label on the use: the operand is a typed literal now.
    for index in 0..lines.len() {
        let old = lines[index].clone();
        let text = old.text.as_str();
        if !text.contains("/*") {
            continue;
        }
        let mut new_text = String::with_capacity(text.len());
        let mut rest = text;
        let mut changed = false;
        while let Some(start) = rest.find("/*") {
            let Some(close) = rest[start + 2..].find("*/") else {
                break;
            };
            let comment_end = start + 2 + close + 2;
            let inner = rest[start + 2..start + 2 + close].trim();
            let after = &rest[comment_end..];
            if is_double_lane(inner) {
                let end = lane_operand_end(after);
                if wrapped_names.contains(after[..end].trim()) {
                    new_text.push_str(&rest[..start]);
                    rest = after.trim_start();
                    changed = true;
                    continue;
                }
            }
            new_text.push_str(&rest[..comment_end]);
            rest = after;
        }
        new_text.push_str(rest);
        if !changed {
            continue;
        }
        let mut rebuilt = build_line(&old, &new_text, origins);
        let union = fold(origins, &line_origins(&old));
        if union != 0 {
            rebuilt.tokens.push(empty_token(union));
        }
        lines[index] = rebuilt;
    }
}

/// Whether the emitter's lane label names a 64-bit double lane: the
/// `double` scalar width, the x86-64 `xmm0`..`xmm15` argument registers,
/// the AArch64 `v0`..`v31` argument registers and `d0`..`d31` (64-bit
/// lane spellings). A 32-bit float lane (`float`, `s0`..`s31`) is not a
/// double and is left as printed.
fn is_double_lane(name: &str) -> bool {
    let digits = |rest: &str, width: usize| {
        !rest.is_empty()
            && rest.len() <= width
            && rest.bytes().all(|b| b.is_ascii_digit())
            && rest.parse::<u32>().is_ok_and(|n| n < 32)
    };
    if name == "double" {
        return true;
    }
    if let Some(rest) = name.strip_prefix("xmm") {
        return digits(rest, 2);
    }
    if let Some(rest) = name.strip_prefix('v') {
        return digits(rest, 2);
    }
    if let Some(rest) = name.strip_prefix('d') {
        return digits(rest, 2);
    }
    false
}

/// Wrap the hex branches of a conditional floating-point operand: every
/// top-level `?`/`:` branch that is a bare `0x...` literal becomes
/// `Double(bitPattern: 0x...)`. A non-conditional operand with a leading
/// hex literal is wrapped whole. Anything else is returned unchanged.
/// The inner expression of a C integer cast of a 64-bit value
/// (`UInt64(x)`, `uint64_t(x)`, `(uint64_t)x`): the cast keeps the bits, so a
/// double bit pattern or conditional inside is the same value.
fn strip_integer_cast(text: &str) -> Option<&str> {
    let text = text.trim();
    let inner = text
        .strip_prefix("UInt64(")
        .or_else(|| text.strip_prefix("uint64_t("))
        .and_then(|rest| rest.strip_suffix(')'));
    if let Some(inner) = inner {
        return Some(inner.trim());
    }
    for cast in ["(uint64_t)", "((uint64_t)", "(unsigned long long)"] {
        if let Some(rest) = text.strip_prefix(cast) {
            let rest = rest.trim();
            if cast.starts_with("((") {
                return rest.strip_suffix(')').map(str::trim);
            }
            return Some(rest);
        }
    }
    None
}

fn wrap_float_ternary(operand: &str) -> Option<String> {
    let trimmed = operand.trim();
    let leading = operand.len() - operand.trim_start().len();
    let prefix = &operand[..leading];
    let (trimmed, trailing) = trimmed.split_at(trimmed.trim_end().len());
    // A parenthesised expression (`(cond ? 0x... : 0x...)`) is the same
    // value: unwrap it so the conditional's branches are found.
    if trimmed.starts_with('(') && matching_close(&trimmed[1..]) == Some(trimmed.len() - 1) {
        let inner = &trimmed[1..trimmed.len() - 1];
        let wrapped = wrap_float_ternary(inner)?;
        // A conditional's own syntax groups it; the cast's outer
        // parentheses were only C's.
        if wrapped.contains(" ? ") && wrapped.contains(" : ") && !wrapped.starts_with('(') {
            return Some(format!("{prefix}{wrapped}{trailing}"));
        }
        return Some(format!("{prefix}({wrapped}){trailing}"));
    }
    if let Some(inner) = strip_integer_cast(trimmed) {
        let wrapped = wrap_float_ternary(inner)?;
        return Some(format!("{prefix}{wrapped}{trailing}"));
    }
    if is_hex_u64_literal(trimmed) {
        return Some(format!("{prefix}Double(bitPattern: {trimmed}){trailing}"));
    }
    // Find the top-level `?` and `:` of a conditional.
    let bytes = trimmed.as_bytes();
    let mut depth = 0i32;
    let mut question = None;
    let mut colon = None;
    for (index, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'?' if depth == 0 && question.is_none() => question = Some(index),
            b':' if depth == 0 && question.is_some() && colon.is_none() => colon = Some(index),
            _ => {}
        }
    }
    let (question, colon) = (question?, colon?);
    let head = &trimmed[..question];
    let then_branch = trimmed[question + 1..colon].trim();
    let else_branch = trimmed[colon + 1..].trim();
    let then_wrapped = wrap_float_branch(then_branch)?;
    let else_wrapped = wrap_float_branch(else_branch)?;
    Some(format!(
        "{prefix}{head}? {then_wrapped} : {else_wrapped}{trailing}"
    ))
}

/// Whether the lane-marked operand carries a 64-bit double bit pattern: a
/// hex literal of more than eight hex digits (`0x3ff0000000000000`), also
/// on both branches of a conditional (`cond ? 0x... : 0x...`). A 32-bit
/// `Float` pattern (eight digits or fewer) is not a double and stays as
/// printed.
fn has_double_bit_pattern(operand: &str) -> bool {
    let trimmed = operand.trim();
    if is_hex_u64_literal(trimmed) {
        return is_double_bit_pattern(trimmed);
    }
    // A parenthesised expression is the same value.
    if trimmed.starts_with('(') && matching_close(&trimmed[1..]) == Some(trimmed.len() - 1) {
        return has_double_bit_pattern(&trimmed[1..trimmed.len() - 1]);
    }
    // A narrow C integer cast of a bit pattern (`UInt64(cond ? 0x... : 0x...)`,
    // `(uint64_t)0x...`): the value is the same 64 bits.
    if let Some(inner) = strip_integer_cast(trimmed) {
        return has_double_bit_pattern(inner);
    }
    let bytes = trimmed.as_bytes();
    let mut depth = 0i32;
    let mut question = None;
    let mut colon = None;
    for (index, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'?' if depth == 0 && question.is_none() => question = Some(index),
            b':' if depth == 0 && question.is_some() && colon.is_none() => colon = Some(index),
            _ => {}
        }
    }
    let (Some(question), Some(colon)) = (question, colon) else {
        return false;
    };
    is_double_bit_pattern(trimmed[question + 1..colon].trim())
        && is_double_bit_pattern(trimmed[colon + 1..].trim())
}

/// A conditional branch as a floating-point literal when it is a bare
/// 64-bit hex constant (`0x...`), else `None`.
fn wrap_float_branch(branch: &str) -> Option<String> {
    is_hex_u64_literal(branch).then(|| format!("Double(bitPattern: {branch})"))
}

/// Whether `literal` is a hex pattern of the 64-bit double width: more
/// than eight hex digits (a 32-bit `Float` pattern has at most eight).
fn is_double_bit_pattern(literal: &str) -> bool {
    let Some(hex) = literal
        .trim()
        .strip_prefix("0x")
        .or_else(|| literal.trim().strip_prefix("0X"))
    else {
        return false;
    };
    hex.len() > 8 && is_hex_u64_literal(literal)
}

/// Remove C pointer-type casts `(struct s_1_2 *)` and `(uint64_t *)`: the
/// Swift declarations already carry the pointer type or the field
/// layout, and a cast on a raw address has no Swift syntax.
fn strip_pointer_casts(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'(' {
            if let Some(end) = pointer_cast_end(text, index) {
                index = end;
                continue;
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// The byte just past `(...)` when `text[open..]` is a parenthesised C
/// pointer type (`(struct s_1_2 *)`, `(uint64_t *)`, `(const char *)`).
fn pointer_cast_end(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    // The matching `)` of the `(` at `open` (nested parentheses are part
    // of a function-pointer cast `(uint64_t (*)())`).
    let mut depth = 0i32;
    let mut close = None;
    for (index, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let inner = text[open + 1..close].trim();
    if inner.is_empty() || inner.len() > 80 || !inner.contains('*') {
        return None;
    }
    // A function-pointer cast `(uint64_t (*)(int))`: only the return type
    // up to `(*` is checked.
    if let Some(pointer_at) = inner.find("(*") {
        let returns = inner[..pointer_at].trim();
        if !returns.is_empty()
            && returns
                .split_whitespace()
                .all(|word| is_type_word(word) || is_qualifier(word) || is_struct_tag(word))
        {
            let next = bytes.get(close + 1).copied()?;
            if next.is_ascii_alphanumeric()
                || matches!(next, b'(' | b'*' | b'&' | b'"' | b'_' | b'$')
            {
                return Some(close + 1);
            }
        }
        return None;
    }
    let mut saw_type = false;
    for word in inner.split(|c: char| c.is_whitespace() || c == '*') {
        if word.is_empty() {
            continue;
        }
        let type_word = is_type_word(word) || is_qualifier(word) || is_struct_tag(word);
        if !type_word {
            return None;
        }
        saw_type = true;
    }
    // A cast is followed by an operand: an identifier, `(`, `*`, `&`, a
    // literal or a unary operator.
    let next = bytes.get(close + 1).copied()?;
    if !(next.is_ascii_alphanumeric() || matches!(next, b'(' | b'*' | b'&' | b'"' | b'_' | b'$')) {
        return None;
    }
    let _ = saw_type;
    Some(close + 1)
}

/// C dereference `*name` (unary position) in Swift spelling: `name.pointee`.
/// A `*` after an operand is multiplication and stays.
fn deref_pointee(text: &str) -> String {
    if !text.contains('*') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 8);
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if b == b'*' {
            let previous = out.trim_end().as_bytes().last().copied();
            let unary = match previous {
                None => true,
                Some(p) => {
                    matches!(
                        p,
                        b'(' | b'['
                            | b'{'
                            | b'='
                            | b','
                            | b';'
                            | b'+'
                            | b'-'
                            | b'!'
                            | b'<'
                            | b'>'
                            | b'&'
                            | b'|'
                            | b'?'
                            | b':'
                    ) || out.trim_end().ends_with("return")
                }
            };
            if unary {
                let mut look = index + 1;
                while look < bytes.len() && bytes[look] == b' ' {
                    look += 1;
                }
                if bytes.get(look) == Some(&b'&') {
                    // `*&name` is `name`.
                    index = look + 1;
                    continue;
                }
                if bytes.get(look) == Some(&b'(') {
                    // `*(expr)` is `(expr).pointee`.
                    let mut depth = 0i32;
                    let mut end = look;
                    while end < bytes.len() {
                        match bytes[end] {
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        end += 1;
                    }
                    if end < bytes.len() {
                        out.push_str(&text[look..=end]);
                        out.push_str(".pointee");
                        index = end + 1;
                        continue;
                    }
                }
                if bytes
                    .get(look)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                {
                    let mut end = look;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    // Only a plain pointer variable dereference: what
                    // follows `*name` must be an operator, a closer or
                    // the end (not a call or a subscript).
                    let after = bytes.get(end).copied().unwrap_or(b' ');
                    if !(after.is_ascii_alphanumeric()
                        || matches!(after, b'(' | b'[' | b'.' | b'_' | b'$'))
                    {
                        out.push_str(&text[look..end]);
                        out.push_str(".pointee");
                        index = end;
                        continue;
                    }
                }
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// Collapse the parenthesised address forms C lowering leaves around a
/// `.pointee`: `(&X).pointee` → `X` (the value of the variable at X),
/// `((uint64_t)&X).pointee` / `((uint64_t*)&X).pointee` → `X`, and
/// `(X).pointee` / `(((X))).pointee` → `X.pointee` for a simple identifier
/// or qualified chain. A computed expression keeps its parentheses.
fn simplify_pointee(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if text[index..].starts_with(".pointee") {
            // `self.field.pointee` is the field itself: the offset or r13 +
            // offset load already dereferences the object.
            if let Some(start) = out.rfind("self.") {
                let tail = &out[start..];
                if tail.starts_with("self.")
                    && tail[5..]
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && tail.len() > 5
                {
                    index += ".pointee".len();
                    continue;
                }
            }
            if let Some((start, replacement)) = simplify_operand_before(&out) {
                out.truncate(start);
                out.push_str(&replacement);
                index += ".pointee".len();
                continue;
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    strip_self_pointee(&out)
}

/// Drop the redundant parentheses around a simple callee chain:
/// `(v6.field_68)(v7, v5)` → `v6.field_68(v7, v5)`, `(v6)(v8)` → `v6(v8)`.
/// Only a lowercase/`_`-started identifier chain (optionally dotted, no
/// operators) immediately followed by a call's `(` is matched: a cast-like
/// `(Type)(...)` (uppercase) and an arithmetic callee
/// `((rsp - 0x80).pointee + 8).pointee(...)` keep their parentheses.
fn simplify_parenthesized_callees(text: &str) -> String {
    if text.len() > MAX_LINE {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'(' {
            let open = index + 1;
            if let Some(len) = matching_close(&text[open..]) {
                let close = open + len;
                let inner = &text[open..close - 1];
                if text[close..].starts_with('(')
                    && is_simple_chain(inner)
                    && inner.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                {
                    out.push_str(inner);
                    index = close;
                    continue;
                }
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// `self.<field>.pointee` → `self.<field>`: the field load already reads
/// the stored value.
fn strip_self_pointee(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find(".pointee") {
        let at = cursor + offset;
        let before = &text[..at];
        let start = before
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .map(|i| i + 1)
            .unwrap_or(0);
        let chain = &before[start..];
        let simple = chain.starts_with("self.")
            && chain[5..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && chain.len() > 5;
        if simple {
            out.push_str(&text[cursor..at]);
            cursor = at + ".pointee".len();
            continue;
        }
        out.push_str(&text[cursor..at + 1]);
        cursor = at + 1;
    }
    out.push_str(&text[cursor..]);
    out
}

/// The start offset of a simple identifier or dotted identifier chain
/// ending at `end` in `text`, when the bytes there are identifier text.
fn identifier_chain_start(text: &str, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut start = end;
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric()
            || matches!(bytes[start - 1], b'_' | b'.' | b'$'))
    {
        start -= 1;
    }
    (start < end
        && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_' || bytes[start] == b'$')
        && !text[start..end].ends_with('.'))
    .then_some(start)
}

fn is_simple_chain(text: &str) -> bool {
    let text = text.trim();
    let Some(start) = identifier_chain_start(text, text.len()) else {
        return false;
    };
    start == 0
}

/// The index of the `(` matching the `)` at `close` in `text`.
fn matching_open(text: &str, close: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(close) != Some(&b')') {
        return None;
    }
    let mut depth = 0i32;
    let mut index = close;
    loop {
        match bytes[index] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        if index == 0 {
            return None;
        }
        index -= 1;
    }
}

/// Whether `text` is empty or only casts, parentheses, `*` and type
/// words (`(uint64_t)`, `(uint64_t *)`, `(struct s_1_2 *)`, `*`).
fn only_cast_prefix(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return true;
    }
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || matches!(b, b'(' | b')' | b'*') {
            i += 1;
            continue;
        }
        if !(b.is_ascii_alphabetic() || b == b'_') {
            return false;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        let word = &text[start..i];
        if !(is_type_word(word) || is_qualifier(word) || is_struct_tag(word)) {
            return false;
        }
    }
    true
}

/// If the text before a `.pointee` ends in a parenthesised operand, the
/// start of that operand and its Swift replacement (`.pointee` consumed
/// for the address forms, kept for the plain parenthesised chain).
fn simplify_operand_before(prefix: &str) -> Option<(usize, String)> {
    let trimmed = prefix.trim_end();
    if trimmed.is_empty() || !trimmed.ends_with(')') {
        return None;
    }
    let close = trimmed.len() - 1;
    let open = matching_open(trimmed, close)?;
    let raw = &trimmed[open..=close];
    let mut content = raw[1..raw.len() - 1].trim();
    // Strip redundant full outer parentheses around the operand.
    while content.starts_with('(')
        && content.ends_with(')')
        && matching_open(content, content.len() - 1) == Some(0)
    {
        let inside = content[1..content.len() - 1].trim();
        if inside.is_empty() {
            break;
        }
        content = inside;
    }
    // Address form: `&X`, optionally behind casts or a dereference star
    // (`(uint64_t)&X`, `(uint64_t*)&X`, `*((uint64_t*)&X)`).
    if let Some(amp) = content.rfind('&') {
        let after = content[amp + 1..].trim();
        let before = content[..amp].trim();
        let before = before.strip_prefix('*').map(str::trim).unwrap_or(before);
        if is_simple_chain(after) && only_cast_prefix(before) {
            return Some((open, after.to_owned()));
        }
    }
    // A parenthesised simple identifier chain: drop the redundant
    // parentheses. A capitalized or `_`-prefixed name is a global, type or
    // constant the address spelling referred to (`(((NSApp)).pointee)` →
    // `NSApp`); a lowercase local keeps its dereference (`v59.pointee`).
    if is_simple_chain(content) {
        if content.starts_with(|c: char| c.is_ascii_uppercase() || c == '_') {
            return Some((open, content.to_owned()));
        }
        return Some((open, format!("{content}.pointee")));
    }
    None
}

/// Remove the retain/release wrappers that only hold a value for ARC
/// (`objc_retainAutoreleasedReturnValue(x)` → `x`, `objc_retain(x)` → `x`,
/// `swift_retain(x)` → `x`): in Swift source the value is the argument.
///
/// A wrapper is stripped only when it covers the whole expression it
/// starts: its `(` closes at the end of the text (or of the right-hand
/// side of a simple `lhs = ...` assignment), whatever nested parentheses or
/// commas the inner value carries
/// (`objc_retainAutoreleasedReturnValue(objc_msgSend(a, b))` →
/// `objc_msgSend(a, b)`). A wrapper inside a larger expression
/// (`objc_retain(x) + y`) stays. The Mach-O spelling with a leading
/// underscore (`_objc_retainAutoreleasedReturnValue`) is accepted too.
fn unwrap_retainers(text: &str) -> String {
    if text.len() > MAX_LINE {
        return text.trim().to_owned();
    }
    let mut out = text.trim().to_owned();
    for _ in 0..8 {
        if let Some(inner) = whole_retainer_argument(&out) {
            out = inner;
            continue;
        }
        // `lhs = wrapper(...)`: the wrapper covers the whole right-hand
        // side; the assignment itself stays.
        if let Some((lhs, rhs)) = split_top_level_assign(&out)
            && let Some(inner) = whole_retainer_argument(rhs.trim_start())
        {
            out = format!("{} = {}", lhs.trim_end(), inner);
            continue;
        }
        break;
    }
    out
}

/// The argument of a retain/release pass-through wrapper that spans all of
/// `text` (`objc_retainAutoreleasedReturnValue(x)` → `Some("x")`), or
/// `None`. The wrapper's opening `(` must close at the end of `text`, so
/// nested parentheses and commas inside the value are preserved.
fn whole_retainer_argument(text: &str) -> Option<String> {
    const WRAPPERS: [&str; 12] = [
        "objc_retainAutoreleasedReturnValue",
        "_objc_retainAutoreleasedReturnValue",
        "objc_claimAutoreleasedReturnValue",
        "_objc_claimAutoreleasedReturnValue",
        "objc_unsafeClaimAutoreleasedReturnValue",
        "_objc_unsafeClaimAutoreleasedReturnValue",
        "objc_autoreleaseReturnValue",
        "_objc_autoreleaseReturnValue",
        "objc_retain",
        "_objc_retain",
        "swift_retain",
        "_swift_retain",
    ];
    for wrapper in WRAPPERS {
        let Some(rest) = text.strip_prefix(wrapper) else {
            continue;
        };
        let Some(inner) = rest.strip_prefix('(') else {
            continue;
        };
        if matching_close(inner) != Some(inner.len()) {
            continue;
        }
        let arg = inner[..inner.len() - 1].trim();
        if !arg.is_empty() {
            return Some(arg.to_owned());
        }
    }
    None
}

/// Split `lhs = rhs` at the first top-level single `=` (`==`, `!=`, `<=`,
/// `>=`, compound assignments and `=` inside parentheses or brackets do not
/// count). `None` when the text has no such assignment.
fn split_top_level_assign(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    for (index, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let before = index.checked_sub(1).and_then(|i| bytes.get(i)).copied();
                let after = bytes.get(index + 1).copied();
                let compound = matches!(
                    before,
                    Some(b'!')
                        | Some(b'<')
                        | Some(b'>')
                        | Some(b'=')
                        | Some(b'+')
                        | Some(b'-')
                        | Some(b'*')
                        | Some(b'/')
                        | Some(b'%')
                        | Some(b'&')
                        | Some(b'|')
                        | Some(b'^')
                );
                if after != Some(b'=') && !compound {
                    return Some((&text[..index], &text[index + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// Remove the emitter's annotation comments (`/* arguments inferred */`,
/// `/* unknown arguments */`, `/* receiver ... */`, `/* objc: ... */`,
/// `/* tail call */`, `/* ... argument count unknown */`), keeping other
/// comments.
fn strip_emitter_notes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        let Some(close) = rest[start + 2..].find("*/") else {
            break;
        };
        let comment = &rest[start + 2..start + 2 + close];
        let inner = comment.trim();
        let keep = !(inner.contains("arguments inferred")
            || inner.contains("unknown arguments")
            || inner.contains("receiver")
            || inner.contains("argument count unknown")
            || inner.contains("objc:")
            || inner.contains("tail call")
            || inner.starts_with("0x"));
        out.push_str(&rest[..start]);
        if keep {
            out.push_str("/*");
            out.push_str(comment);
            out.push_str("*/");
        }
        rest = &rest[start + 2 + close + 2..];
    }
    out.push_str(rest);
    out
}

/// A token pass over the expression: field-offset symbols become
/// `self.<field>` (the function's own class) or `offset_<field>`, and
/// printed call names become Swift spellings.
fn rewrite_names_and_fields(text: &str, facts: &Facts<'_>) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        // A letter after a digit is part of a numeric literal (`0x20`
        // must not be read as a token starting at `x`); a token cannot
        // start there.
        let digit_guard = index == 0 || !bytes[index - 1].is_ascii_digit();
        if (b.is_ascii_alphabetic() || b == b'_' || b == b'$') && digit_guard {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'$')
            {
                index += 1;
            }
            let name = &text[start..index];
            if let Some(swift) = facts.param_names.get(name) {
                out.push_str(swift);
                continue;
            }
            if name.starts_with("direct_field_offset_for_") {
                if let Some(field) = field_of_printed(name) {
                    strip_offset_load(&mut out);
                    strip_self_spill_prefix(&mut out, &facts.self_spills, &facts.self_copies);
                    if facts
                        .entry
                        .owns(&field.owner_run, field.module.as_deref(), field.generic)
                    {
                        // `self[offset]` — an indexed field offset of the
                        // function's own class: the base is `self`, and the
                        // access is `self.field`.
                        let trimmed_len = out.trim_end().len();
                        let mut consumed_bracket = false;
                        if out[..trimmed_len].ends_with('[') {
                            let open = trimmed_len - 1;
                            let before = out[..open].trim_end();
                            if let Some(base_start) = self_base_start(before, facts) {
                                out.truncate(base_start);
                                let mut after = index;
                                while after < bytes.len() && bytes[after] == b' ' {
                                    after += 1;
                                }
                                if bytes.get(after) == Some(&b']') {
                                    index = after + 1;
                                }
                                consumed_bracket = true;
                            }
                        }
                        let _ = consumed_bracket;
                        out.push_str(&format!("self.{}", field.field));
                    } else {
                        out.push_str(&format!("offset_{}", field.field));
                    }
                    continue;
                }
            }
            let member_position = out.ends_with('.') || out.ends_with("->");
            let mut look = index;
            while look < bytes.len() && bytes[look] == b' ' {
                look += 1;
            }
            let called = !member_position && bytes.get(look) == Some(&b'(');
            if called {
                // A whole call whose spelling needs its arguments (labels,
                // metadata accessor's numeric argument, a runtime table
                // entry).
                if let Some(len) = matching_close(&text[look + 1..]) {
                    let open = look + 1;
                    let close = open + len;
                    if let Some(rendered) = spell_call(name, &text[open..close - 1], facts) {
                        out.push_str(&rendered);
                        index = close;
                        continue;
                    }
                }
            }
            if let Some(swift) = spell_name(name, called, facts) {
                if swift.ends_with(".self") && out.ends_with('&') {
                    // `&g_<metadata>`: the metadata reference is the type.
                    out.pop();
                }
                out.push_str(&swift);
                continue;
            }
            if let Some(spelled) = resolve_global(name, facts, 0) {
                if spelled.ends_with(".self") && out.ends_with('&') {
                    out.pop();
                }
                out.push_str(&spelled);
                continue;
            }
            if let Some(spelled) = mangled_value_spelling(name) {
                out.push_str(&spelled);
                continue;
            }
            out.push_str(name);
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    remove_self_register_prefix(&out, facts)
}

/// A call whose rendering needs its argument list: a metadata accessor's
/// numeric argument is not shown (`type_metadata_accessor_for_X(0)` →
/// `X.self`), a descriptive Swift callable takes the argument labels its
/// printed columns name (`HotKeyManager.register(keyCode:..., ...)`), and
/// the runtime table supplies the call names local tables do not know.
/// Returns `None` when the name alone is the whole rewrite (the argument
/// text stays in place and keeps being processed).
fn spell_call(name: &str, args_text: &str, facts: &Facts<'_>) -> Option<String> {
    let args: Vec<String> = split_args(args_text);
    if is_instantiate_concrete_type_name(name, facts) {
        let rewritten = mangled_name_call_arguments(&args, facts).unwrap_or_else(|| {
            args.iter()
                .map(|arg| rewrite_names_and_fields(arg, facts))
                .collect()
        });
        return Some(format!(
            "Swift.instantiateConcreteTypeFromMangledName({})",
            rewritten.join(", ")
        ));
    }
    // Objective-C runtime calls on a class: the class object is the Swift
    // metatype (`NSMenu.self`), allocation `Class()`, `+new`
    // `Class.init()`; a class reference global printed with its class name
    // comment (`g_100053318 /* NSMenu */`) is that metatype.
    if matches!(
        name,
        "objc_alloc" | "objc_allocWithZone" | "objc_opt_new" | "objc_opt_self" | "objc_opt_class"
    ) && args.len() == 1
    {
        let class = class_reference_name(&args[0])?;
        return Some(match name {
            "objc_opt_self" | "objc_opt_class" => format!("{class}.self"),
            "objc_opt_new" => format!("{class}.init()"),
            _ => format!("{class}()"),
        });
    }
    if let Some((short, merged)) = metadata_accessor_short(name) {
        let rewritten: Vec<String> = args
            .iter()
            .map(|arg| {
                metadata_cache_argument_short(arg)
                    .unwrap_or_else(|| rewrite_names_and_fields(arg, facts))
            })
            .collect();
        if !merged {
            if rewritten.len() == 1 && rewritten[0].trim() == "0" {
                return Some(format!("{short}.self"));
            }
            return Some(format!("{short}.self({})", rewritten.join(", ")));
        }
        // A merged accessor's fixed arguments are the accessor's own
        // identity (the type metadata request, the lazy cache variable of a
        // type's metadata and the context/descriptor address): they are
        // dropped and only a dynamic argument is shown.
        let rest: Vec<&str> = rewritten
            .iter()
            .map(String::as_str)
            .filter(|arg| !is_metadata_accessor_fixed(arg))
            .collect();
        if rest.is_empty() {
            return Some(format!("{short}.self"));
        }
        return Some(format!("{short}.self({})", rest.join(", ")));
    }
    let rewritten: Vec<String> = args
        .iter()
        .map(|arg| rewrite_names_and_fields(arg, facts))
        .collect();
    // Names the local tables already spell as a plain callee keep their
    // arguments untouched for the rest of the line pass — unless the
    // runtime table gives a witness-table/accessor spelling, which is the
    // better name for a mangled runtime callee.
    let descriptive = descriptive_call(name, &rewritten, facts);
    if plain_spell(name, true, facts, 0).is_some() || readable_call(name, facts).is_some() {
        // A descriptive call whose printed columns state labels is the
        // richer spelling; otherwise the runtime table (or the callee's
        // raw mangling) may name it.
        if descriptive.is_none() {
            if let Some(rendered) = runtime_call(name, &rewritten) {
                return Some(rendered);
            }
            if let Some(rendered) = raw_callee_call(name, &rewritten, facts) {
                return Some(rendered);
            }
            if !descriptive_candidate(name) {
                return None;
            }
        }
    }
    if let Some((path, labels)) = descriptive {
        return Some(render_labeled_call(&path, &labels, &rewritten));
    }
    runtime_call(name, &rewritten).or_else(|| raw_callee_call(name, &rewritten, facts))
}

/// Whether `name` is the Swift runtime helper that instantiates a
/// concrete type from a mangled type name: the module-name alias the
/// emitter printed for it (`FixtureApp(...)`), the plain Swift spelling
/// (`instantiateConcreteTypeFromMangledNameV2`) or the lowering symbol
/// (`__swift_instantiateConcreteTypeFromMangledNameV2`, `_swift_...`).
fn is_instantiate_concrete_type_name(name: &str, facts: &Facts<'_>) -> bool {
    if !facts.module_name.is_empty() && name == facts.module_name {
        return true;
    }
    let bare = name.trim_start_matches('_');
    let bare = bare.strip_prefix("swift_").unwrap_or(bare);
    matches!(
        bare,
        "instantiateConcreteTypeFromMangledName"
            | "instantiateConcreteTypeFromMangledNameV2"
            | "instantiateConcreteTypeFromMangledNameAbstract"
            | "instantiateConcreteTypeFromMangledNameAbstractV2"
    )
}

/// The arguments of a `Swift.instantiateConcreteTypeFromMangledName` call
/// (the runtime helper the emitter prints under the module's own name).
/// The call instantiates one concrete type from its metadata:
///
/// * when the first argument names a type's metadata — a printed mangled
///   metadata record (`&_sShySSGMd` from `_$sShySSGMd`, the demangling
///   cache variable for the type metadata of `Set<String>`) or a named
///   type path (`&NSView`, `&KeyedEncodingContainer`) — and the remaining
///   arguments are metadata addresses (the mangled-name reference and the
///   context address), the call takes the metatype (`Set<String>.self`,
///   `NSView.self`) and those address arguments are dropped;
/// * when the argument is the module name the emitter printed for a
///   nominal type (`&Dispatch`, the function's own module), the call is
///   left as printed (arguments rewritten by the caller's pass).
///
/// Returns the call's argument list, or `None` when the arguments keep
/// their per-argument rewrite.
fn mangled_name_call_arguments(args: &[String], facts: &Facts<'_>) -> Option<Vec<String>> {
    let first = args.first()?;
    // The first argument as the local tables spell it: a printed mangled
    // metadata record becomes `<Type>.self` (the `&` of a reference is
    // dropped with the metatype; comments are emitter annotations).
    let rewritten_first = rewrite_names_and_fields(first, facts);
    let cleaned_first = without_comments(&rewritten_first);
    let rewritten_first = strip_leading_reference(strip_address_cast(cleaned_first.trim()));
    // The metadata address arguments are printed as C casts of constants
    // (`(uint64_t)0x... /* ... */`) in the emitted C, and as `UInt64(...)`
    // once arguments were rewritten; both forms are accepted.
    let tail_is_metadata_address = args[1..].iter().all(|arg| metadata_address_argument(arg));
    let is_metatype = |text: &str| {
        let Some(base) = text.strip_suffix(".self") else {
            return false;
        };
        let mut depth = 0i32;
        for byte in base.bytes() {
            match byte {
                b'<' => depth += 1,
                b'>' => depth -= 1,
                _ => {}
            }
            if depth < 0 {
                return false;
            }
        }
        depth == 0
            && !base.is_empty()
            && !text.contains(['(', ')', '{', '}', '\n', '\t'])
            && text.len() <= 160
    };
    if tail_is_metadata_address && is_metatype(rewritten_first) {
        return Some(vec![rewritten_first.to_owned()]);
    }
    if !tail_is_metadata_address {
        return None;
    }
    // A named type path (`&NSView`, `&KeyedEncodingContainer`) the local
    // tables do not spell: its metatype. The module name the emitter
    // prints for a nominal type (`&Dispatch`, the function's own module)
    // is not a type and keeps the printed call.
    let trimmed =
        type_path_argument(first, facts).or_else(|| type_path_argument(rewritten_first, facts))?;
    Some(vec![format!("{trimmed}.self")])
}

/// The named type path of a reference argument (`&NSView`,
/// `&KeyedEncodingContainer`), with emitter comments and an address cast
/// removed, or `None` when it is not an uppercase-only type identifier
/// (a module name is not a type).
fn type_path_argument(arg: &str, facts: &Facts<'_>) -> Option<String> {
    let cleaned = without_comments(&strip_emitter_notes(arg));
    let unwrapped = strip_address_cast(cleaned.trim());
    let trimmed = strip_leading_reference(unwrapped.trim());
    if trimmed.is_empty()
        || trimmed.len() > 160
        || !trimmed.starts_with(|c: char| c.is_ascii_uppercase())
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || facts.module_name == trimmed
        || swift_runtime_module_name(trimmed)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// `text` without a leading reference `&` (`&NSView` → `NSView`).
fn strip_leading_reference(text: &str) -> &str {
    match text.strip_prefix('&') {
        Some(rest) => rest.trim_start(),
        None => text,
    }
}

/// `text` with an address cast removed: the C emitter's `(uint64_t)x`
/// (also `(uintptr_t)`, `(unsigned long)`, `(unsigned long long)`) or the
/// Swift spelling `UInt64(x)`. Casts stack only in malformed input; the
/// loop is bounded and the text stays as trimmed when no complete cast
/// covers the prefix.
fn strip_address_cast(text: &str) -> &str {
    let mut text = text.trim();
    for _ in 0..4 {
        let before = text;
        if let Some(rest) = text.strip_prefix("UInt64(")
            && matching_close(rest) == Some(rest.len())
        {
            text = rest[..rest.len() - 1].trim();
        } else if let Some(rest) = text.strip_prefix('(')
            && let Some((cast, after)) = rest.split_once(')')
            && is_address_cast_type(cast)
        {
            text = after.trim();
        }
        if text == before {
            break;
        }
    }
    text
}

/// Whether `cast` names an unsigned integer cast of an address constant.
fn is_address_cast_type(cast: &str) -> bool {
    let words: Vec<&str> = cast.split_whitespace().collect();
    matches!(
        words.as_slice(),
        ["uint64_t"]
            | ["uintptr_t"]
            | ["unsigned", "long"]
            | ["unsigned", "long", "long"]
            | ["uint64"]
            | ["u64"]
    )
}

/// Whether `arg` is a metadata address argument of a mangled-name
/// instantiation: a constant (`0x...`), its unsigned cast
/// (`(uint64_t)0x...` as the emitter prints it, `UInt64(0x...)` in Swift
/// form), or a synthetic global (`g_<hex>`), optionally with the
/// emitter's symbol comment (`/* _s...MR */`, `/* Set<String>.self */`).
fn metadata_address_argument(arg: &str) -> bool {
    let text = strip_emitter_notes(arg);
    let text = without_comments(&text);
    let inner = strip_address_cast(text.trim());
    let inner = strip_leading_reference(inner);
    if let Some(hex) = inner
        .strip_prefix("0x")
        .or_else(|| inner.strip_prefix("0X"))
    {
        return !hex.is_empty() && hex.len() <= 16 && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(rest) = inner.strip_prefix("g_") {
        return rest.len() >= 6 && rest.len() <= 16 && rest.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

/// Whether `name` is a standard-library or framework module name the
/// runtime table names as a module (`Dispatch`, `Foundation`, `Swift`,
/// ...): such an argument is not a type.
fn swift_runtime_module_name(name: &str) -> bool {
    // System module names a nominal type's mangled name can be printed as
    // (the emitter names the module descriptor by the module, not a type).
    const MODULES: [&str; 20] = [
        "Swift",
        "Foundation",
        "Dispatch",
        "CoreGraphics",
        "CoreFoundation",
        "CoreAnimation",
        "CoreData",
        "CoreImage",
        "CoreText",
        "QuartzCore",
        "ObjectiveC",
        "Darwin",
        "_Concurrency",
        "AppKit",
        "UIKit",
        "Cocoa",
        "Combine",
        "Observation",
        "UserNotifications",
        "AVFoundation",
    ];
    MODULES.contains(&name)
}

/// The runtime table's Swift call name for a callee the local tables do
/// not know (`_extension_in_Foundation_...`, `static_Foundation_...`,
/// generic stdlib specializations): its readable path with the labels the
/// table states.
fn runtime_call(name: &str, args: &[String]) -> Option<String> {
    // Lowering helpers (`swift_retain`, `swift_isUniquelyReferenced...`,
    // `objc_retain...`) are handled by the dedicated passes: their Swift
    // spellings are `isKnownUniquelyReferenced`, `Swift.allocObject`, or
    // dropped as implicit calls, never a runtime table path.
    if name.starts_with("swift_") || name.starts_with("objc_") {
        return None;
    }
    let call = super::swift_runtime::swift_call_name(name)?;
    if call.path.is_empty() || call.path == name && call.labels.is_empty() {
        return None;
    }
    render_runtime_call(&call, args)
}

/// The Swift path of a runtime-table call: a `.self` path shortened to the
/// short type, and inside the module's own source a leading module column
/// dropped (`Dispatch.DispatchWorkItemFlags` → `DispatchWorkItemFlags`).
fn runtime_call_path(call: &super::swift_runtime::SwiftCallName) -> String {
    let mut path = call.path.clone();
    if let Some(base) = path.strip_suffix(".self") {
        // A collection sugar spelling (`[Swift.String : Swift.Int]`,
        // `(Swift.Int, Swift.Int)`) holds dots inside its brackets: its
        // type path is not module-qualified and stays as the table
        // spells it.
        let shortened = if base.starts_with('[') || base.starts_with('(') {
            base.to_owned()
        } else {
            short_type_path(base)
        };
        path = format!("{shortened}.self");
    }
    if !call.module.is_empty()
        && let Some(rest) = path.strip_prefix(&format!("{}.", call.module))
        && !rest.is_empty()
    {
        path = rest.to_owned();
    }
    path
}

/// Render a runtime-table call against its printed arguments: the path
/// with the argument labels the table states when they pair with the
/// arguments, a metadata request `0` dropped on a `.self`, a property
/// accessor bare, and any remaining argument list unlabeled (`path(a, b)`).
fn render_runtime_call(
    call: &super::swift_runtime::SwiftCallName,
    args: &[String],
) -> Option<String> {
    if call.path.is_empty() {
        return None;
    }
    let path = runtime_call_path(call);
    let witness_table = call.kind == super::swift_runtime::SwiftCallKind::WitnessTableAccessor
        || path.ends_with(".protocolWitnessTableAccessor")
        || path.ends_with(".witnessTable");
    // A witness-table call that repeats its own table as the first
    // argument (`Set<String>.witnessTable(&Set<String>.witnessTable,
    // &String.witnessTable, ...)`): the donor argument is the table being
    // named, not a separate argument.
    let dropped_donor = witness_table
        && args
            .first()
            .is_some_and(|arg| witness_table_donor(arg, &path));
    let args: &[String] = if dropped_donor { &args[1..] } else { args };
    if args.len() == 1
        && args[0].trim() == "0"
        && matches!(
            call.kind,
            super::swift_runtime::SwiftCallKind::TypeMetadataAccessor
                | super::swift_runtime::SwiftCallKind::TypeMetadata
        )
        && path.ends_with(".self")
    {
        return Some(path);
    }
    if !call.labels.is_empty() && call.labels.len() == args.len() {
        return Some(render_labeled_call(&path, &call.labels, args));
    }
    if matches!(
        call.kind,
        super::swift_runtime::SwiftCallKind::PropertyGetter
            | super::swift_runtime::SwiftCallKind::PropertyModify
    ) {
        return Some(path);
    }
    if args.is_empty() && witness_table {
        // A donor-only call names the table itself (a value, not a call);
        // a printed accessor call with no arguments keeps its `()`.
        return Some(if dropped_donor {
            path
        } else {
            format!("{path}()")
        });
    }
    Some(format!("{path}({})", args.join(", ")))
}

/// Whether a witness-table call's argument names the table itself
/// (`Set<String>.witnessTable` or `&Set<String>.witnessTable`): the
/// donor reference the accessor repeats, not an argument.
fn witness_table_donor(arg: &str, path: &str) -> bool {
    let text = strip_emitter_notes(arg);
    let text = without_comments(&text);
    text.trim().trim_start_matches('&').trim_start() == path
}

/// The Swift path of a printed callee the local tables did not spell, read
/// from the callee's raw mangling in `facts.raw_callees`
/// (`_extension_in_Dispatch___C_OS_dispatch_queue_...` → `OS_dispatch_queue.async`):
/// the runtime table's path with its leading module column dropped.
/// `None` when the printed name has no raw Swift mangling or the runtime
/// table does not name it.
fn raw_callee_path(name: &str, facts: &Facts<'_>) -> Option<String> {
    let raw = facts.raw_callees.get(name)?;
    if !swift_names::is_swift_symbol(raw) {
        return None;
    }
    let call = super::swift_runtime::swift_call_name(raw)?;
    if call.path.is_empty() || call.path == name {
        return None;
    }
    Some(runtime_call_path(&call))
}

/// The Swift call of a printed callee the local tables did not spell, read
/// from its raw mangling: the runtime table's path and argument labels
/// rendered against the printed arguments ([`render_runtime_call`]). When
/// the label count does not pair with the arguments, the arguments are
/// shown unlabeled (no label is invented).
fn raw_callee_call(name: &str, args: &[String], facts: &Facts<'_>) -> Option<String> {
    let raw = facts.raw_callees.get(name)?;
    if !swift_names::is_swift_symbol(raw) {
        return None;
    }
    let call = super::swift_runtime::swift_call_name(raw)?;
    if call.path.is_empty() {
        return None;
    }
    render_runtime_call(&call, args)
}

/// Render `path(label: arg, ...)`: labels pair with arguments in order;
/// when there are more arguments than labels (a closure argument is a
/// function pointer and its context), the last label takes the remaining
/// arguments as a tuple.
fn render_labeled_call(path: &str, labels: &[String], args: &[String]) -> String {
    if args.is_empty() {
        return format!("{path}()");
    }
    if labels.is_empty() || labels.len() > args.len() {
        return format!("{path}({})", args.join(", "));
    }
    let last_label = &labels[labels.len() - 1];
    let rest = &args[labels.len() - 1..];
    if last_label.is_empty() || last_label == "_" {
        // Unlabeled arguments take no tuple: the labels cover the named
        // prefix only, and the remaining arguments stay plain.
        let mut parts: Vec<String> = Vec::with_capacity(args.len());
        for (index, label) in labels.iter().enumerate().take(labels.len() - 1) {
            parts.push(label_argument(label, &args[index]));
        }
        parts.extend(rest.iter().cloned());
        return format!("{path}({})", parts.join(", "));
    }
    let mut parts: Vec<String> = Vec::with_capacity(labels.len());
    for (index, label) in labels.iter().enumerate().take(labels.len() - 1) {
        parts.push(label_argument(label, &args[index]));
    }
    let value = if rest.len() == 1 {
        rest[0].clone()
    } else {
        format!("({})", rest.join(", "))
    };
    parts.push(label_argument(last_label, &value));
    format!("{path}({})", parts.join(", "))
}

fn label_argument(label: &str, value: &str) -> String {
    if label.is_empty() || label == "_" {
        value.to_owned()
    } else {
        format!("{label}: {value}")
    }
}

/// Whether a printed callable identifier can be read as descriptive Swift
/// columns (module/owner/member/labels).
fn descriptive_candidate(name: &str) -> bool {
    if name.len() < 4 || name.len() > 260 || !name.contains('_') {
        return false;
    }
    // A `merged_` printed record (`merged_protocol_conformance_descriptor_for_...`)
    // is excluded by its own prefix below.
    let stem = name.strip_prefix("merged_").unwrap_or(name);
    if stem.starts_with("protocol_conformance_descriptor_for_") {
        return false;
    }
    for excluded in [
        "swift_",
        "objc_",
        "__",
        "_s",
        "_$",
        "Foundation_",
        "Swift_",
        "static_",
        "lazy_",
        "dispatch_thunk_of_",
        "direct_field_offset_for_",
        "type_metadata",
        "partial_apply_forwarder",
        "sub_",
        "nullsub_",
        "unknown_",
        "g_",
        "_extension_",
    ] {
        if name.starts_with(excluded) {
            return false;
        }
    }
    if name.contains("_closure") || name.ends_with("_forwarder") || name.ends_with("_merged") {
        return false;
    }
    name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.starts_with(|c: char| c.is_ascii_uppercase() || c.is_ascii_lowercase())
}

/// The Swift path and argument labels of a descriptive callable identifier
/// the name layer printed with its module (`FixtureApp_HotKeyManager_register_keyCode_Swift_UInt32_modifiers_Swift_UInt32_action`)
/// or without (`AppDelegate_setupPanel`): the module column (when a second
/// capitalized column follows), the owner type columns, the member, and
/// the lowercase label columns. Labels pair with the arguments when the
/// count fits; a column no argument accounts for (`specialized`) is not a
/// label. The function's own class is spelled `Self.member`.
fn descriptive_call(
    name: &str,
    args: &[String],
    facts: &Facts<'_>,
) -> Option<(String, Vec<String>)> {
    if !descriptive_candidate(name) {
        return None;
    }
    let columns: Vec<&str> = name
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.len() < 2 {
        return None;
    }
    let upper = |column: &str| {
        column.starts_with(|c: char| c.is_ascii_uppercase())
            && column.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    let lower = |column: &str| {
        column.starts_with(|c: char| c.is_ascii_lowercase())
            && column.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    let mut position = 0usize;
    let mut module: Option<&str> = None;
    if columns.len() >= 3 && upper(columns[0]) && upper(columns[1]) {
        module = Some(columns[0]);
        position = 1;
    }
    let owner_start = position;
    while position < columns.len() && upper(columns[position]) {
        position += 1;
    }
    if position == owner_start || position >= columns.len() || !lower(columns[position]) {
        return None;
    }
    let type_columns = &columns[owner_start..position];
    let owner = reconstruct_type_columns(type_columns).unwrap_or_else(|| type_columns.join("."));
    let member = columns[position];
    position += 1;
    // Lowercase columns after the member are argument labels; capitalized
    // columns are their type spellings. Known non-label suffixes are not.
    let mut label_columns: Vec<&str> = Vec::new();
    for &column in &columns[position..] {
        if lower(column) && !matches!(column, "specialized" | "merged" | "forwarder" | "thunk") {
            label_columns.push(column);
        }
    }
    let labels: Vec<String> = if args.is_empty() {
        Vec::new()
    } else if label_columns.is_empty() || label_columns.len() > args.len() {
        Vec::new()
    } else {
        label_columns
            .into_iter()
            .take(args.len())
            .map(str::to_owned)
            .collect()
    };
    let own = module.is_none()
        && facts.entry.symbol.context.last().map(String::as_str) == Some(owner.as_str());
    let path = if own {
        format!("Self.{member}")
    } else {
        format!("{owner}.{member}")
    };
    Some((path, labels))
}

/// The column count of a Swift standard-library generic container type:
/// the printed identifier loses the angle brackets, so a flattened type
/// path (`Swift_Array_Swift_String`) is rebuilt into `Array<String>` only
/// for containers whose arity is fixed (`Array`, `Set`, `Optional`,
/// `Dictionary`, ...).
fn stdlib_type_arity(name: &str) -> Option<usize> {
    Some(match name {
        "Array"
        | "Set"
        | "Optional"
        | "ContiguousArray"
        | "ArraySlice"
        | "Range"
        | "ClosedRange"
        | "CollectionOfOne"
        | "UnsafeBufferPointer"
        | "UnsafeMutableBufferPointer" => 1,
        "Dictionary" | "Result" | "KeyValuePairs" => 2,
        _ => return None,
    })
}

fn is_printable_module_column(column: &str) -> bool {
    matches!(
        column,
        "Swift" | "Foundation" | "Dispatch" | "CoreGraphics" | "ObjectiveC"
    )
}

/// Rebuild a flattened printed type path: stdlib generic containers get
/// their arguments back (`Array<String>`, `Dictionary<String, Int>`), and
/// other capitalized columns join as a qualified type path
/// (`FixtureApp.LayoutEntry`). `None` when the columns do not form one whole
/// type expression (the caller keeps its plain column join).
fn reconstruct_type_columns(columns: &[&str]) -> Option<String> {
    let mut index = 0usize;
    let text = reconstruct_type(columns, &mut index)?;
    (index == columns.len()).then_some(text)
}

fn reconstruct_type(columns: &[&str], index: &mut usize) -> Option<String> {
    let column = *columns.get(*index)?;
    *index += 1;
    if let Some(arity) = stdlib_type_arity(column) {
        let start = *index;
        let mut args: Vec<String> = Vec::with_capacity(arity);
        let mut probe = start;
        for _ in 0..arity {
            if probe >= columns.len() {
                break;
            }
            let Some(arg) = reconstruct_type(columns, &mut probe) else {
                break;
            };
            args.push(arg);
        }
        if args.len() == arity {
            *index = probe;
            return Some(format!("{column}<{}>", args.join(", ")));
        }
        *index = start;
        return Some(column.to_owned());
    }
    if is_printable_module_column(column) {
        let name = *columns.get(*index)?;
        *index += 1;
        if let Some(arity) = stdlib_type_arity(name) {
            let start = *index;
            let mut args: Vec<String> = Vec::with_capacity(arity);
            let mut probe = start;
            for _ in 0..arity {
                if probe >= columns.len() {
                    break;
                }
                let Some(arg) = reconstruct_type(columns, &mut probe) else {
                    break;
                };
                args.push(arg);
            }
            if args.len() == arity {
                *index = probe;
                return Some(format!("{name}<{}>", args.join(", ")));
            }
            *index = start;
        }
        return Some(name.to_owned());
    }
    if column.len() == 1 && column.starts_with(|c: char| c.is_ascii_uppercase()) {
        return Some(column.to_owned());
    }
    // A module-qualified type (`FixtureApp.LayoutEntry`): capitalized columns
    // up to a standard-library module or a known container.
    let mut parts = vec![column.to_owned()];
    while let Some(next) = columns.get(*index) {
        if next.starts_with(|c: char| c.is_ascii_uppercase())
            && !is_printable_module_column(next)
            && stdlib_type_arity(next).is_none()
        {
            parts.push((*next).to_owned());
            *index += 1;
        } else {
            break;
        }
    }
    Some(parts.join("."))
}

/// Remove `*(uint64_t*)(<slot>) + ` before a field offset name when the
/// slot is a stack copy of `self`.
fn strip_self_spill_prefix(out: &mut String, facts_spills: &[String], copies: &[String]) {
    let mut sources: Vec<String> = facts_spills
        .iter()
        .map(|slot| format!("*(uint64_t*)({slot})"))
        .collect();
    sources.extend(copies.iter().cloned());
    let trimmed = out.trim_end();
    let Some(before_plus) = trimmed.strip_suffix('+') else {
        return;
    };
    let before = before_plus.trim_end();
    for source in &sources {
        let Some(cut) = before.strip_suffix(source.as_str()) else {
            continue;
        };
        // The source must stand as a word before the `+`.
        let boundary = cut
            .as_bytes()
            .last()
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'));
        if boundary || cut.ends_with('*') {
            let keep = cut.trim_end().len();
            out.truncate(keep);
            return;
        }
    }
}

/// Remove the `*(uint64_t*)&` / `(uint64_t)&` / `&` directly before a
/// field offset name from `out`.
fn strip_offset_load(out: &mut String) {
    for prefix in [
        "*(uint64_t*)&",
        "*(uint64_t*) &",
        "*(uint64_t *)&",
        "*(uint64_t *) &",
        "(uint64_t)&",
        "(uint64_t) &",
        "&",
    ] {
        if out.ends_with(prefix) {
            let new_len = out.len() - prefix.len();
            out.truncate(new_len);
            strip_offset_load_paren(out);
            return;
        }
    }
}

/// Drop the opening `(` of a parenthesised operand whose first token was
/// the offset load (`(uint64_t *)(*(uint64_t*)&symbol + r13)`): once the
/// load is rewritten to `self.<field>`, that `(` would be left open in
/// `(uint64_t *)(self.<field>` (its `)` is still in the unprocessed input,
/// the rewrite stands right after the `(`). Only a `(` in operand
/// position (after a cast `)`, an operator, a comma or at the start) is
/// dropped; the `(` of a call `foo(*(uint64_t*)&symbol + r13)` belongs to
/// the call and stays.
fn strip_offset_load_paren(out: &mut String) {
    for _ in 0..4 {
        let trimmed = out.trim_end();
        let Some(open) = trimmed.strip_suffix('(').map(|head| head.len()) else {
            return;
        };
        let before = trimmed[..open].trim_end();
        let operand_position = before
            .as_bytes()
            .last()
            .is_none_or(|b| matches!(b, b')' | b'(' | b',' | b'=' | b'+' | b'-' | b'*' | b'&'));
        if !operand_position {
            return;
        }
        out.truncate(open);
    }
}

/// The byte offset where a `self` base expression begins at the end of
/// `before` (`self`, the self register or a copy of it), or `None`.
fn self_base_start(before: &str, facts: &Facts<'_>) -> Option<usize> {
    let trimmed = before.trim_end();
    let end = trimmed.len();
    let start = trimmed
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .map(|at| at + 1)
        .unwrap_or(0);
    let base = &trimmed[start..end];
    if base.is_empty() {
        return None;
    }
    let selfish = base == "self"
        || base == facts.self_register
        || matches!(base, "r13" | "x20" | "rdi" | "x0")
        || facts.self_copies.iter().any(|known| known == base);
    if !selfish {
        return None;
    }
    // A member name (`x.self`) is not the self base.
    if start > 0 && trimmed.as_bytes()[start - 1] == b'.' {
        return None;
    }
    Some(start)
}

/// `r13 + self.field` → `self.field` and `self.field + r13` → `self.field`:
/// the offset symbol plus the self register (or a stack copy of it) is
/// the field access. Spaces around the `+` are tolerated (a removed
/// annotation can leave two).
fn remove_self_register_prefix(text: &str, facts: &Facts<'_>) -> String {
    let mut out = text.to_owned();
    let mut registers: Vec<String> = vec![facts.self_register.to_owned(), "self".to_owned()];
    for reg in ["r13", "x20", "rdi", "x0"] {
        if !registers.iter().any(|known| known == reg) {
            registers.push(reg.to_owned());
        }
    }
    let mut tails: Vec<String> = registers.clone();
    for slot in &facts.self_spills {
        tails.push(format!("*(uint64_t*)({slot})"));
    }
    tails.extend(facts.self_copies.iter().cloned());
    // Suffix: `self.<field> + r13` / `+ *(uint64_t*)(<slot>)` / `+ v70`.
    let mut search = 0usize;
    while let Some(offset) = out[search..].find("self.") {
        let at = search + offset;
        let mut end = at + 5;
        while end < out.len()
            && (out.as_bytes()[end].is_ascii_alphanumeric() || out.as_bytes()[end] == b'_')
        {
            end += 1;
        }
        let bytes = out.as_bytes();
        let mut plus = end;
        while plus < bytes.len() && bytes[plus] == b' ' {
            plus += 1;
        }
        let mut matched = None;
        if bytes.get(plus) == Some(&b'+') {
            let mut tail_at = plus + 1;
            while tail_at < bytes.len() && bytes[tail_at] == b' ' {
                tail_at += 1;
            }
            for tail in &tails {
                if out[tail_at..].starts_with(tail.as_str()) {
                    let after = tail_at + tail.len();
                    if bytes
                        .get(after)
                        .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
                    {
                        matched = Some((end, after));
                        break;
                    }
                }
            }
        }
        match matched {
            Some((truncate_to, after_tail)) => {
                // A call's closing `)` follows the self arithmetic
                // (`retain(*(uint64_t*)&field + r13)`); keep as many
                // closers as the kept prefix has unmatched `(`.
                let open = out[..truncate_to].bytes().filter(|&b| b == b'(').count();
                let close = out[..truncate_to].bytes().filter(|&b| b == b')').count();
                let unmatched = open.saturating_sub(close);
                let mut closers = 0usize;
                let trailing = &out[after_tail..];
                let start = trailing.find(|c: char| c != ' ').unwrap_or(trailing.len());
                for byte in trailing.as_bytes()[start..].iter() {
                    if *byte == b')' {
                        closers += 1;
                    } else {
                        break;
                    }
                }
                let keep = unmatched.min(closers);
                out.truncate(truncate_to);
                for _ in 0..keep {
                    out.push(')');
                }
                search = out.len();
            }
            None => search = end.max(at + 5),
        }
    }
    // Prefix: `r13 + self.<field>` / `r13 + offset_<field>` / copy +
    // offset name.
    let mut sources: Vec<String> = registers.clone();
    for slot in &facts.self_spills {
        sources.push(format!("*(uint64_t*)({slot})"));
    }
    sources.extend(facts.self_copies.iter().cloned());
    for source in &sources {
        let mut search = 0usize;
        while search < out.len() {
            let Some(offset) = out[search..].find(source.as_str()) else {
                break;
            };
            let at = search + offset;
            let bytes = out.as_bytes();
            let before_ok =
                at == 0 || (!bytes[at - 1].is_ascii_alphanumeric() && bytes[at - 1] != b'_');
            let after_src = at + source.len();
            let after_ok = bytes
                .get(after_src)
                .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'));
            if !before_ok || !after_ok {
                search = at + 1;
                continue;
            }
            let mut plus = after_src;
            while plus < bytes.len() && bytes[plus] == b' ' {
                plus += 1;
            }
            if bytes.get(plus) != Some(&b'+') {
                search = after_src;
                continue;
            }
            let mut tail = plus + 1;
            while tail < bytes.len() && bytes[tail] == b' ' {
                tail += 1;
            }
            let rest = &out[tail..];
            if rest.starts_with("self.") || rest.starts_with("offset_") {
                out.replace_range(at..tail, "");
                search = at;
            } else {
                search = after_src;
            }
        }
    }
    out
}

/// How a printed identifier is spelled in Swift, when known.
fn spell_name(name: &str, called: bool, facts: &Facts<'_>) -> Option<String> {
    plain_spell(name, called, facts, 0).or_else(|| readable_call(name, facts))
}

/// The local spelling tables: metadata accessors and descriptors,
/// witness tables, Foundation/standard-library columns, value-witness
/// helpers, recovered mangled symbols and data addresses (`g_<hex>`).
/// `None` lets the descriptive readable identifier and runtime tables
/// answer.
fn plain_spell(name: &str, called: bool, facts: &Facts<'_>, depth: u8) -> Option<String> {
    if name.is_empty() || name.len() > 400 || depth > 4 {
        return None;
    }
    // A printed enum case constructor identifier
    // (`enum_case_for_Dispatch_DispatchQoS_QoSClass_userInitiated_...`):
    // the case's readable path, as the name layer reads it.
    if let Some(spelled) = swift_names::printed_enum_case_path(name) {
        return Some(spelled);
    }
    if let Some(spelled) = resolve_global(name, facts, depth) {
        return Some(spelled);
    }
    if let Some((short, _)) = metadata_accessor_short(name) {
        return Some(format!("{short}.self"));
    }
    // The lazy metadata cache variable a metadata accessor checks before
    // building the record: the cache is proof of the type's metadata, so
    // the reference spells the metatype.
    if let Some(display) = swift_names::type_metadata_display(name)
        && !display.accessor
    {
        return Some(format!(
            "{}.self",
            short_type_path(&display.metadata.type_path)
        ));
    }
    // A protocol conformance descriptor record: the runtime table reads
    // its printed columns and spells `<Type>.<Protocol>.conformance`
    // (also for a `merged_` descriptor). The `&` of a reference stays, as
    // on a witness table reference; an ambiguous name is left as printed.
    if (name.starts_with("protocol_conformance_descriptor_for_")
        || name.starts_with("merged_protocol_conformance_descriptor_for_"))
        && let Some(call) = super::swift_runtime::swift_call_name(name)
        && !call.path.is_empty()
    {
        return Some(call.path);
    }
    // A protocol witness thunk (the c_identifier of `[merged] protocol
    // witness for ... in conformance ...`): the runtime table names the
    // protocol method's witness (`Hashable.hash.witness`); the concrete
    // type and conformance stay in the evidence.
    if (name.starts_with("protocol_witness_for_")
        || name.starts_with("merged_protocol_witness_for_"))
        && let Some(call) = super::swift_runtime::swift_call_name(name)
        && !call.path.is_empty()
    {
        return Some(call.path);
    }
    if let Some(rest) = name.strip_prefix("type_metadata_for_") {
        if !rest.is_empty() {
            let short = rest.rsplit('_').next().unwrap_or(rest);
            return Some(format!("{short}.self"));
        }
    }
    // The printed witness-table records (lazy/direct/merged accessors and
    // cache variables, and the value form `protocol_witness_table_for_...`):
    // the runtime table decodes the type columns (generic standard-library
    // containers rebuilt, truncated `c_identifier` tails ignored, the
    // conformance protocol not mistaken for the type). The old last-column
    // guess read `..._Swift_Dict` as a type and `..._Encodable` as the type
    // of a String witness table.
    if name.starts_with("lazy_protocol_witness_table_accessor_for_type_")
        || name.starts_with("protocol_witness_table_accessor_for_type_")
        || name.starts_with("merged_lazy_protocol_witness_table_accessor_for_type_")
    {
        return super::swift_runtime::swift_call_name(name)
            .map(|call| runtime_call_path(&call))
            .filter(|path| !path.is_empty());
    }
    if name.starts_with("protocol_witness_table_for_")
        || name.starts_with("generic_protocol_witness_table_for_")
        || name.starts_with("merged_lazy_protocol_witness_table_cache_variable_for_type_")
        || name.starts_with("lazy_protocol_witness_table_cache_variable_for_type_")
    {
        if let Some(call) = super::swift_runtime::swift_call_name(name)
            && !call.path.is_empty()
        {
            return Some(runtime_call_path(&call));
        }
    }
    if let Some(rest) = name.strip_prefix("dispatch_thunk_of_") {
        if let Some(swift) = foundation_call(rest) {
            return Some(swift);
        }
    }
    if let Some(rest) = name.strip_prefix("static_Foundation_") {
        if let Some(swift) = foundation_call(&format!("Foundation_{rest}")) {
            return Some(swift);
        }
    }
    if let Some(swift) = foundation_call(name) {
        return Some(swift);
    }
    if name.starts_with("_extension_in_") || name.starts_with("static_extension_in_") {
        if let Some(swift) = extension_call(name) {
            return Some(swift);
        }
        // The printed columns could not be split (a Clang class receiver
        // with nested type columns): read the callee's raw mangling.
        if let Some(path) = raw_callee_path(name, facts) {
            return Some(path);
        }
    }
    // A printed mangled metadata record (`_s...Md` / `_s...MR`) has the
    // `_s` shape: the runtime table reads it before the generic witness /
    // reconstructed-name paths, whatever the name's last letters are.
    if name.starts_with("_s") && name.len() > 3 {
        let raw = format!("_${}", &name[1..]);
        let core = name.strip_suffix("Tm").unwrap_or(name);
        if core.ends_with("Md") || core.ends_with("MR") {
            if let Some(call) = super::swift_runtime::swift_call_name(&raw) {
                let path = runtime_call_path(&call);
                if !path.is_empty() && path.len() <= 160 && !path.contains(['\n', '\t']) {
                    return Some(path);
                }
            }
        }
    }
    if name.starts_with("_s") && name.len() > 3 && name.as_bytes()[2].is_ascii_alphanumeric() {
        // A protocol witness table accessor or cache variable
        // (`...Wl`, `...WL`, merged `...WlTm`/`...WLTm`): the runtime
        // table reads the demangled record and names the table
        // (`Type.witnessTable`). This precedes the generic name-layer
        // path, which flattens generic type arguments.
        let core = name.strip_suffix("Tm").unwrap_or(name);
        if core.ends_with("Wl") || core.ends_with("WL") {
            let raw = format!("_${}", &name[1..]);
            if let Some(call) = super::swift_runtime::swift_call_name(&raw) {
                let mut path = call.path.clone();
                if !call.module.is_empty()
                    && let Some(rest) = path.strip_prefix(&format!("{}.", call.module))
                    && !rest.is_empty()
                {
                    path = rest.to_owned();
                }
                if !path.is_empty()
                    && path.len() <= 120
                    && !path.contains(['(', ')', ' ', '\t', '\n'])
                {
                    return Some(path);
                }
            }
        }
        // A printed mangled metadata record (`...Md` for the metadata
        // cache variable, `...MR` for its mangled-name reference, `...Tm`
        // merged forms): the runtime table reads the record back to the
        // type's metadata (`Set<String>.self`).
        if core.ends_with("Md") || core.ends_with("MR") {
            let raw = format!("_${}", &name[1..]);
            if let Some(call) = super::swift_runtime::swift_call_name(&raw) {
                let path = runtime_call_path(&call);
                if !path.is_empty() && path.len() <= 160 && !path.contains(['\n', '\t']) {
                    return Some(path);
                }
            }
        }
        // A printed mangled standard-library or thunk symbol whose `_$s`
        // prefix became `_s`: recover it and read the demangled text
        // (value-witness helpers, then the member column).
        if let Some(swift) = reconstructed_swift(name) {
            return Some(swift);
        }
    }
    if let Some(member) = stdlib_member(name) {
        return Some(member);
    }
    if name.starts_with("swift_")
        || name.starts_with("objc_")
        || name.starts_with("__")
        || name.starts_with("direct_field_offset_for_")
    {
        return None;
    }
    if let Some(swift) = global_identifier(name) {
        return Some(swift);
    }
    if name.starts_with("static_") || name.starts_with("lazy_") {
        return raw_callee_path(name, facts);
    }
    let _ = called;
    if swift_names::is_swift_symbol(name)
        && let Some(symbol) = swift_names::function(name)
    {
        return Some(swift_path(&symbol));
    }
    // No local table spelled the name (an `_s...` mangled print whose
    // columns or demangled text did not parse): read the raw mangling the
    // callee source gave for the call target.
    raw_callee_path(name, facts)
}

/// A printed Swift global identifier (`FixtureApp_PersistenceStore_shared`
/// from `c_identifier("FixtureApp.PersistenceStore.shared")`,
/// `static_<Module>_...`): the module column, the capitalised owner path
/// and the lowercase member column: `PersistenceStore.shared`. The type
/// columns that follow the member (readable-name columns of the printed
/// identifier) are dropped. Other identifiers return `None`.
fn global_identifier(name: &str) -> Option<String> {
    let name = name.strip_prefix("static_").unwrap_or(name);
    if name.len() > 200 || !name.contains('_') {
        return None;
    }
    let columns: Vec<&str> = name
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.len() < 3 {
        return None;
    }
    let pascal = |column: &str| {
        column.starts_with(|c: char| c.is_ascii_uppercase())
            && column.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    if !pascal(columns[0]) {
        return None;
    }
    let mut index = 1usize;
    let mut owner: Vec<&str> = Vec::new();
    while index < columns.len() && pascal(columns[index]) {
        owner.push(columns[index]);
        index += 1;
    }
    if owner.is_empty() || index >= columns.len() {
        return None;
    }
    let member = columns[index];
    if !member.starts_with(|c: char| c.is_ascii_lowercase())
        || !member.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    if columns[index + 1..]
        .iter()
        .any(|extra| !extra.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    Some(format!("{}.{}", owner.join("."), member))
}

/// A `g_<hex>` synthetic global the emitter printed for an address: the/// A `g_<hex>` synthetic global the emitter printed for an address: the
/// data symbol the image has there (a Swift global, metadata accessor or
/// type descriptor, one-time initialization storage), or the name table's
/// name for the address, spelled as Swift. The evidence is the image's
/// own symbol table; an address with no symbol stays as printed.
fn resolve_global(name: &str, facts: &Facts<'_>, depth: u8) -> Option<String> {
    let rest = name.strip_prefix("g_")?;
    if rest.len() < 6 || rest.len() > 16 || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let address = u64::from_str_radix(rest, 16).ok()?;
    if let Some(global) = facts.callees.data_swift_global(address) {
        return Some(swift_global_spelling(&global));
    }
    // A Swift stored-property offset slot (`vpWvd`): the address is a
    // field offset of a class. A field of the function's own class is
    // `self.<field>`, any other class's offset is `offset_<field>` (never
    // `self.`); a generic instantiation's offset is not the class's own.
    if let Some(field) = facts.callees.data_swift_field(address)
        && is_field_member_name(&field.field)
    {
        let owner_run = field.type_path.replace('.', "_");
        if facts
            .entry
            .owns(&owner_run, Some(&field.module), field.generic)
        {
            return Some(format!("self.{}", field.field));
        }
        return Some(format!("offset_{}", field.field));
    }
    let symbol = facts
        .callees
        .constant_literals()
        .and_then(|literals| literals.data_symbol(address))
        .map(|(_, name)| name);
    if let Some(raw) = symbol {
        // A metadata accessor's lazy cache variable has no Swift spelling of
        // its own (the accessor call reads as `<Type>.self`, the cache
        // operand as `<Type>.self`): the address is not a named constant.
        if raw.starts_with("lazy_cache_variable_for_type_metadata_for_") {
            return None;
        }
        if let Some(spelled) = swift_storage_spelling(&raw, facts, depth) {
            return Some(spelled);
        }
    }
    if let Some(global_data) = facts.callees.data_swift_global(address) {
        return Some(swift_global_spelling(&global_data));
    }
    if let Some(selector) = facts.callees.objc_selector(address) {
        let clean = !selector.is_empty()
            && selector.len() <= 120
            && selector
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':'))
            && !selector.starts_with(|c: char| c.is_ascii_digit());
        if clean {
            // One spelling rule for a selector reference global: a
            // no-argument selector (`run`, no colon) is `#selector(run)`;
            // a selector with arguments carries colons the `#selector`
            // syntax cannot spell (`setAction:`, `orderFrontStandardAboutPanel:`),
            // so it keeps the `Selector("...")` spelling.
            if selector.contains(':') {
                return Some(format!("Selector(\"{selector}\")"));
            }
            return Some(format!("#selector({selector})"));
        }
    }
    if let Some(data) = facts.callees.data_name(address)
        && data != name
        && !data.starts_with("g_")
        && let Some(spelled) = plain_spell(&data, false, facts, depth + 1)
    {
        return Some(spelled);
    }
    // A static-storage symbol whose slot the synthetic global sits just
    // after (an outlined variable starts one word before the pointer the
    // emitter referenced): the nearest Swift storage symbol within one
    // pointer word names it.
    if let Some(previous) = address.checked_sub(8)
        && let Some(raw) = facts.callees.data_name(previous)
        && (raw.contains("_WZ") || raw.contains("_Wz"))
        && let Some(spelled) = swift_storage_spelling(&raw, facts, depth)
    {
        return Some(spelled);
    }
    None
}

/// Whether `field` can be written as a Swift member name after `self.`
/// or `offset_`: a non-empty lowercase identifier of bounded length.
fn is_field_member_name(field: &str) -> bool {
    !field.is_empty()
        && field.len() <= 160
        && field
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && field.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
}

fn swift_global_spelling(global: &swift_names::SwiftGlobal) -> String {
    let member = global
        .member
        .rsplit('.')
        .next()
        .unwrap_or(global.member.as_str());
    let ty = short_type_path(&global.display_type);
    if ty.is_empty() || ty == "Swift" {
        member.to_owned()
    } else if global.display_type.contains('.') {
        format!("{ty}.{member}")
    } else {
        member.to_owned()
    }
}

/// The Swift spelling of a data symbol's raw name: a Swift global or
/// storage variable, a metadata accessor or descriptor, or a Swift
/// mangled record the naming tables read.
fn swift_storage_spelling(raw: &str, facts: &Facts<'_>, depth: u8) -> Option<String> {
    let _ = facts;
    // The data table prints Swift mangled names through the identifier
    // rules (`_s10FixtureApp...`, `$s...`); recover the `_$s` spelling.
    let recovered;
    let raw = if raw.starts_with("_s") && raw.len() > 3 && raw.as_bytes()[2].is_ascii_alphanumeric()
    {
        recovered = format!("_${}", &raw[1..]);
        recovered.as_str()
    } else {
        raw
    };
    if !swift_names::is_swift_symbol(raw) && !raw.starts_with("_$s") && !raw.starts_with("$s") {
        return None;
    }
    if let Some(global) = swift_names::global(raw) {
        return Some(swift_global_spelling(&global));
    }
    if let Some(meta) = swift_names::metadata_accessor(raw) {
        return Some(format!("{}.self", short_type_path(&meta.type_path)));
    }
    if let Some(symbol) = swift_names::symbol(raw) {
        match symbol.kind {
            SwiftNameKind::Global => {
                let member = symbol.path.rsplit('.').next().unwrap_or(&symbol.path);
                return Some(member.to_owned());
            }
            SwiftNameKind::TypeMetadataAccessor
            | SwiftNameKind::TypeDescriptor
            | SwiftNameKind::Metadata => {
                let path = symbol.path.trim_end_matches(".typeMetadata");
                let path = path.trim_end_matches(".typeDescriptor");
                if !path.is_empty() {
                    return Some(format!("{}.self", short_type_path(path)));
                }
            }
            _ => {}
        }
    }
    if let Some(storage) = swift_static_storage(raw) {
        return Some(storage);
    }
    let crate::demangle_swift::Demangled::Full(text) = crate::demangle_swift::demangle(raw) else {
        return None;
    };
    for phrase in [
        "type metadata for ",
        "full type metadata for ",
        "nominal type descriptor for ",
        "metaclass for ",
        "type metadata accessor for ",
    ] {
        if let Some(ty) = text.strip_prefix(phrase) {
            let ty = ty.split(" (").next().unwrap_or(ty).trim();
            let ty = ty.strip_prefix("Swift.").unwrap_or(ty);
            let short = ty.rsplit('.').next().unwrap_or(ty);
            if !short.is_empty()
                && short
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Some(format!("{short}.self"));
            }
        }
    }
    let _ = depth;
    None
}

/// One-time initialization storage (`_$s8Module10OwnerC6shared_WZTv_`,
/// `..._Wz`): the module and type path columns and the stored member:
/// `Owner.shared`.
fn swift_static_storage(raw: &str) -> Option<String> {
    let body = raw.trim_start_matches('_').strip_prefix('$')?;
    let body = body.strip_prefix('s').or_else(|| body.strip_prefix('S'))?;
    let bytes = body.as_bytes();
    let mut parts: Vec<&str> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            break;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let length = body[start..index].parse::<usize>().ok()?;
        if length == 0 || length > 80 || index + length > bytes.len() {
            return None;
        }
        let word = &body[index..index + length];
        if !word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        parts.push(word);
        index += length;
        // Single-letter nominal type markers (`C` class, `V` struct, `O`
        // enum, `P` protocol) precede the next length-prefixed name.
        while index < bytes.len()
            && bytes[index].is_ascii_uppercase()
            && bytes.get(index + 1).is_some_and(u8::is_ascii_digit)
        {
            index += 1;
        }
        if bytes.get(index) == Some(&b'_') {
            break;
        }
    }
    if parts.len() < 2 {
        return None;
    }
    let member = parts.last()?;
    let owner_parts = &parts[1..parts.len() - 1];
    if owner_parts.is_empty() {
        return Some((*member).to_owned());
    }
    Some(format!("{}.{member}", owner_parts.join(".")))
}

fn swift_path(symbol: &SwiftSymbol) -> String {
    if symbol.context.is_empty() {
        symbol.name.clone()
    } else {
        format!("{}.{}", symbol.context.join("."), symbol.name)
    }
}

/// The Swift spelling of a printed mangled entity the emitter used as a
/// value (a call argument or a stored pointer), or `None`. The printed
/// name may have lost the `$` of `_$s` through the C identifier rules
/// (`_s8Dispatch0A3QoSV0B6SClassO13userInitiatedyA2EmFWC`); the `_$s`
/// spelling is reconstructed before the tables are asked.
///
/// * An enum case's constructor witness (`...FWC`) is the static
///   constructor function of that case: its value is the case reference
///   `DispatchQoS.QoSClass.userInitiated`.
/// * An application global or static-storage variable (`..._Wz`,
///   `..._WZ`, `..._WZTv_`) is spelled by the name layer (`Foo.shared`).
///
/// Anything the tables do not decode returns `None`, and the printed name
/// stays visible.
fn mangled_value_spelling(name: &str) -> Option<String> {
    // A printed enum case constructor identifier (the flattened
    // `c_identifier` of `enum case for ...`): the case's readable path.
    if let Some(spelled) = swift_names::printed_enum_case_path(name) {
        return Some(spelled);
    }
    if !name.starts_with("_s") || name.len() < 8 || name.len() > 400 {
        return None;
    }
    if !name.as_bytes()[2].is_ascii_alphanumeric() {
        return None;
    }
    if !name.is_ascii() {
        return None;
    }
    let raw = format!("_${}", &name[1..]);
    if let Some(path) = enum_case_witness_path(&raw) {
        return Some(path);
    }
    if name.ends_with("_Wz")
        || name.ends_with("_WZ")
        || name.contains("_WZTv_")
        || name.contains("_WZTv")
    {
        // A one-time initialization slot (`...shared_Wz`): the stored
        // member is the slot's Swift path (`Type.member`). The length-
        // prefixed column reader is tried first; the name layer's
        // `Type.member.onceToken` record is the fallback.
        if let Some(storage) = swift_static_storage(&raw) {
            return Some(storage);
        }
        if let Some(symbol) = swift_names::symbol(&raw)
            && symbol.kind == SwiftNameKind::Metadata
        {
            let stem = symbol
                .path
                .strip_suffix(".onceToken")
                .or_else(|| symbol.path.strip_suffix(".onceInitializer"))?;
            if let Some((owner, member)) = stem.rsplit_once('.') {
                return Some(format!("{}.{member}", short_type_path(owner)));
            }
            return Some(stem.to_owned());
        }
    }
    None
}

/// `enum case for M.Enum.case(Enum.Type) -> Enum` (the `WC` witness
/// `...FWC`) → `M.Enum.case` with the standard-library and Foundation
/// module columns dropped (`DispatchQoS.QoSClass.userInitiated`); `None`
/// for any other demangled text or for an unreadable path.
fn enum_case_witness_path(raw: &str) -> Option<String> {
    let crate::demangle_swift::Demangled::Full(text) = crate::demangle_swift::demangle(raw) else {
        return None;
    };
    let rest = text.strip_prefix("enum case for ")?;
    let signature = rest.find('(')?;
    let path = rest[..signature].trim();
    let path = path.strip_prefix("Swift.").unwrap_or(path);
    if path.is_empty() || path.len() > 160 || path.contains([' ', '\t', '\n']) {
        return None;
    }
    let mut parts = path.split('.');
    let module = parts.next()?;
    let tail: Vec<&str> = parts.collect();
    if tail.is_empty() || tail.len() > 8 {
        return None;
    }
    if !tail.iter().all(|part| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }) {
        return None;
    }
    let short_module = matches!(module, "Swift" | "Foundation" | "__C");
    if !short_module && (module.is_empty() || !module.starts_with(|c: char| c.is_ascii_uppercase()))
    {
        return None;
    }
    Some(tail.join("."))
}

/// The Columns of a readable Foundation call
/// (`Foundation_Data_write_to_Foundation_URL_options___C_..._throws`):
/// `Data.write`, with `__allocating_init`/`allocating_init` spelled
/// `init`. Other names stay `None`.
fn foundation_call(name: &str) -> Option<String> {
    let rest = name.strip_prefix("Foundation_")?;
    let columns: Vec<&str> = rest
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.len() < 2 {
        return None;
    }
    let receiver = columns[0];
    let method = columns[1];
    if !receiver.starts_with(|c: char| c.is_ascii_uppercase())
        || !receiver.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let method = if method == "allocating" || method == "init" {
        "init"
    } else if method.bytes().all(|b| b.is_ascii_alphanumeric()) {
        method
    } else {
        return None;
    };
    Some(format!("{receiver}.{method}"))
}

/// A retroactive extension method printed as
/// `_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString`:
/// the receiver type and the member:
/// `String.bridgeToObjectiveC`.
fn extension_call(name: &str) -> Option<String> {
    let rest = name
        .strip_prefix("static_extension_in_")
        .or_else(|| name.strip_prefix("_extension_in_"))?;
    let (left, right) = rest.split_once("__")?;
    // A Clang-imported class receiver is printed with its pseudo-module
    // (`__C_OS_dispatch_queue`): its columns are the class name itself.
    let receiver = if let Some(class) = left.strip_prefix("__C_") {
        if class.is_empty()
            || !class
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        class
    } else {
        let receiver = left.rsplit('_').next()?;
        if receiver.is_empty() || !receiver.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        receiver
    };
    let member = right.split("___").next()?;
    if member.is_empty()
        || !member
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || !member.starts_with(|c: char| c.is_ascii_lowercase())
    {
        return None;
    }
    Some(format!("{receiver}.{member}"))
}

/// A printed mangled symbol (`_s10Foundation4DataV15_RepresentationOWOe`)
/// recovered to `_$s...` and read through the Swift demangler. Value
/// witness operations (`outlined init with copy of X`, `outlined destroy
/// of X`, `outlined consume of X`) are spelled `X_copy`, `X_destroy`,
/// `X_consume`; anything else leaves the printed name.
fn reconstructed_swift(name: &str) -> Option<String> {
    if let Some(outlined) = outlined_member(name) {
        return Some(outlined);
    }
    let raw = format!("_${}", &name[1..]);
    if let Some(symbol) = swift_names::function(&raw) {
        return Some(swift_path(&symbol));
    }
    let crate::demangle_swift::Demangled::Full(text) = crate::demangle_swift::demangle(&raw) else {
        return None;
    };
    let (operation, rest) = if let Some(rest) = text.strip_prefix("outlined init with copy of ") {
        ("copy", rest)
    } else if let Some(rest) = text.strip_prefix("outlined destroy of ") {
        ("destroy", rest)
    } else if let Some(rest) = text.strip_prefix("outlined consume of ") {
        ("consume", rest)
    } else {
        return None;
    };
    let type_name = rest.trim();
    let type_name = type_name
        .strip_prefix("Swift.")
        .or_else(|| type_name.strip_prefix("Foundation."))
        .unwrap_or(type_name);
    let short = type_name.rsplit(['.', '<']).next()?.trim_end_matches('>');
    let short = short.trim_start_matches('_');
    if short.is_empty()
        || !short
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    Some(format!("{short}_{operation}"))
}

/// A printed mangled outlined value-witness helper
/// (`_s10FixtureApp0A6LayoutVWOc` = outlined init with copy of
/// `FixtureApp.LaunchLayout`, `...VWOh` destroy, `...WOe` consume): the
/// type name before the operation plus `_copy` / `_destroy` / `_consume`,
/// read from the mangled length-prefixed type column. The crate demangler
/// does not decode the outlined (`WO`) witness kind, so this reads the
/// last type column directly.
fn outlined_member(name: &str) -> Option<String> {
    let name = name.strip_suffix("Tm").unwrap_or(name);
    let (suffix, operation) = [
        ("WOc", "copy"),
        ("WOh", "destroy"),
        ("WOe", "consume"),
        ("WOi", "initialize"),
        ("WOx", "destroy"),
    ]
    .iter()
    .find(|(suffix, _)| name.ends_with(suffix))?;
    let prefix = &name[..name.len() - suffix.len()];
    let bytes = prefix.as_bytes();
    // One or two trailing marker letters (`V` structure, `O` enum) follow
    // the type column; try each trim and look for a digit run whose value
    // is the length of the word after it ending at the trim point.
    let mut end = bytes.len();
    for _ in 0..=4 {
        if end == 0 {
            return None;
        }
        let mut start = 0usize;
        while start < end {
            if !bytes[start].is_ascii_digit() {
                start += 1;
                continue;
            }
            let digits_start = start;
            let mut digits_end = start;
            while digits_end < end && bytes[digits_end].is_ascii_digit() {
                digits_end += 1;
            }
            if let Ok(length) = prefix[digits_start..digits_end].parse::<usize>()
                && (2..=40).contains(&length)
                && digits_end + length == end
            {
                let word = &prefix[digits_end..end];
                if word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                {
                    let word = word.trim_start_matches('_');
                    if !word.is_empty() {
                        return Some(format!("{word}_{operation}"));
                    }
                }
            }
            start = digits_end;
        }
        // Strip one trailing marker letter and try again.
        if bytes[end - 1].is_ascii_uppercase() {
            end -= 1;
        } else {
            return None;
        }
    }
    None
}

/// A readable Swift callable identifier printed by the name layer:
/// `Owner_member`, `Owner_member_closureN` or `Owner_member_forwarder`.
/// Only when the first column is the function's own class (the only
/// owner column the function's own symbol proves) is it spelled as a
/// Swift path: `Owner.member`; the function's own class is `Self.member`
/// in the Swift source. Other columns stay as printed.
fn readable_call(name: &str, facts: &Facts<'_>) -> Option<String> {
    let (owner_run, member) = name.split_once('_')?;
    if owner_run.is_empty() || member.is_empty() || member.len() > 120 {
        return None;
    }
    if !owner_run.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    if !owner_run.bytes().all(|b| b.is_ascii_alphanumeric())
        || !member.starts_with(|c: char| c.is_ascii_lowercase())
        || !member.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    // The function's own class: `Self.member`; another class's readable
    // identifier: `Owner.member` (the name layer's own columns).
    if facts.entry.symbol.context.last().map(String::as_str) == Some(owner_run) {
        Some(format!("Self.{member}"))
    } else {
        Some(format!("{owner_run}.{member}"))
    }
}

/// The readable member of a standard-library or Foundation call printed
/// from a generic mangled symbol.
fn stdlib_member(name: &str) -> Option<String> {
    // A value-witness outlined operation (`...WOc`, `...WOhTm`) is named
    // by the outlined-member reader; the generic type-column fallback must
    // not turn its type word (`FixtureApp`) into a call name.
    let core = name.strip_suffix("Tm").unwrap_or(name);
    if core.len() >= 3
        && core.as_bytes()[core.len() - 3] == b'W'
        && core.as_bytes()[core.len() - 2] == b'O'
    {
        return None;
    }
    // Lazy/direct protocol witness table accessors (`...Wl`, `...WL`) are
    // named by the runtime table, not by the generic type columns.
    if core.ends_with("Wl") || core.ends_with("WL") {
        return None;
    }
    let member = if let Some(rest) = name.strip_prefix("static_Swift_") {
        let (_, rest) = rest.split_once("__")?;
        rest.split("___").next()?
    } else if let Some(rest) = name.strip_prefix("Swift__") {
        rest.split("__").next()?
    } else if let Some(rest) = name.strip_prefix("Swift_") {
        rest.split('_').nth(1)?
    } else if let Some(rest) = name.strip_prefix("_sSlsE") {
        stdlib_after_columns(rest)?
    } else if let Some(rest) = name.strip_prefix("_sSa") {
        stdlib_after_columns(rest)?
    } else if let Some(rest) = name.strip_prefix("_ss") {
        stdlib_after_columns(rest)?
    } else if let Some(rest) = name.strip_prefix("_sS") {
        stdlib_after_columns(rest)?
    } else {
        return None;
    };
    let member = member.trim_matches('_');
    if member.is_empty()
        || member.len() > 40
        || member.starts_with(|c: char| c.is_ascii_digit())
        || !member
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    Some(member.to_owned())
}

/// After a generic mangling's type columns, the member column: the first
/// length-prefixed word of at least three characters that starts
/// lowercase or with `_` and a lowercase letter
/// (`8setValue`, `4find`, `15replaceSubrange`, `21_copySequenceContents`);
/// a type column (`_NativeDictionary`, `__RawDictionaryStorage`,
/// `_ArrayBufferProtocol`) is skipped. When there is no member column
/// (a value-witness or enum-case mangling), the first type word of at
/// least three uppercase letters (`Iterator`, `Variant`) stands in.
fn stdlib_after_columns(rest: &str) -> Option<&str> {
    let bytes = rest.as_bytes();
    let mut fallback: Option<&str> = None;
    let mut index = 0usize;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let digits = &rest[start..index];
        let Ok(length) = digits.parse::<usize>() else {
            continue;
        };
        if !(3..=40).contains(&length) || index + length > bytes.len() {
            continue;
        }
        let word = &rest[index..index + length];
        if !word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || !word.bytes().any(|b| b.is_ascii_alphabetic())
        {
            index += 1;
            continue;
        }
        index += length;
        let trimmed = word.trim_start_matches('_');
        let first = trimmed.bytes().next();
        if word.starts_with(|c: char| c.is_ascii_lowercase())
            || word.starts_with('_') && first.is_some_and(|b| b.is_ascii_lowercase())
        {
            return Some(trimmed);
        }
        let uppercase_word = word.starts_with(|c: char| c.is_ascii_uppercase())
            || word.starts_with('_') && first.is_some_and(|b| b.is_ascii_uppercase());
        if uppercase_word
            && fallback.is_none()
            && word.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
            && word.len() >= 5
        {
            fallback = Some(trimmed);
        }
    }
    fallback
}

// ---------------------------------------------------------------------------
// Objective-C messages
// ---------------------------------------------------------------------------

/// `objc_msgSend(recv, "sel", a, b)` and selector stubs (`objc_msgSend_sel`,
/// or `objc_msgSend_sel_` with the trailing underscore kept) with a
/// receiver class the analysis knows and an SDK declaration become Swift
/// member calls; a stub's selector is the recovered one when the analysis
/// names it, else the identifier's underscores read as the selector's
/// colons. Anything the tables do not settle keeps its Swift member
/// spelling or stays as printed.
fn rewrite_messages(text: &str, facts: &Facts<'_>) -> String {
    if !text.contains("objc_msgSend") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find("objc_msgSend") {
        let start = cursor + offset;
        out.push_str(&text[cursor..start]);
        let bytes = text.as_bytes();
        let mut end_name = start + "objc_msgSend".len();
        while end_name < bytes.len()
            && (bytes[end_name].is_ascii_alphanumeric() || bytes[end_name] == b'_')
        {
            end_name += 1;
        }
        let name = &text[start..end_name];
        let Some(open) = text[end_name..].find('(').map(|at| end_name + at) else {
            out.push_str(name);
            cursor = end_name;
            continue;
        };
        let Some(len) = matching_close(&text[open + 1..]) else {
            out.push_str(name);
            cursor = end_name;
            continue;
        };
        let close = open + 1 + len;
        let args_text = &text[open + 1..close - 1];
        if let Some(rendered) = render_send(name, args_text, facts) {
            out.push_str(&rendered);
        } else {
            out.push_str(&text[start..close]);
        }
        cursor = close;
    }
    out.push_str(&text[cursor..]);
    out
}

fn render_send(name: &str, args_text: &str, facts: &Facts<'_>) -> Option<String> {
    // Emitter notes (`/* inferred receiver */`, `/* arguments inferred */`,
    // `/* ... argument count unknown */`) annotate the printed call, not its
    // Swift form: strip them here too, so a send rendered outside the line
    // pass carries the printed arguments, not the notes.
    let cleaned_args = strip_emitter_notes(args_text);
    let args = split_args(&cleaned_args);
    // A super send (`objc_msgSendSuper2(&super_struct, "sel", ...)`) is a
    // Swift `super.method(...)` call: the super struct is not printed.
    let super_send = matches!(name, "objc_msgSendSuper2" | "objc_msgSendSuper");
    if super_send {
        let selector = args.get(1).and_then(|arg| string_literal(arg));
        let call_args: Vec<&String> = args.iter().skip(2).collect();
        if let Some(selector) = selector {
            let known = true;
            if let Some(rendered) = mechanical_send("super", &selector, &call_args, known) {
                return Some(rendered);
            }
        }
        return None;
    }
    let (candidates, receiver_index, first_arg) = if matches!(
        name,
        "objc_msgSend_stret" | "objc_msgSend_fpret" | "objc_msgSend_fp2ret"
    ) || name == "objc_msgSend"
    {
        let selector_index = if name == "objc_msgSend_stret" {
            2usize
        } else {
            1usize
        };
        let receiver_index = if name == "objc_msgSend_stret" {
            1usize
        } else {
            0usize
        };
        let selector = args
            .get(selector_index)
            .and_then(|arg| string_literal(arg).or_else(|| selector_global(arg, facts)));
        let candidates = match selector {
            Some(selector) => vec![selector],
            None => facts
                .line_sends
                .borrow()
                .first()
                .map(|fact| fact.selector.clone())
                .into_iter()
                .collect(),
        };
        (candidates, receiver_index, selector_index + 1)
    } else if let Some(stub) = name.strip_prefix("objc_msgSend_") {
        (stub_selectors(stub, facts), 0usize, 1usize)
    } else {
        return None;
    };
    if candidates.is_empty() {
        return None;
    }
    let printed_receiver = args.get(receiver_index)?.trim();
    if printed_receiver.is_empty() {
        return None;
    }
    // A receiver that is the imported global pointer itself (printed as
    // `(&NSApp).pointee` or `*(uint64_t*)&NSApp`) is spelled by the
    // global's name in the Swift call; a class-reference global with its
    // class comment (`g_100053318 /* NSMenu */`) is the metatype
    // `NSMenu.self`; a local holding a class object (`let v12 =
    // objc_opt_self(...)`) is that class's metatype; and the self register
    // (`r13` / `x20`) is `self`.
    let receiver = if let Some((global, _class)) = receiver_global(printed_receiver) {
        global
    } else if let Some(class) = class_reference_name(printed_receiver) {
        format!("{class}.self")
    } else if printed_receiver == facts.self_register {
        "self".to_owned()
    } else {
        printed_receiver.to_owned()
    };
    // A class object receiver (`NSMenuItem.self`) takes the class's class
    // methods; the name printed for the class method is the Swift
    // initializer or a `Class.staticMethod` call.
    let class_receiver = printed_receiver
        .split_once("/* ")
        .and_then(|(_, rest)| rest.split(" */").next().map(str::trim))
        .map(str::to_owned)
        .or_else(|| facts.class_vars.get(printed_receiver).cloned());
    let call_args: Vec<&String> = args
        .iter()
        .skip(first_arg)
        .filter(|arg| !facts.suppress_globals.contains(arg.trim()))
        .filter(|arg| !is_folded_constant(arg))
        .collect();
    // A send of the line's printed calls: the receiver facts of the call
    // matched by its selector and receiver text (several sends in one
    // function may share a selector with different receiver classes).
    let mut line_fact = None;
    for selector in &candidates {
        let at = {
            let sends = facts.line_sends.borrow();
            sends
                .iter()
                .position(|fact| fact.selector == *selector)
                .or_else(|| {
                    sends
                        .iter()
                        .position(|fact| stub_selector_matches(&fact.selector, selector))
                })
        };
        if let Some(at) = at {
            line_fact = Some(facts.line_sends.borrow_mut().remove(at));
            break;
        }
    }
    for selector in &candidates {
        let class = line_fact
            .as_ref()
            .filter(|fact| fact.selector == *selector)
            .and_then(|fact| fact.class.clone())
            .or_else(|| facts.send_fact_class(selector).map(str::to_owned))
            .or_else(|| class_receiver.clone())
            .or_else(|| facts.instance_vars.get(printed_receiver).cloned())
            .or_else(|| facts.instance_vars.get(receiver.as_str()).cloned())
            .or_else(|| facts.send_class(selector).map(str::to_owned))
            .or_else(|| facts.import_vars.get(receiver.as_str()).cloned())
            .or_else(|| facts.import_vars.get(printed_receiver).cloned())
            .or_else(|| facts.class_vars.get(receiver.as_str()).cloned())
            .or_else(|| receiver_global_class(printed_receiver));
        let Some(class) = class else {
            continue;
        };
        // A class object held in a local prints as its class: a class
        // method on `v12 = NSMenuItem.self` is `NSMenuItem.separatorItem()`.
        let is_class_method = line_fact
            .as_ref()
            .filter(|fact| fact.selector == *selector)
            .map(|fact| fact.class_method)
            .or_else(|| facts.send_fact_class_method(selector))
            .unwrap_or(false);
        let receiver = if is_class_method && facts.class_vars.contains_key(printed_receiver) {
            class.clone()
        } else {
            receiver.clone()
        };
        let Some(form) = swift_expr::objc_selector_swift(&class, selector) else {
            continue;
        };
        let rendered = match form {
            SwiftSelectorForm::Getter { property, .. } => {
                if call_args.is_empty() {
                    Some(format!("{receiver}.{property}"))
                } else {
                    None
                }
            }
            SwiftSelectorForm::Setter { property, .. } => {
                // A two-double struct property setter (`setAnchorPoint:`,
                // `setFrameSize:`) passes its point or size in two XMM
                // registers: the printed float bank holds both halves and
                // they group into the Swift struct initializer. A missing
                // half keeps every recovered half and marks the other.
                let declared = declared_parameter_types(&class, is_class_method, selector);
                let struct_ty = declared.first().copied().and_then(swift_struct_type);
                let floats: Vec<&String> = call_args
                    .iter()
                    .filter(|arg| is_float_lane_argument(arg))
                    .copied()
                    .collect();
                let integers: Vec<&String> = call_args
                    .iter()
                    .filter(|arg| !is_float_lane_argument(arg))
                    .copied()
                    .collect();
                if let Some(ty) = struct_ty
                    && integers.is_empty()
                    && floats.len() <= 2
                    && (call_args.is_empty() || !floats.is_empty())
                {
                    let low = floats.first().copied();
                    let high = floats.get(1).copied();
                    let value = (low.is_some() || high.is_some())
                        .then(|| struct_initializer_arguments(ty, &[low, high]))
                        .unwrap_or_else(|| "/* arguments not recovered */".to_owned());
                    Some(format!("{receiver}.{property} = {value}"))
                } else if call_args.len() == 1 {
                    Some(format!("{receiver}.{property} = {}", call_args[0]))
                } else {
                    None
                }
            }
            SwiftSelectorForm::Method { name, labels, .. } => Some(render_method_send_typed(
                &receiver,
                &name,
                &labels,
                selector,
                &call_args,
                &declared_parameter_types(&class, is_class_method, selector),
            )),
        };
        if rendered.is_some() {
            return rendered;
        }
    }
    // The SDK table or receiver analysis did not settle this send: the
    // selector's own pieces still give Swift member-call syntax
    // (`setAlphaValue:` → `.set(alphaValue: ...)`), and a plain selector
    // is its member (`v.layer`, `with.locationInWindow`). A receiver that
    // is a parameter name (`with`) is a known local.
    let known_receiver = printed_receiver == facts.self_register
        || printed_receiver == "self"
        || printed_receiver.starts_with("self.")
        || facts
            .param_names
            .values()
            .any(|name| name == printed_receiver)
        || facts.instance_vars.contains_key(printed_receiver)
        || facts.instance_vars.contains_key(receiver.as_str())
        || facts.class_vars.contains_key(printed_receiver)
        || facts.import_vars.contains_key(receiver.as_str())
        || facts.param_names.contains_key(printed_receiver)
        || facts.param_names.contains_key(receiver.as_str())
        || facts
            .param_names
            .values()
            .any(|name| name == receiver.as_str())
        || facts.locals.contains_key(printed_receiver)
        || facts.locals.contains_key(receiver.as_str())
        || line_fact.as_ref().is_some_and(|fact| fact.class.is_some());
    for selector in &candidates {
        if let Some(rendered) = mechanical_send(&receiver, selector, &call_args, known_receiver) {
            return Some(rendered);
        }
    }
    None
}

/// The declared parameter types (`objc_api` spelling) of the SDK selector
/// `selector` on `class` or its nearest declared ancestor: the class's own
/// row for `is_class_method`, the instance row otherwise. Empty when the
/// table has no row or the types are not exposed.
fn declared_parameter_types(
    class: &str,
    is_class_method: bool,
    selector: &str,
) -> Vec<&'static str> {
    objc_api::method(class, is_class_method, selector)
        .map(|method| method.arguments.to_vec())
        .unwrap_or_default()
}

/// The declared parameter types of `selector` when the built-in SDK table
/// states the same list on every row of `is_class_method`'s kind that
/// declares it, regardless of which class the receiver is: a selector the
/// table declares once (`convertPoint:fromView:` on NSView only) has one
/// declared parameter order. Returns `None` when no row of that kind
/// declares the selector; `Some(None)` when two rows disagree in count or
/// types (the parameter order is then unknown, and the printed
/// register-bank order stands); `Some(Some(list))` when they agree.
///
/// Used when the receiver's class is not settled (a Swift `self` send,
/// whose class the Objective-C metadata names only under its mangled
/// runtime name): the SDK declaration still proves the float bank's
/// parameter order, the same evidence `calls::sdk_selector_parameters`
/// rests on.
fn declared_parameter_types_any_class(
    selector: &str,
    is_class_method: bool,
) -> Option<Option<Vec<&'static str>>> {
    let mut found: Option<&'static [&'static str]> = None;
    let mut conflict = false;
    for method in objc_api::all_methods()
        .iter()
        .filter(|method| method.selector == selector && method.class_method == is_class_method)
    {
        match found {
            Some(previous) if previous != method.arguments => conflict = true,
            _ => found = Some(method.arguments),
        }
    }
    if conflict {
        // Rows of this kind exist and disagree: do not fall through to the
        // other kind's rows, which describe different methods.
        return Some(None);
    }
    found.map(|arguments| Some(arguments.to_vec()))
}

/// The Swift spelling of a two-double SDK struct parameter type: `NSPoint`
/// and `CGPoint` → `CGPoint`; `NSSize` and `CGSize` → `CGSize`. `None` for
/// any other type (a 32-byte `NSRect`/`CGRect` is passed in memory on
/// System V, not in the XMM bank, and stays integer-class).
fn swift_struct_type(name: &str) -> Option<&'static str> {
    match name.trim() {
        "NSPoint" | "CGPoint" => Some("CGPoint"),
        "NSSize" | "CGSize" => Some("CGSize"),
        _ => None,
    }
}

/// Whether a printed call argument is a floating-point-lane value: it
/// carries an XMM/V lane label (`/*xmm0*/ v1`, `/*double*/ ...`,
/// `/*v0*/ ...`), a wrapped double literal/ternary (`Double(bitPattern:
/// ...)`), a bare decimal literal (`0.14`), or a result-register
/// placeholder (`result_xmm0`, `result_v0`, `result_x1`). Such an
/// argument names a floating-point register slot; an integer argument
/// (`0`, a local, a view pointer) does not.
fn is_float_lane_argument(arg: &str) -> bool {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut rest = trimmed;
    while let Some(start) = rest.find("/*") {
        let Some(close) = rest[start + 2..].find("*/") else {
            break;
        };
        if is_double_lane(rest[start + 2..start + 2 + close].trim()) {
            return true;
        }
        rest = &rest[start + 2 + close + 2..];
    }
    if trimmed.contains("bitPattern:") || is_decimal_literal(trimmed) {
        return true;
    }
    if let Some(register) = trimmed.strip_prefix("result_") {
        return register.starts_with("xmm")
            || register.starts_with('v')
            || register.starts_with('d')
            || register.starts_with('s');
    }
    false
}

/// Whether `text` is a plain decimal floating literal (`0.14`, `-1.0`,
/// `2.5e-3`): parses as a finite number and contains a decimal point.
fn is_decimal_literal(text: &str) -> bool {
    text.contains('.') && !text.contains([' ', ',', '(', ')']) && text.parse::<f64>().is_ok()
}

/// The kind of a declared SDK parameter type for placing the printed call
/// arguments: a two-double aggregate (`NSPoint`/`CGPoint`, `NSSize`/`CGSize`),
/// a scalar floating-point type (`CGFloat`, `double`, `NSTimeInterval`),
/// or an integer-class parameter (everything else, including any pointer).
fn declared_parameter_kind(ty: &str) -> DeclaredParameterKind {
    let ty = ty.trim();
    if ty.ends_with('*') {
        return DeclaredParameterKind::Integer;
    }
    if swift_struct_type(ty).is_some() {
        return DeclaredParameterKind::FloatPair;
    }
    if matches!(
        ty,
        "CGFloat" | "float" | "double" | "NSTimeInterval" | "NSFontWeight" | "NSFontWidth"
    ) {
        return DeclaredParameterKind::Float;
    }
    DeclaredParameterKind::Integer
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeclaredParameterKind {
    Integer,
    Float,
    /// A two-double aggregate passed in two consecutive XMM registers.
    FloatPair,
}

/// Pair a struct's printed arguments into one initializer:
/// `CGPoint(x: low, y: high)`, `CGSize(width: low, height: high)`. A
/// missing half keeps `/* arguments not recovered */`, so an unrecovered
/// high register is never invented.
fn struct_initializer_arguments(ty: &'static str, args: &[Option<&String>]) -> String {
    let field_names: &[&str] = match ty {
        "CGPoint" => &["x", "y"],
        "CGSize" => &["width", "height"],
        _ => return "/* arguments not recovered */".to_owned(),
    };
    if args.iter().all(Option::is_none) {
        return "/* arguments not recovered */".to_owned();
    }
    let mut parts = Vec::with_capacity(field_names.len());
    for (index, field) in field_names.iter().enumerate() {
        match args.get(index).copied().flatten() {
            Some(arg) => parts.push(format!("{field}: {arg}")),
            None => parts.push(format!("{field}: /* arguments not recovered */")),
        }
    }
    format!("{ty}({})", parts.join(", "))
}

fn render_method_send_typed(
    receiver: &str,
    name: &str,
    labels: &[String],
    selector: &str,
    call_args: &[&String],
    declared: &[&'static str],
) -> String {
    let arity = selector.matches(':').count();
    // A Non-property `setX:` method imports into Swift as `setX(_:)`:
    // the base name is the whole selector stem, not the bridging `set`
    // word, and the argument is unlabeled (`setActivationPolicy(0)`).
    if arity == 1
        && name == "set"
        && let Some(stem) = selector.strip_suffix(':')
        && let Some(rest) = stem.strip_prefix("set")
        && rest.starts_with(|c: char| c.is_ascii_uppercase())
        && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        let mut call = format!("{receiver}.{stem}(");
        if let Some(arg) = call_args.first() {
            call.push_str(arg);
        } else {
            call.push_str("/* arguments not recovered */");
        }
        call.push(')');
        return call;
    }
    // `setVerb:` methods (not properties) take their argument unlabeled in
    // Swift (`setActivationPolicy(_:)`); the mechanical bridging labels
    // would repeat the verb's noun.
    let mut labels = labels.to_vec();
    if arity == 1
        && let Some(noun) = name.strip_prefix("set")
        && !noun.is_empty()
    {
        let noun_label = lower_first_letter(noun);
        if labels.first().map(String::as_str) == Some(noun_label.as_str()) {
            labels = vec!["_".to_owned()];
        }
    }
    // The printed arguments follow the call-site register bank order
    // (`rdx` integer arguments, then `xmm0..` float registers), not
    // necessarily the selector's declared parameter order. When the SDK
    // declares a parameter list with a floating-point or two-double
    // aggregate parameter, reorder the printed arguments to that order:
    // float-lane arguments fill the declared float and aggregate
    // parameters (a pair consumes two consecutive values), and the
    // remaining arguments fill the integer-class parameters in order. A
    // parameter with no recovered value keeps the `/* arguments not
    // recovered */` marker rather than taking another parameter's argument.
    let ordered = (declared.len() == arity)
        .then(|| ordered_declared_arguments(&call_args, declared))
        .flatten();
    let mut call = format!("{receiver}.{name}(");
    for index in 0..arity {
        if index > 0 {
            call.push_str(", ");
        }
        let label = labels.get(index).map(String::as_str).unwrap_or("_");
        if label != "_" && !label.is_empty() {
            call.push_str(label);
            call.push_str(": ");
        }
        let value = match &ordered {
            Some(entries) => entries[index].as_deref(),
            None => call_args.get(index).map(|arg| arg.as_str()),
        };
        match value {
            Some(arg) => call.push_str(arg),
            // The emitter recovered fewer arguments than the selector's
            // colons: the call is shown with the missing argument marked,
            // not dropped.
            None => call.push_str("/* arguments not recovered */"),
        }
    }
    call.push(')');
    call
}

/// Place the printed call arguments in the selector's declared parameter
/// order when the SDK table declares a parameter list that holds a
/// floating-point or two-double aggregate parameter; a struct parameter's
/// two float values are grouped into one Swift initializer
/// (`CGPoint(x: ..., y: ...)`, `CGSize(width: ..., height: ...)`).
///
/// The float bank is in register order (`xmm0..`, `v0..`), and the
/// selector consumes XMM registers for its floating parameters in declared
/// order, so the first float-lane argument is the first declared floating
/// parameter's value. A parameter with no recovered value becomes `None`
/// (the renderer prints the missing-argument marker). Returns `None` when
/// the declarations leave the printed list undecidable: a list with more
/// arguments of one bank than the declarations have slots for, or a
/// declaration with no floating parameter (the printed order already
/// matches).
fn ordered_declared_arguments(
    call_args: &[&String],
    declared: &[&'static str],
) -> Option<Vec<Option<String>>> {
    let kinds: Vec<DeclaredParameterKind> = declared
        .iter()
        .map(|ty| declared_parameter_kind(ty))
        .collect();
    if kinds
        .iter()
        .all(|kind| *kind == DeclaredParameterKind::Integer)
    {
        return None;
    }
    let float_slots: usize = kinds
        .iter()
        .map(|kind| match kind {
            DeclaredParameterKind::Integer => 0,
            DeclaredParameterKind::Float => 1,
            DeclaredParameterKind::FloatPair => 2,
        })
        .sum();
    let integer_slots = kinds
        .iter()
        .filter(|kind| **kind == DeclaredParameterKind::Integer)
        .count();
    let floats: Vec<&String> = call_args
        .iter()
        .filter(|arg| is_float_lane_argument(arg))
        .copied()
        .collect();
    let integers: Vec<&String> = call_args
        .iter()
        .filter(|arg| !is_float_lane_argument(arg))
        .copied()
        .collect();
    if floats.len() > float_slots || integers.len() > integer_slots {
        return None;
    }
    let mut out = Vec::with_capacity(kinds.len());
    let (mut float_at, mut integer_at) = (0usize, 0usize);
    for (index, kind) in kinds.iter().enumerate() {
        match kind {
            DeclaredParameterKind::Integer => {
                out.push(integers.get(integer_at).map(|arg| (*arg).clone()));
                integer_at += 1;
            }
            DeclaredParameterKind::Float => {
                out.push(floats.get(float_at).map(|arg| (*arg).clone()));
                float_at += 1;
            }
            DeclaredParameterKind::FloatPair => {
                let ty = swift_struct_type(declared[index])?;
                let low = floats.get(float_at).copied();
                let high = floats.get(float_at + 1).copied();
                float_at += 2;
                out.push(
                    (low.is_some() || high.is_some())
                        .then(|| struct_initializer_arguments(ty, &[low, high])),
                );
            }
        }
    }
    Some(out)
}

/// Whether a printed argument is an integer constant the emitter folded
/// out of an argument's original value (`0x100000000000001b`, or a
/// two-word small-string literal `0x9788e520, 0xa400000000000000` — each
/// word separately): such a word is not the Swift source value and is
/// dropped from a Swift method call rather than printed as an argument.
fn is_folded_constant(arg: &str) -> bool {
    let arg = arg.trim();
    if let Some(hex) = arg.strip_prefix("0x").or_else(|| arg.strip_prefix("0X")) {
        return !hex.is_empty() && hex.len() >= 9 && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

/// Swift member-call syntax from a selector alone, for a send whose class
/// or SDK declaration is unknown. A zero-argument selector is its member
/// (`v.layer`); a selector with arguments becomes the bridging method call
/// (`recv.set(alphaValue: arg)`).
fn mechanical_send(
    receiver: &str,
    selector: &str,
    call_args: &[&String],
    known_receiver: bool,
) -> Option<String> {
    if receiver.is_empty() || selector.is_empty() {
        return None;
    }
    // A fresh stack-slot receiver (`*(uint64_t*)(rsp - 0x68)` at the C
    // emitter, or the already simplified `(rsp - 0x68).pointee`) is the
    // slot read like any other expression: its member call is reached
    // through the same plain-member branch.
    let receiver = normalized_send_receiver(receiver);
    if !selector.contains(':') {
        let _ = known_receiver;
        return call_args
            .is_empty()
            .then(|| format!("{receiver}.{selector}"));
    }
    let name = swift_expr::swift_base_name(selector);
    let labels = swift_expr::swift_labels(selector);
    // No receiver class settled this send (a Swift `self` send, or a
    // receiver whose class the metadata does not name): the SDK table's
    // selector-wide declaration still proves the declared parameter order
    // when every row of the receiver's kind agrees on it. Without a class
    // the instance rows are tried first (the common case); the class rows
    // apply only when no instance row declares the selector. Conflicting
    // rows leave the declaration empty and the printed order stands.
    let declared: Vec<&'static str> = match declared_parameter_types_any_class(selector, false) {
        Some(conflicting_or_agreed) => conflicting_or_agreed.unwrap_or_default(),
        None => declared_parameter_types_any_class(selector, true)
            .flatten()
            .unwrap_or_default(),
    };
    Some(render_method_send_typed(
        &receiver, &name, &labels, selector, call_args, &declared,
    ))
}

/// A message receiver as the member call spells it: a fresh stack-slot
/// pointee receiver (`*(uint64_t*)(rsp - 0x68)`) is the slot read
/// (`(rsp - 0x68).pointee`, the same spelling the rest of the expression
/// pass produces). Any other receiver is kept as it is.
fn normalized_send_receiver(receiver: &str) -> String {
    let receiver = receiver.trim();
    for prefix in ["*(uint64_t*)", "*(uint64_t *)"] {
        if let Some(rest) = receiver.strip_prefix(prefix)
            && rest.starts_with('(')
            && matching_close(&rest[1..]) == Some(rest.len() - 1)
        {
            return format!("{rest}.pointee");
        }
    }
    receiver.to_owned()
}

fn lower_first_letter(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_lowercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

/// The imported global object pointer a receiver expression names
/// (`(&NSApp).pointee`, `*(uint64_t*)&NSApp`, `NSApp`, `(&kFoo)`): its
/// printed name and the Objective-C class the declaration table gives it.
fn receiver_global(receiver: &str) -> Option<(String, String)> {
    let receiver = receiver.trim();
    if let Some(class) = global_object_class(receiver) {
        return Some((receiver.to_owned(), class));
    }
    let at = receiver.find('&')?;
    let after = &receiver[at + 1..];
    let end = after
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(after.len());
    let name = &after[..end];
    if name.is_empty() {
        return None;
    }
    let class = global_object_class(name)?;
    Some((name.to_owned(), class))
}

fn receiver_global_class(receiver: &str) -> Option<String> {
    receiver_global(receiver).map(|(_, class)| class)
}

/// The Objective-C class a printed class-reference argument names: the
/// emitter's class-reference comment (`g_100053318 /* NSMenu */` →
/// `NSMenu`) or an imported class-name past the argument.
fn class_reference_name(arg: &str) -> Option<String> {
    let arg = arg.trim();
    let class = if let Some((_, rest)) = arg.split_once("/* ") {
        rest.split(" */").next()?.trim()
    } else {
        let name = arg.rsplit('_').next()?;
        // `objc_class_ref_NSApplication`-style spelled names are not
        // printed by the emitter; only a clean class name is accepted.
        let _ = name;
        return None;
    };
    (!class.is_empty()
        && class.len() <= 80
        && class.starts_with(|c: char| c.is_ascii_uppercase())
        && class
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then(|| class.to_owned())
}

/// Candidate selector strings of `objc_msgSend_<stub>` calls, in priority
/// order: first the selectors the receiver analysis recovered for this
/// function whose stub identifier is `stub` (the image's selector table
/// answered `objc_selector` for the stub's address — evidence, not a
/// guess), then the spellings reconstructed from the identifier itself.
fn stub_selectors(stub: &str, facts: &Facts<'_>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |value: String| {
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    };
    let line_selectors: Vec<String> = facts
        .line_sends
        .borrow()
        .iter()
        .map(|fact| fact.selector.clone())
        .collect();
    for selector in line_selectors
        .iter()
        .chain(facts.send_facts.iter().map(|fact| &fact.selector))
        .chain(facts.sends.keys())
    {
        if stub_names_selector(stub, selector) {
            push(selector.clone());
        }
    }
    for selector in stub_selector_candidates(stub) {
        push(selector);
    }
    out
}

/// Candidate selectors a printed selector-stub identifier can spell.
///
/// The arm64 `objc_msgSend$<selector>` stub is printed as a C identifier
/// (`callees::c_identifier`): each ':' of the selector becomes '_' (runs
/// collapse), and a selector ending in ':' loses the final '_' because the
/// raw symbol ends in ':' rather than '_'. A table name may keep the
/// trailing '_' (`objc_msgSend_setDelegate_`). Both spellings reconstruct
/// the same way: internal '_' are colons and the trailing '_', when
/// present, is the selector's final colon:
///
/// * `initWithTitle_action_keyEquivalent` / `..._` →
///   `initWithTitle:action:keyEquivalent:`;
/// * `setRowSpacing_` → `setRowSpacing:`;
/// * a name without '_' is a zero-argument selector (`locationInWindow`),
///   unless it has the Objective-C setter spelling (`setTitle`), which the
///   printer produces from `setTitle:` once the trailing '_' is dropped.
///
/// The full unsplit form stays a later candidate too (a selector segment
/// may itself contain '_'); the receiver facts of [`stub_selectors`] come
/// before any of these when they name the selector.
fn stub_selector_candidates(stub: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |value: String| {
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    };
    // A printed duplicate-stub suffix (`_2`): the digits after the trailing
    // underscore are not part of the selector. Digits of a selector that
    // ends in a number (`setLevel2`) are kept.
    let cut = stub.trim_end_matches(|c: char| c.is_ascii_digit());
    let stub = if cut.len() < stub.len() && cut.ends_with('_') {
        cut
    } else {
        stub
    };
    if stub.is_empty() {
        return out;
    }
    let trailing = stub.ends_with('_');
    let core = if trailing {
        &stub[..stub.len() - 1]
    } else {
        stub
    };
    if core.is_empty() {
        return out;
    }
    if core.contains('_') {
        let segments: Vec<&str> = core
            .split('_')
            .filter(|segment| !segment.is_empty())
            .collect();
        if !segments.is_empty() {
            let mut restored = segments.join(":");
            restored.push(':');
            push(restored);
        }
        push(format!("{core}:"));
        if !trailing {
            push(core.to_owned());
        }
    } else if trailing {
        push(format!("{core}:"));
    } else if setter_selector_name(core) {
        push(format!("{core}:"));
        push(core.to_owned());
    } else {
        push(core.to_owned());
        push(format!("{core}:"));
    }
    out
}

/// Whether `name` is the identifier of an Objective-C setter selector
/// (`setRowSpacing` for `setRowSpacing:`, `setTitle` for `setTitle:`).
fn setter_selector_name(name: &str) -> bool {
    name.strip_prefix("set").is_some_and(|rest| {
        !rest.is_empty()
            && rest.starts_with(|c: char| c.is_ascii_uppercase())
            && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Whether a printed stub identifier `stub` is the identifier spelling of
/// the recovered selector `selector`: its colons become underscores (runs
/// collapse) and a trailing underscore may be present or dropped.
fn stub_names_selector(stub: &str, selector: &str) -> bool {
    let normalize = |text: &str| -> String {
        let mut out = String::new();
        for c in text.chars() {
            if c == ':' || c == '_' {
                if !out.ends_with('_') {
                    out.push('_');
                }
            } else if c.is_ascii_alphanumeric() {
                out.push(c);
            } else if !out.ends_with('_') {
                out.push('_');
            }
        }
        out.trim_end_matches('_').to_owned()
    };
    let stub_norm = normalize(stub);
    if stub_norm.is_empty() {
        return false;
    }
    if normalize(selector) == stub_norm {
        return true;
    }
    // A duplicate-stub suffix `_<digits>` after the identifier.
    let cut = stub.trim_end_matches(|c: char| c.is_ascii_digit());
    cut.len() < stub.len() && cut.ends_with('_') && normalize(cut) == normalize(selector)
}

/// Split a printed argument list at top-level commas. Commas inside a
/// `/* ... */` emitter comment (`/* Dictionary<String, Int>.self */`) do
/// not separate arguments.
fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < text.len() {
        if text[index..].starts_with("/*") {
            match text[index + 2..].find("*/") {
                Some(close) => {
                    index += 2 + close + 2;
                    continue;
                }
                None => break,
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(text[start..index].trim().to_owned());
                start = index + 1;
            }
            _ => {}
        }
        index += ch.len_utf8();
    }
    if !text[start..].trim().is_empty() {
        out.push(text[start..].trim().to_owned());
    }
    out
}

/// The selectors of the `objc_msgSend(recv, "sel", ...)` /
/// `objc_msgSend_<stub>(...)` calls printed on a line, in order. A direct
/// send gives the quoted selector literal (an empty list when the literal is
/// not printed, such as a selector-reference global: the matcher takes the
/// next unused send fact); a stub gives the selectors its identifier can
/// spell ([`stub_selector_candidates`]), most likely first.
fn printed_message_selectors(text: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find("objc_msgSend") {
        let start = cursor + offset;
        let bytes = text.as_bytes();
        let mut end_name = start + "objc_msgSend".len();
        while end_name < bytes.len()
            && (bytes[end_name].is_ascii_alphanumeric() || bytes[end_name] == b'_')
        {
            end_name += 1;
        }
        let name = &text[start..end_name];
        let Some(open) = text[end_name..].find('(').map(|at| end_name + at) else {
            cursor = end_name;
            continue;
        };
        let Some(len) = matching_close(&text[open + 1..]) else {
            cursor = end_name;
            continue;
        };
        let close = open + 1 + len;
        let args_text = &text[open + 1..close - 1];
        if matches!(
            name,
            "objc_msgSend"
                | "objc_msgSend_stret"
                | "objc_msgSend_fpret"
                | "objc_msgSend_fp2ret"
                | "objc_msgSendSuper"
                | "objc_msgSendSuper2"
        ) {
            let args = split_args(args_text);
            let index = if name == "objc_msgSend_stret" { 2 } else { 1 };
            let selector = args.get(index).and_then(|arg| string_literal(arg));
            out.push(selector.into_iter().collect());
        } else if let Some(stub) = name.strip_prefix("objc_msgSend_") {
            let candidates = stub_selector_candidates(stub);
            if !candidates.is_empty() {
                out.push(candidates);
            }
        }
        cursor = close;
    }
    out
}

/// Whether a recovered selector `fact` and a printed selector candidate
/// name the same message: equal, or the same stub identifier (the stub name
/// spells the selector's colons as underscores, with or without the trailing
/// underscore the printer drops).
fn stub_selector_matches(fact: &str, printed: &str) -> bool {
    fact == printed || (fact.contains(':') && stub_names_selector(printed, fact))
}

/// The selector a printed `g_<hex>` selector-reference global names
/// (`g_100052e60` → `frame`): asked of the image's selector table.
fn selector_global(arg: &str, facts: &Facts<'_>) -> Option<String> {
    let arg = arg.trim();
    let rest = arg.strip_prefix('g')?.strip_prefix('_')?;
    if rest.is_empty() || rest.len() > 16 || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let address = u64::from_str_radix(rest, 16).ok()?;
    facts.callees.objc_selector(address)
}

fn string_literal(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let inner = trimmed.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_owned())
}

// ---------------------------------------------------------------------------
// Compiler helper names and hidden strings
// ---------------------------------------------------------------------------

/// Second-result placeholders and flag predicates the emitter named: kept
/// with readable Swift identifiers, never dropped (the overflow test is
/// real).
fn rewrite_compiler_helpers(text: &str) -> String {
    let mut out = complement_stack_masks(text);
    out = out
        .replace("__result_rdx()", "result_rdx")
        .replace("__result_rax()", "result_rax")
        .replace("__result_x0()", "result_x0")
        .replace("__result_x1()", "result_x1")
        .replace("__result_r0()", "result_r0")
        .replace("__result_xmm0()", "result_xmm0")
        .replace("__result_xmm1()", "result_xmm1");
    out = out.replace(
        "__opaque(\"instruction semantics are not implemented\")",
        "opaque(\"instruction semantics are not implemented\")",
    );
    // Implicit runtime calls whose result is used keep a readable Swift
    // spelling instead of the runtime symbol: uniqueness checks are
    // `isKnownUniquelyReferenced`, allocations are `Swift.allocObject`.
    out = out
        .replace(
            "swift_isUniquelyReferenced_nonNull_native(",
            "isKnownUniquelyReferenced(",
        )
        .replace("swift_isUniquelyReferenced(", "isKnownUniquelyReferenced(")
        .replace(
            "swift_isUniquelyReferencedOrPinned_nonNull_native(",
            "isKnownUniquelyReferenced(",
        )
        .replace("swift_allocObject(", "Swift.allocObject(")
        .replace("swift_initStaticObject(", "Swift.initStaticObject(")
        // Remaining implicit runtime calls nested in expressions (their
        // result is a temporary or void): readable `Swift.` spellings,
        // never the lowering symbol.
        .replace("swift_bridgeObjectRelease(", "Swift.bridgeObjectRelease(")
        .replace("swift_bridgeObjectRetain(", "Swift.bridgeObjectRetain(")
        .replace("swift_release_n(", "Swift.release_n(")
        .replace("swift_release(", "Swift.release(")
        .replace("swift_retain_n(", "Swift.retain_n(")
        .replace("swift_retain(", "Swift.retain(")
        .replace("swift_unknownObjectRelease(", "Swift.unknownObjectRelease(")
        .replace("swift_unknownObjectRetain(", "Swift.unknownObjectRetain(")
        .replace("swift_beginAccess(", "Swift.beginAccess(")
        .replace("swift_endAccess(", "Swift.endAccess(")
        .replace("swift_once(", "Swift.once(")
        // Boxed-existential helpers the runtime table classifies implicit:
        // a value-producing one (`__swift_project_boxed_opaque_existential_0`)
        // keeps a readable call; the destroy form is dropped as a statement.
        .replace(
            "__swift_project_boxed_opaque_existential_0(",
            "Swift.projectBoxedExistential(",
        )
        .replace(
            "__swift_project_boxed_opaque_existential_1(",
            "Swift.projectBoxedExistential(",
        )
        .replace(
            "__swift_destroy_boxed_opaque_existential_0(",
            "Swift.destroyBoxedExistential(",
        )
        .replace(
            "__swift_destroy_boxed_opaque_existential_1(",
            "Swift.destroyBoxedExistential(",
        );
    for (head, tail) in [
        ("__x86_cond_o(__flags_x86_add_add64(", "overflow_add64("),
        ("__x86_cond_vs(__flags_x86_add_add64(", "overflow_add64("),
        (
            "__a64_cond_vs(__flags_aarch64_add_add64(",
            "overflow_add64(",
        ),
        (
            "__a64_cond_vs(__flags_aarch64_adds_add64(",
            "overflow_add64(",
        ),
    ] {
        out = unwrap_nested_call(&out, head, tail);
    }
    out = out
        .replace("__flags_", "flags_")
        .replace("__x86_cond_", "cond_")
        .replace("__a64_cond_", "cond_a64_");
    rename_runtime_calls(&out)
}

/// Stack-allocation alignment masks: a 64-bit `0x<hex>` literal directly
/// on the right of a bitwise `&` whose high bits are all ones and whose low
/// `k` bits (`1 <= k <= 32`) are all zero is the complement of that low
/// field: `x & 0xfffffffffffffff0` → `x & ~0xf`,
/// `x & 0xfffffffffffffff8` → `x & ~0x7`,
/// `x & 0xffffffffff000000` → `x & ~0xffffff`. Only an `&` operand is
/// rewritten; a comparison (`x == 0xfffffffffffffff0`), an addition
/// (`x + 0xfffffffffffffff0`), another bitwise operator (`|`, `^`), a call
/// argument and a `&`-left operand keep the literal. The `0x` must start a
/// token (not the tail of a longer number or identifier) and the literal
/// must be 16 hex digits (a 32-bit `~0xf`-style mask is not a 64-bit
/// complement) ending at the line or before whitespace, `;`, `,` or `)`.
fn complement_stack_masks(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    // Text before `cursor` has already been written to `out`.
    let mut cursor = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'&' {
            index += 1;
            continue;
        }
        // Only a single `&` can be the bitwise binary operator; a logical
        // `&&` is skipped whole.
        if bytes.get(index + 1) == Some(&b'&') {
            index += 2;
            continue;
        }
        // What precedes the `&` decides whether it can be a bitwise binary
        // operator: a value ends before it (`v1 &`, `) &`, `0x.. &`).
        if !bitwise_and_after_operand(text, index) {
            index += 1;
            continue;
        }
        // The right operand: whitespace, then `0x` + 16 hex digits that
        // ends the operand (end of line, whitespace, `;`, `,` or `)`).
        let mut start = index + 1;
        while start < bytes.len() && bytes[start].is_ascii_whitespace() {
            start += 1;
        }
        let end = start + 18;
        if end > bytes.len()
            || bytes.get(start) != Some(&b'0')
            || !matches!(bytes.get(start + 1), Some(b'x') | Some(b'X'))
        {
            index += 1;
            continue;
        }
        let digits = &text[start + 2..end];
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            index += 1;
            continue;
        }
        let after = bytes.get(end).copied();
        let ends_operand =
            after.is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b';' | b',' | b')'));
        if !ends_operand {
            index += 1;
            continue;
        }
        let Some(mask) = mask_complement_value(digits) else {
            index += 1;
            continue;
        };
        out.push_str(&text[cursor..index]);
        out.push_str(&text[index..start]);
        out.push_str("~0x");
        out.push_str(&format!("{mask:x}"));
        cursor = end;
        index = end;
    }
    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

/// Whether the `&` at `at` can be the bitwise binary operator: the
/// preceding token (ignoring whitespace) is a value-like token (an
/// identifier, number, `)` or `]`), not an operator or an opening bracket.
/// A `&` at the start of an expression (bitwise-and `&x` not produced by
/// the emitter) and one after `(`, `,`, `=`, an operator or a keyword such
/// as `return` stay untouched.
fn bitwise_and_after_operand(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    let mut end = at;
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end == 0 {
        return false;
    }
    let last = bytes[end - 1];
    if last == b')' || last == b']' {
        return true;
    }
    if !(last.is_ascii_alphanumeric() || last == b'_') {
        return false;
    }
    // The word before the `&` (a number or an identifier; keywords such as
    // `return` or `in` do not end a value).
    let mut start = end;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    let word = &text[start..end];
    if word.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    !matches!(
        word,
        "return" | "case" | "if" | "while" | "in" | "else" | "not" | "true" | "false" | "nil"
    )
}

/// The complement masks for a 64-bit all-ones-high/zero-low field: the low
/// `k` bits (`1 <= k <= 32`) are zero and all higher bits are one. Returns
/// the low field (`2^k - 1`) to spell `~0x<field>`. `None` for any other
/// value (not a mask: trailing ones, e.g. `0xfffffffffffffff1`).
fn mask_complement_value(digits: &str) -> Option<u64> {
    let value = u64::from_str_radix(digits, 16).ok()?;
    let zeros = value.trailing_zeros();
    if zeros == 0 || zeros > 32 {
        return None;
    }
    let inverted = !value;
    // The low `zeros` bits are the whole complement: no one bit may remain
    // above them (`0xfffffff0fffffff0` is not a field mask).
    if inverted != (1u64 << zeros) - 1 {
        return None;
    }
    Some(inverted)
}

/// Any remaining callee the runtime table classifies (`runtime_evidence`:
/// implicit retain/release/boxed-existential/metadata helpers, trap
/// helpers, ...) is spelled `Swift.<derived symbol>` instead of the
/// lowering symbol. The table's canonical symbol is stripped of its
/// leading underscores and `swift_`/`objc_` prefix
/// (`swift_deallocObject` → `Swift.deallocObject`). A member position, a
/// call already spelled `Swift.`, and a name with no runtime entry are
/// left untouched.
fn rename_runtime_calls(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        // A letter after a digit is part of a numeric literal (`0x20`
        // must not be read as a token starting at `x`); a token cannot
        // start there.
        let digit_guard = index == 0 || !bytes[index - 1].is_ascii_digit();
        if (b.is_ascii_alphabetic() || b == b'_' || b == b'$') && digit_guard {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'$')
            {
                index += 1;
            }
            let name = &text[start..index];
            let mut look = index;
            while look < bytes.len() && bytes[look] == b' ' {
                look += 1;
            }
            let member = out.ends_with('.') || out.ends_with("->");
            if !member
                && bytes.get(look) == Some(&b'(')
                && !out.trim_end().ends_with("Swift.")
                && let Some(evidence) = super::swift_runtime::runtime_evidence(name)
            {
                let symbol = evidence.symbol.trim_start_matches('_');
                let base = symbol
                    .strip_prefix("swift_")
                    .or_else(|| symbol.strip_prefix("objc_"))
                    .unwrap_or(symbol);
                if !base.is_empty() && base.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    out.push_str("Swift.");
                    out.push_str(base);
                    continue;
                }
            }
            out.push_str(name);
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// The `key=value` operands of a helper call text, in argument order.
fn float_helper_operands(args: &[String]) -> Vec<(String, String)> {
    args.iter()
        .filter_map(|arg| {
            let (key, raw) = arg.split_once('=')?;
            Some((key.trim().to_owned(), raw.trim().to_owned()))
        })
        .collect()
}

/// Whether an identity control argument (`fpcr=fpcr`, `mxcsr=mxcsr`,
/// `fpsr=fpsr`, `nzcv=nzcv`) repeats the register's own name: it adds no
/// value the Swift spelling would lose.
fn is_identity_control(key: &str, value: &str) -> bool {
    matches!(key, "fpcr" | "fpsr" | "nzcv" | "mxcsr" | "mxcsr_status") && key == value
}

/// Whether `key` is an x86 lane register key (`xmm0`..`xmm15`).
fn is_xmm_key(key: &str) -> bool {
    key.strip_prefix("xmm")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `key` is an AArch64 lane register key (`v0`..`v31`, `s0`..,
/// `d0`..).
fn is_a64_lane_key(key: &str) -> bool {
    let rest = key
        .strip_prefix('v')
        .or_else(|| key.strip_prefix('d'))
        .or_else(|| key.strip_prefix('s'));
    rest.is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `key` is an AArch64 integer register key (`x0`..`x30`,
/// `w0`..`w30`).
fn is_gpr_key(key: &str) -> bool {
    let rest = key.strip_prefix('x').or_else(|| key.strip_prefix('w'));
    rest.is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `operand` may stand as an operand of an infix arithmetic
/// expression written without parentheses: a plain value — an identifier
/// or member chain, a call or subscript chain, a numeric literal, or a
/// fully parenthesised expression (with any postfix chain). A top-level
/// operator, ternary, assignment or unary prefix is not, so its helper
/// keeps the named call form.
fn float_infix_operand(operand: &str) -> bool {
    let trimmed = operand.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let mut depth = 0i32;
    for (index, &byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | b'0'..=b'9' | b'.' => {}
            _ if depth > 0 => {}
            // A unary sign belongs to a numeric literal (`-24.0`).
            b'-' | b'+' if index == 0 => {}
            _ => return false,
        }
    }
    depth == 0
}

/// An arithmetic helper call as an infix expression when both operands can
/// stand unparenthesised, otherwise as the named call `floatAdd` etc.
fn float_arithmetic(symbol: &str, left: &str, right: &str) -> String {
    if float_infix_operand(left) && float_infix_operand(right) {
        // A negative literal operand keeps its own parentheses so the
        // expression never reads as an operator pair (`a + -b`).
        let parenthesise = |operand: &str| {
            let trimmed = operand.trim();
            if trimmed.starts_with('-') {
                format!("({trimmed})")
            } else {
                trimmed.to_owned()
            }
        };
        return format!("{} {symbol} {}", parenthesise(left), parenthesise(right));
    }
    let name = match symbol {
        "+" => "floatAdd",
        "-" => "floatSubtract",
        "*" => "floatMultiply",
        _ => "floatDivide",
    };
    format!("{name}({left}, {right})")
}

/// The register suffix a helper name ends with (`__xmm3`, `__v14`,
/// `__flags`): the text after the last `__`.
fn helper_register_suffix(name: &str) -> &str {
    name.rsplit("__").next().unwrap_or("")
}

/// The readable Swift spelling of one scalar floating-point helper call,
/// or `None` to keep the call as printed. `name` is the identifier as
/// printed and `args` the trimmed arguments.
///
/// Each rule is stated by the helper's own name and IR definition, keeps
/// the instruction's operand order (left first, as the effect defines it,
/// never the register-set order) and keeps every semantic it cannot
/// express:
///
/// * arithmetic: `__x86_float_bits64_{add,subtract,multiply,divide}__xmmN(xmmN=a, src=b)`
///   and `__aarch64_float_bits64_{add,subtract,multiply,divide}__vN(src1=a, src2=b)`
///   become `a + b` etc. when both operands are plain values, otherwise
///   `floatAdd(a, b)` and so on (every operand is a 64-bit double lane);
/// * AArch64 min/max: `__aarch64_float_bits64_maximum__vN(src1=a, src2=b)`
///   becomes `floatMax(a, b)` and `minimum` `floatMin(a, b)` (IEEE
///   propagate-NaN form), `maximum_number`/`minimum_number` (the NaN-
///   ignoring `fmaxnm`/`fminnm`) `floatMaxNumber(a, b)` /
///   `floatMinNumber(a, b)`: the NaN rule is kept distinct, never folded
///   into a propagating or Scala-style spelling;
/// * x86 comparisons:
///   `__x86_float_bits64_compare_{unordered,ordered}__flags(xmmN=a, src=b)`
///   become `floatCompareUnorderedFlags(a, b)` /
///   `floatCompareOrderedFlags(a, b)`: the result is the flag tuple the
///   following `cond_*` reads, unordered sets ZF/CF/PF, ordered clears
///   them without NaN; the names state both operand order and that the
///   value is flags;
/// * AArch64 unary: `abs__vN` (source operand) becomes `abs(x)`,
///   `negate__vN` becomes `-x` when `x` is a plain value and
///   `floatNegate(x)` otherwise;
/// * integer-to-float lane conversions: `__x86_float_bits64_integer_bits{64,32}_from_signed__xmmN`
///   become `doubleFromSignedInt64(src)` / `doubleFromSignedInt32(src)`,
///   and `__aarch64_float_fixed_bits64_from_{i,u}{64,32}_frac0_fpcr__vN`
///   `doubleFromSignedInt64` / `doubleFromUnsignedInt64` (32-bit integer
///   sources likewise) of the source register operand: only the unscaled
///   `frac0` form, so a fixed-point scale is never lost;
/// * `__float_<pred>(a, b)` (the two operands in instruction order; the
///   source layer has dropped an identity `fpcr`/`arm_fpscr`) becomes
///   `floatCompare<Pred>(a, b)` with the predicate letters the emitter's
///   recipe gives (`uge`, `olt`, ...; the leading `u`/`o` is the
///   unordered/ordered rule). A call with a separate control word or with
///   it first (`__float_uge(fpcr, a, b)`, the register-set order) is kept
///   as printed.
///
/// A call with a missing or repeated operand, an extra non-identity
/// control argument (`mxcsr=other`, `fpcr=other`), or a helper outside
/// these families returns `None` and stays as printed.
fn readable_float_helper(name: &str, args: &[String]) -> Option<String> {
    let operands = float_helper_operands(args);
    if operands.len() != args.len() {
        // A positional call (the `__float_` predicates): handled last.
        if let Some(pred) = name.strip_prefix("__float_") {
            const PREDICATES: [&str; 12] = [
                "oeq", "olt", "ole", "ogt", "oge", "ord", "une", "ult", "ule", "ugt", "uge", "uno",
            ];
            if !PREDICATES.contains(&pred) {
                return None;
            }
            // A control word first (`__float_uge(fpcr, v0, v1)`) is the
            // older register-set order: the operands are not in the
            // comparison's order, so it stays as printed.
            if args
                .first()
                .is_some_and(|arg| matches!(arg.trim(), "fpcr" | "arm_fpscr"))
            {
                return None;
            }
            if args.iter().any(|arg| arg.contains('=')) {
                return None;
            }
            // An explicit control word (when not the identity one the
            // source layer hid) is the caller's rounding state; the call
            // keeps it rather than dropping it.
            if args.len() != 2 {
                return None;
            }
            let (first, second) = (args.first()?.trim(), args.get(1)?.trim());
            let mut chars = pred.chars();
            let upper = chars.next()?.to_ascii_uppercase();
            return Some(format!(
                "floatCompare{upper}{}({first}, {second})",
                chars.as_str()
            ));
        }
        return None;
    }
    // Every key must be a register/lane key, an operand name or an
    // identity control; anything else (a non-identity control word, an
    // unknown role) keeps the original call.
    let ordinary = |key: &str| {
        is_xmm_key(key)
            || is_a64_lane_key(key)
            || is_gpr_key(key)
            || matches!(key, "src" | "src1" | "src2" | "src3")
    };
    if operands
        .iter()
        .any(|(key, value)| !ordinary(key) && !is_identity_control(key, value))
    {
        return None;
    }
    let value_of = |keys: &[&str]| -> Option<Vec<String>> {
        let mut found: Vec<Option<String>> = vec![None; keys.len()];
        for (key, value) in &operands {
            if let Some(index) = keys.iter().position(|wanted| *wanted == key) {
                if found[index].replace(value.clone()).is_some() {
                    return None;
                }
            }
        }
        found.into_iter().collect()
    };
    let suffix = helper_register_suffix(name);
    let a64 = |op: &str| name.starts_with(&format!("__aarch64_float_bits64_{op}__"));
    // Arithmetic.
    for (prefix, symbol) in [
        ("__x86_float_bits64_add__", "+"),
        ("__x86_float_bits64_subtract__", "-"),
        ("__x86_float_bits64_multiply__", "*"),
        ("__x86_float_bits64_divide__", "/"),
    ] {
        if name.starts_with(prefix) {
            if !is_xmm_key(suffix) {
                return None;
            }
            let values = value_of(&[suffix, "src"])?;
            return Some(float_arithmetic(symbol, &values[0], &values[1]));
        }
    }
    for (op, symbol) in [
        ("add", "+"),
        ("subtract", "-"),
        ("multiply", "*"),
        ("divide", "/"),
    ] {
        if a64(op) {
            let values = value_of(&["src1", "src2"])?;
            return Some(float_arithmetic(symbol, &values[0], &values[1]));
        }
    }
    // AArch64 min/max: the NaN rule stays in the name.
    for (op, readable) in [
        ("maximum", "floatMax"),
        ("minimum", "floatMin"),
        ("maximum_number", "floatMaxNumber"),
        ("minimum_number", "floatMinNumber"),
    ] {
        if a64(op) {
            let values = value_of(&["src1", "src2"])?;
            return Some(format!("{readable}({}, {})", values[0], values[1]));
        }
    }
    // x86 ordered/unordered comparisons: the result is the flag tuple
    // (`__flags` suffix), the operands are the lane register and `src=`.
    for (op, readable) in [
        ("compare_unordered", "floatCompareUnorderedFlags"),
        ("compare_ordered", "floatCompareOrderedFlags"),
    ] {
        let prefix = format!("__x86_float_bits64_{op}__");
        if name.starts_with(&prefix) {
            if suffix != "flags" {
                return None;
            }
            // The lane operand's key varies with the register read (`xmm0`,
            // `xmm1`, ...); the result is the flag tuple, not a register.
            let lane = operands
                .iter()
                .find(|(key, _)| is_xmm_key(key))
                .map(|(key, _)| key.clone())?;
            let values = value_of(&[lane.as_str(), "src"])?;
            return Some(format!("{readable}({}, {})", values[0], values[1]));
        }
    }
    // AArch64 unary abs/negate: the source is the one operand register
    // that is not the helper's result register (or the result register
    // itself when it is the only one).
    for (op, unary) in [("abs", "abs"), ("negate", "negate")] {
        if a64(op) {
            if !is_a64_lane_key(suffix) {
                return None;
            }
            let input = operands
                .iter()
                .find(|(key, _)| key != suffix && is_a64_lane_key(key))
                .or_else(|| operands.iter().find(|(key, _)| key == suffix))
                .map(|(_, value)| value.clone())?;
            return Some(if unary == "abs" {
                format!("abs({input})")
            } else if float_infix_operand(&input) {
                format!("-{input}")
            } else {
                format!("floatNegate({input})")
            });
        }
    }
    // Integer-to-float conversions: a constructor call takes the whole
    // source expression as its parenthesised argument.
    let conversion = |name: &str, src: &str| -> String { format!("{name}({src})") };
    for (lane, ty) in [("bits64", "double"), ("bits32", "float")] {
        let stem = format!("__x86_float_{lane}_integer_bits");
        if name.starts_with(&stem) && name.contains("_from_signed__") && is_xmm_key(suffix) {
            let width = name.strip_prefix(&stem)?.split_once("_from_signed__")?.0;
            let src = value_of(&["src"])?.remove(0);
            return match width {
                "64" => Some(conversion(&format!("{ty}FromSignedInt64"), &src)),
                "32" => Some(conversion(&format!("{ty}FromSignedInt32"), &src)),
                _ => None,
            };
        }
    }
    for (width, ty) in [("64", "double"), ("32", "float")] {
        for (op, source) in [
            ("from_i64", "SignedInt64"),
            ("from_i32", "SignedInt32"),
            ("from_u64", "UnsignedInt64"),
            ("from_u32", "UnsignedInt32"),
        ] {
            let prefix = format!("__aarch64_float_fixed_bits{width}_{op}_frac0_fpcr__");
            if name.starts_with(&prefix) {
                if !is_a64_lane_key(suffix) {
                    return None;
                }
                let input = operands
                    .iter()
                    .find(|(key, _)| key != suffix && ordinary(key))
                    .or_else(|| operands.iter().find(|(key, _)| key == suffix))
                    .map(|(_, value)| value.clone())?;
                return Some(conversion(&format!("{ty}From{source}"), &input));
            }
        }
    }
    None
}

/// The legacy x86 bit-max/min rewrite: an `xmmN` argument holding a
/// finite double bit pattern and a `src=` argument print as
/// `max(value, src)` / `min(value, src)`. Kept for the spellings earlier
/// tests pin; other helpers go through [`readable_float_helper`].
fn rewrite_x86_bit_max_min(text: &str, prefix: &str, op: &str) -> String {
    let mut out = text.to_owned();
    let mut cursor = 0usize;
    while let Some(offset) = out[cursor..].find(prefix) {
        let start = cursor + offset;
        let mut name_end = start + prefix.len();
        let bytes = out.as_bytes();
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_')
        {
            name_end += 1;
        }
        let Some(open) = out[name_end..].find('(').map(|at| name_end + at) else {
            break;
        };
        let Some(len) = matching_close(&out[open + 1..]) else {
            break;
        };
        let close = open + 1 + len;
        let args = split_args(&out[open + 1..close - 1]);
        let mut value = None;
        let mut source = None;
        for arg in &args {
            let Some((key, raw)) = arg.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let raw = raw.trim();
            if key.starts_with("xmm") {
                if let Some(bits) = raw
                    .strip_prefix("0x")
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                {
                    let float = f64::from_bits(bits);
                    if float.is_finite() {
                        value = Some(format!("{float:?}"));
                    }
                }
            } else if key == "src" {
                source = Some(raw.to_owned());
            }
        }
        let (Some(value), Some(source)) = (value, source) else {
            cursor = name_end;
            continue;
        };
        let replacement = format!("{op}({value}, {source})");
        out.replace_range(start..close, &replacement);
        cursor = start + replacement.len();
    }
    out
}

/// One scan of floating-point helper calls in `text`, rewriting each call
/// whose arguments (themselves rewritten first, innermost out) a
/// [`readable_float_helper`] rule accepts. A call with no rule keeps its
/// text; the scan continues inside its argument list so a nested helper
/// there is still rewritten.
fn rewrite_float_helpers_at_depth(text: &str, depth: u8) -> String {
    const PREFIXES: [&str; 8] = [
        "__x86_float_",
        "__aarch64_float_",
        "__float_",
        "__arm32_float_",
        "__aarch64_vector_float_",
        "__x86_vector_float_",
        "__x86_float_bits",
        "__aarch64_float_bits",
    ];
    if depth > 6 {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    let mut cursor = 0usize;
    while let Some(at) = out[cursor..].find("__") {
        let start = cursor + at;
        let bytes = out.as_bytes();
        // The `__` must begin an identifier, not sit inside another name.
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
            cursor = start + 2;
            continue;
        }
        let mut name_end = start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'_')
        {
            name_end += 1;
        }
        let name = &out[start..name_end];
        if !PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
            cursor = name_end;
            continue;
        }
        if out.as_bytes().get(name_end) != Some(&b'(') {
            cursor = name_end;
            continue;
        }
        let open = name_end;
        let Some(len) = matching_close(&out[open + 1..]) else {
            break;
        };
        let close = open + 1 + len;
        let args: Vec<String> = split_args(&out[open + 1..close - 1])
            .into_iter()
            .map(|arg| rewrite_float_helpers_at_depth(&arg, depth + 1))
            .collect();
        match readable_float_helper(name, &args) {
            Some(replacement) => {
                out.replace_range(start..close, &replacement);
                cursor = start + replacement.len();
            }
            // Unknown or malformed: keep the call; the scan goes on inside
            // its arguments so a nested helper is still rewritten.
            None => cursor = name_end,
        }
    }
    out
}

/// Readable Swift spellings of scalar floating-point helpers: the x86
/// bit-max/min as `max`/`min` with a constant lane, and the arithmetic,
/// min/max, compare, unary and integer-conversion helpers of both
/// architectures by [`readable_float_helper`]. Nested helper calls in an
/// argument are rewritten before the outer call, so an infix result pasted
/// into an outer expression is never misread (it keeps its own spaces and
/// so takes the named-call form). A helper outside those families is left
/// as printed.
fn rewrite_float_bits_helpers(text: &str) -> String {
    let mut out = rewrite_x86_bit_max_min(text, "__x86_float_bits64_maximum__", "max");
    out = rewrite_x86_bit_max_min(&out, "__x86_float_bits64_minimum__", "min");
    rewrite_float_helpers_at_depth(&out, 0)
}

/// Replace a nested flag call `head<args>)` (the head ending in `(` and
/// the call closing one parenthesis beyond the inner call) with
/// `tail<args>)`.
fn unwrap_nested_call(text: &str, head: &str, tail: &str) -> String {
    let mut out = text.to_owned();
    let mut cursor = 0usize;
    while let Some(offset) = out[cursor..].find(head) {
        let start = cursor + offset;
        let inner = start + head.len();
        let Some(len) = matching_close(&out[inner..]) else {
            break;
        };
        let inner_close = inner + len;
        let skipped = out.as_bytes()[inner_close..]
            .iter()
            .take_while(|b| **b == b' ')
            .count();
        if out.as_bytes().get(inner_close + skipped) != Some(&b')') {
            cursor = inner_close;
            continue;
        }
        let args = out[inner..inner_close - 1].to_owned();
        let end = inner_close + skipped + 1;
        out.replace_range(start..end, &format!("{tail}{args})"));
        cursor = start + tail.len();
    }
    out
}

/// Hidden Swift small-string immediates: two adjacent 64-bit constants
/// `0x<low>, 0x<high>` whose little-endian bytes are the 16-byte small
/// string storage. The top byte of the high word carries the flags in its
/// high nibble (`0xe`) and the length in its low nibble; the low bytes are
/// the string. Decoded only when that length is at most 15 and the bytes
/// are printable text of at least four characters.
fn decode_small_strings(text: &str, facts: &Facts<'_>) -> String {
    if !text.contains("0x") || text.len() > MAX_LINE {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let bare_zero = bytes[index] == b'0'
            && bytes
                .get(index + 1)
                .is_some_and(|b| !(b.is_ascii_alphanumeric() || *b == b'_' || *b == b'x'))
            && !(index > 0
                && (bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_'));
        if (bytes[index] == b'0'
            && bytes.get(index + 1) == Some(&b'x')
            && !(index > 0
                && (bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_')))
            || bare_zero
        {
            let first_start = index;
            let parsed = if bare_zero {
                Some((0u64, index + 1))
            } else {
                parse_hex_u64(text, first_start)
            };
            let Some((low, first_end)) = parsed else {
                out.push_str("0x");
                index += 2;
                continue;
            };
            // A second constant right after: `, 0x<16 hex>`.
            let mut next = first_end;
            while next < bytes.len() && bytes[next] == b' ' {
                next += 1;
            }
            if bytes.get(next) == Some(&b',') {
                let mut second = next + 1;
                while second < bytes.len() && bytes[second] == b' ' {
                    second += 1;
                }
                if second < bytes.len()
                    && bytes[second] == b'0'
                    && bytes.get(second + 1) == Some(&b'x')
                    && let Some((high, second_end)) = parse_hex_u64(text, second)
                    && let Some(decoded) =
                        small_string_pair(low, high).or_else(|| large_string_pair(low, high, facts))
                {
                    out.push('"');
                    out.push_str(&decoded.replace('\\', "\\\\").replace('"', "\\\""));
                    out.push('"');
                    index = second_end;
                    continue;
                }
            }
            out.push_str(&text[first_start..first_end]);
            index = first_end;
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// A 64-bit hex literal (`0x` then 12 to 16 hex digits) at `start`, and
/// the index just past it.
fn parse_hex_u64(text: &str, start: usize) -> Option<(u64, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'0') || bytes.get(start + 1) != Some(&b'x') {
        return None;
    }
    let mut end = start + 2;
    while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
        end += 1;
    }
    let digits = &text[start + 2..end];
    if !(1..=16).contains(&digits.len()) {
        return None;
    }
    if bytes
        .get(end)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return None;
    }
    let value = u64::from_str_radix(digits, 16).ok()?;
    Some((value, end))
}

/// The string of a two-word Swift small-string constant: the high word's
/// top byte is `0xe0 | length` for ASCII text or `0xa0 | length` for text
/// with non-ASCII UTF-8 (the length is a byte count up to 15). The bytes
/// before the length must be printable text; the rest of the 16-byte
/// buffer is padding.
fn small_string_pair(low: u64, high: u64) -> Option<String> {
    let flags = high.to_le_bytes()[7];
    let kind = flags & 0xf0;
    if kind != 0xe0 && kind != 0xa0 {
        return None;
    }
    let length = usize::from(flags & 0x0f);
    let mut bytes = low.to_le_bytes().to_vec();
    bytes.extend_from_slice(&high.to_le_bytes());
    let content = &bytes[..length];
    if kind == 0xe0 {
        if !content.iter().all(|&b| b.is_ascii_graphic() || b == b' ') {
            return None;
        }
    }
    let text = std::str::from_utf8(content).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text.to_owned())
}

/// The string of a two-word Swift large-string constant: the low word's
/// top byte `0x10` carries the UTF-8 byte length, the high word's top byte
/// `0x80` carries the address of the string bytes (the remaining 48 bits:
/// `low = 0x10.. | length`, `high = 0x80.. | address`). The bytes are read
/// from the image's read-only string sections and used only when they are
/// printable UTF-8 of exactly that length.
fn large_string_pair(low: u64, high: u64, facts: &Facts<'_>) -> Option<String> {
    if low >> 56 != 0x10 || high >> 56 != 0x80 {
        return None;
    }
    let address = high & 0x0000_00ff_ffff_ffff;
    let literals = facts.callees.constant_literals()?;
    let window = literals.string_window(address, 512)?;
    let end = window.bytes.iter().position(|&b| b == 0)?;
    if end == 0 {
        return None;
    }
    let text = std::str::from_utf8(&window.bytes[..end]).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text.to_owned())
}

/// Collapse repeated spaces an edit can leave.
fn collapse_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_space = false;
    for ch in text.chars() {
        let space = ch == ' ';
        if space && previous_space {
            continue;
        }
        out.push(ch);
        previous_space = space;
    }
    out.trim_end().to_owned()
}

// ---------------------------------------------------------------------------
// Rebuilding the line with its tokens
// ---------------------------------------------------------------------------

/// Build the `SourceLine` of a rewritten line: lexical tokens of the
/// Swift text, each citing the whole C line's origins (a token that keeps
/// a C token's spelling keeps its `EntityRef` and assumption id).
fn build_line(line: &SourceLine, new_text: &str, origins: &mut OriginTable) -> SourceLine {
    let set = fold(origins, &line_origins(line));
    let tokens = map_tokens(line, new_text, set);
    SourceLine {
        text: new_text.to_owned(),
        source: line.source.clone(),
        call_sites: line.call_sites.clone(),
        stack_accesses: Vec::new(),
        tokens,
    }
}

fn map_tokens(line: &SourceLine, new_text: &str, line_origin: OriginId) -> Vec<Token> {
    // The C tokens by their printed text, in line order.
    let c_text = line.text.as_str();
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, token) in line.tokens.iter().enumerate() {
        if token.len == 0 {
            continue;
        }
        let start = token.start as usize;
        let end = start + usize::from(token.len);
        if let Some(text) = c_text.get(start..end) {
            by_name.entry(text).or_default().push(index);
        }
    }
    let mut consumed = vec![false; line.tokens.len()];
    // Direct callee tokens carrying a target address: when the Swift
    // renderer renames the call (`_objc_merged_...` →
    // `AppDelegate.applicationDidFinishLaunching`), the new call's token
    // takes the old target address so the line still links to the callee.
    let mut call_entities: Vec<usize> = line
        .tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| {
            token.kind == TokenKind::Function
                && matches!(token.entity, Some(EntityRef::Address { .. }))
        })
        .map(|(index, _)| index)
        .collect();
    call_entities.sort_by_key(|&index| line.tokens[index].start);
    let mut out: Vec<Token> = Vec::new();
    let bytes = new_text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let b = bytes[index];
        if b.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        let start = index;
        let class = if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'$')
            {
                index += 1;
            }
            LexClass::Word
        } else if b.is_ascii_digit() {
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] == b'.')
            {
                index += 1;
            }
            LexClass::Number
        } else if b == b'"' || b == b'\'' {
            let quote = b;
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                    continue;
                }
                if bytes[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            LexClass::String
        } else {
            index += 1;
            LexClass::Punct
        };
        let text = &new_text[start..index];
        let mut origin = line_origin;
        let mut entity = None;
        let mut assumption = None;
        let mut basis = Basis::Derived;
        let mut kind = class.kind();
        let word_keyword = class == LexClass::Word
            && matches!(classify(text, TokenKind::Unknown), TokenKind::Keyword);
        if let Some(candidates) = by_name.get_mut(text)
            && !candidates.is_empty()
        {
            let index = candidates.remove(0);
            consumed[index] = true;
            let token = &line.tokens[index];
            origin = if token.origin != 0 {
                token.origin
            } else {
                line_origin
            };
            entity = token.entity;
            assumption = token.assumption;
            basis = token.basis;
            if class == LexClass::Word {
                kind = classify(text, token.kind);
            }
        } else if class == LexClass::Word
            && !word_keyword
            && bytes[index..].iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'(')
            && let Some(position) = call_entities.iter().position(|&index| !consumed[index])
        {
            let index = call_entities[position];
            consumed[index] = true;
            let token = &line.tokens[index];
            origin = if token.origin != 0 {
                token.origin
            } else {
                line_origin
            };
            entity = token.entity;
            assumption = token.assumption;
            basis = token.basis;
            kind = classify(text, token.kind);
        } else {
            kind = classify(text, kind);
        }
        out.push(Token {
            start: start as u32,
            len: text.len().min(usize::from(u16::MAX)) as u16,
            kind,
            origin,
            basis,
            origin_truncated: false,
            entity,
            assumption,
        });
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LexClass {
    Word,
    Number,
    String,
    Punct,
}

impl LexClass {
    fn kind(self) -> TokenKind {
        match self {
            LexClass::Word => TokenKind::Unknown,
            LexClass::Number => TokenKind::Literal,
            LexClass::String => TokenKind::String,
            LexClass::Punct => TokenKind::Punct,
        }
    }
}

fn classify(text: &str, fallback: TokenKind) -> TokenKind {
    match text {
        "func" | "let" | "var" | "if" | "else" | "while" | "return" | "for" | "in" | "guard"
        | "switch" | "case" | "default" | "break" | "continue" | "self" | "Self" | "nil"
        | "true" | "false" | "fatalError" | "repeat" | "import" | "struct" | "class" => {
            TokenKind::Keyword
        }
        _ => fallback,
    }
}

#[cfg(test)]
#[path = "swift_source_tests.rs"]
mod tests;
