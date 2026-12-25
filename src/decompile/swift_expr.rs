//! Swift-language spelling for expressions, declarations and types the
//! generic emitter prints in C form.
//!
//! The Swift pseudocode renderer reuses the recovered HIR statements, C types
//! and `objc_api` declarations. This module provides the small, pure
//! conversions it needs, each total and bounded:
//!
//! * [`swift_type`] spells a C/ABI type name in Swift (`uint64_t` → `UInt64`,
//!   `NSApplication *` → `NSApplication`, `id<NSApplicationDelegate>` →
//!   `any NSApplicationDelegate`, `void` → `Void`);
//! * [`swift_type_from_metadata`] turns a Swift metadata type path
//!   (`Swift.Optional<Swift.Array<Swift.String>>`, `Foundation.Notification`,
//!   `__C.NSApplication`, `FixtureApp.AppDelegate`) into its Swift spelling;
//! * [`swift_expr`] rewrites the C-specific forms of an emitted expression
//!   (`*(uint64_t*)(x)` → `x.pointee`, `(int64_t)x` → `Int64(x)`) token by
//!   token, leaving identifiers, string literals, comments and anything it
//!   does not recognise untouched;
//! * [`swift_binary_op`] gives the Swift spelling of an emitted operator
//!   symbol (Swift's arithmetic, bitwise, comparison and logical symbols are
//!   the C ones; nothing is rewritten speculatively);
//! * [`swift_decl`] and [`swift_decl_local`] rewrite one emitted C
//!   declaration line into a Swift `let`/`var` declaration;
//! * [`swift_call`] and [`swift_call_labeled`] format a Swift call with
//!   optional receiver and argument labels;
//! * [`objc_selector_swift`] maps an Objective-C selector on a class to its
//!   Swift member form (property getter/setter or method with Swift base
//!   name and argument labels) using the built-in `objc_api` table only,
//!   and [`swift_labels`] gives the bridging-rule argument labels of a
//!   selector.
//!
//! Nothing here matches a program, path, address or expected text: the only
//! tables are the language's own type spellings and the built-in `objc_api`
//! declarations. Every function is total: malformed, empty or overlong input
//! returns the input unchanged (or `None`) and never panics.

use super::objc_api;

/// Longest type or expression text rewritten; longer text is returned
/// unchanged so a pathological line cannot cost more than linear work.
pub(super) const MAX_TEXT: usize = 16 * 1024;

/// Most tokens or nested groups one expression may hold before the pass
/// gives up and returns the text unchanged.
const MAX_TOKENS: usize = 4_096;

/// Deepest generic/tuple nesting of a metadata type path.
const MAX_TYPE_DEPTH: usize = 24;

/// A Swift selector mapping from the built-in `objc_api` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwiftSelectorForm {
    /// A property read: the selector is the property's getter. `property` is
    /// the property name (`delegate`, `active`), `returns` its declared type
    /// as `objc_api` spells it (`id<NSApplicationDelegate>`, `BOOL`).
    Getter {
        property: &'static str,
        returns: &'static str,
    },
    /// A property write: the selector is the property's setter
    /// (`setDelegate:`). Swift spells it `receiver.delegate = argument`.
    Setter {
        property: &'static str,
        returns: &'static str,
    },
    /// A method call as the table declares it: the Swift base name, the
    /// argument labels (empty entries are unlabeled/`_`) and the declared
    /// return type. The split follows the Clang importer's bridging rule
    /// mechanically ([`swift_labels`]): `run` → base `run`, no labels;
    /// `initWithFrame:` → base `init`, labels `["frame"]`;
    /// `indexPathForRow:inSection:` → base `index`, labels
    /// `["pathForRow", "inSection"]`. An SDK apinotes Swift name is not
    /// invented: the bridging spelling is the mechanical lower bound.
    Method {
        name: String,
        labels: Vec<String>,
        returns: &'static str,
    },
}

/// Qualifiers dropped from a C type name before conversion.
const TYPE_QUALIFIERS: [&str; 8] = [
    "const",
    "volatile",
    "restrict",
    "__restrict",
    "_Nonnull",
    "_Nullable",
    "_Null_unspecified",
    "_Nullable_result",
];

/// C primitive type spellings mapped to their Swift type name: the fixed
/// widths the emitter prints and the C keywords and Objective-C typedefs the
/// SDK headers use. `long`/`unsigned long` are 64-bit on LP64 Darwin and
/// import as `Int`/`UInt`.
const PRIMITIVE_TYPES: [(&str, &str); 43] = [
    ("void", "Void"),
    ("bool", "Bool"),
    ("BOOL", "Bool"),
    ("Boolean", "Bool"),
    ("char", "CChar"),
    ("signed char", "Int8"),
    ("unsigned char", "UInt8"),
    ("short", "Int16"),
    ("unsigned short", "UInt16"),
    ("int", "Int32"),
    ("unsigned int", "UInt32"),
    ("unsigned", "UInt32"),
    ("signed", "Int32"),
    ("long", "Int"),
    ("unsigned long", "UInt"),
    ("long long", "Int64"),
    ("unsigned long long", "UInt64"),
    ("int8_t", "Int8"),
    ("uint8_t", "UInt8"),
    ("int16_t", "Int16"),
    ("uint16_t", "UInt16"),
    ("int32_t", "Int32"),
    ("uint32_t", "UInt32"),
    ("int64_t", "Int64"),
    ("uint64_t", "UInt64"),
    ("int128_t", "Int128"),
    ("uint128_t", "UInt128"),
    ("__int128", "Int128"),
    ("unsigned __int128", "UInt128"),
    ("float", "Float"),
    ("double", "Double"),
    ("size_t", "Int"),
    ("ssize_t", "Int"),
    ("ptrdiff_t", "Int"),
    ("intptr_t", "Int"),
    ("uintptr_t", "UInt"),
    ("NSInteger", "Int"),
    ("NSUInteger", "UInt"),
    ("CGFloat", "CGFloat"),
    ("SEL", "Selector"),
    ("instancetype", "Self"),
    ("unichar", "UInt16"),
    ("NSRect", "CGRect"),
];

/// Further Objective-C typedef spellings that import with a Swift name.
const OBJC_TYPEDEF_TYPES: [(&str, &str); 11] = [
    ("NSPoint", "CGPoint"),
    ("NSSize", "CGSize"),
    ("NSRange", "NSRange"),
    ("CFTimeInterval", "CFTimeInterval"),
    ("CFAbsoluteTime", "CFAbsoluteTime"),
    ("NSTimeInterval", "TimeInterval"),
    ("NSEdgeInsets", "NSEdgeInsets"),
    ("UIEdgeInsets", "UIEdgeInsets"),
    ("NSDirectionalEdgeInsets", "NSDirectionalEdgeInsets"),
    ("Class", "AnyClass"),
    ("IMP", "IMP"),
];

/// Objective-C pointer class names the Swift standard library and the
/// Foundation overlay import as a bridged value type (`NSString *` → `String`).
const BRIDGED_POINTER_TYPES: [(&str, &str); 16] = [
    ("NSString", "String"),
    ("NSMutableString", "NSMutableString"),
    ("NSNumber", "NSNumber"),
    ("NSData", "Data"),
    ("NSMutableData", "NSMutableData"),
    ("NSURL", "URL"),
    ("NSDate", "Date"),
    ("NSNotification", "Notification"),
    ("NSIndexPath", "IndexPath"),
    ("NSIndexSet", "IndexSet"),
    ("NSError", "NSError"),
    ("NSLocale", "Locale"),
    ("NSCalendar", "Calendar"),
    ("NSTimeZone", "TimeZone"),
    ("NSUUID", "UUID"),
    ("NSAttributedString", "NSAttributedString"),
];

/// Well-known Swift standard library nominal types: the unqualified Swift
/// spelling for a `Swift.<Name>` metadata path.
const SWIFT_STDLIB_NAMES: [&str; 69] = [
    "Int",
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "Int128",
    "UInt",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "UInt128",
    "Float",
    "Double",
    "Float16",
    "Float80",
    "Bool",
    "String",
    "Substring",
    "Character",
    "StaticString",
    "Void",
    "Never",
    "AnyObject",
    "AnyHashable",
    "Array",
    "ArraySlice",
    "ContiguousArray",
    "Dictionary",
    "Set",
    "Optional",
    "Range",
    "ClosedRange",
    "Result",
    "KeyValuePairs",
    "ObjectIdentifier",
    "UnsafePointer",
    "UnsafeMutablePointer",
    "UnsafeRawPointer",
    "UnsafeMutableRawPointer",
    "UnsafeBufferPointer",
    "UnsafeMutableBufferPointer",
    "UnsafeRawBufferPointer",
    "UnsafeMutableRawBufferPointer",
    "UnsafeContinuation",
    "CheckedContinuation",
    "Task",
    "TaskGroup",
    "ThrowingTaskGroup",
    "AsyncStream",
    "AsyncThrowingStream",
    "AsyncSequence",
    "AsyncIteratorProtocol",
    "Actor",
    "MainActor",
    "Executor",
    "SerialExecutor",
    "TaskPriority",
    "UnownedJob",
    "UnownedSerialExecutor",
    "CancellationError",
    "DefaultIndices",
    "Error",
    "Equatable",
    "Hashable",
    "Comparable",
    "Encodable",
    "Decodable",
    "OptionSet",
];

/// Foundation nominal types the SDK's Swift overlay exposes unqualified
/// (`Foundation.Notification` is written `Notification`).
const FOUNDATION_NAMES: [&str; 28] = [
    "Notification",
    "NotificationCenter",
    "URL",
    "URLRequest",
    "Data",
    "Date",
    "DateInterval",
    "DateComponents",
    "DateFormatter",
    "UUID",
    "Locale",
    "Calendar",
    "TimeZone",
    "IndexPath",
    "IndexSet",
    "JSONDecoder",
    "JSONEncoder",
    "PropertyListDecoder",
    "PropertyListEncoder",
    "UndoManager",
    "Operation",
    "OperationQueue",
    "FileManager",
    "Timer",
    "ProcessInfo",
    "UserDefaults",
    "Bundle",
    "RunLoop",
];

// ---------------------------------------------------------------------------
// Type spelling
// ---------------------------------------------------------------------------

/// Return a C type text with `const`/`volatile`/nullability qualifiers
/// dropped and whitespace collapsed.
fn normalize_type_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for word in text.split_whitespace() {
        if TYPE_QUALIFIERS.contains(&word) {
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        pending_space = true;
    }
    out
}

/// Whether `name` is an ASCII identifier (`[A-Za-z_][A-Za-z0-9_]*`) of
/// bounded length.
fn is_identifier(name: &str) -> bool {
    if name.is_empty() || name.len() > 256 {
        return false;
    }
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The Swift spelling of a primitive or Objective-C typedef type name
/// (exact and case-sensitive), `None` when not in the tables.
fn swift_primitive(name: &str) -> Option<&'static str> {
    PRIMITIVE_TYPES
        .iter()
        .chain(OBJC_TYPEDEF_TYPES.iter())
        .find(|(c, _)| *c == name)
        .map(|(_, swift)| *swift)
}

/// Whether `name` is a primitive/typedef spelling in the tables.
fn is_known_c_type(name: &str) -> bool {
    PRIMITIVE_TYPES.iter().any(|(c, _)| *c == name)
        || OBJC_TYPEDEF_TYPES.iter().any(|(c, _)| *c == name)
}

/// The bridged Swift name for an Objective-C pointer class name
/// (`NSString` → `String`), if any.
fn bridged_name(name: &str) -> Option<&'static str> {
    BRIDGED_POINTER_TYPES
        .iter()
        .find(|(c, _)| *c == name)
        .map(|(_, swift)| *swift)
}

/// Split `base<arg, ...>` at its top-level arguments. `None` when there is
/// no `<`, the text does not end in `>`, or brackets are unbalanced.
fn split_generic(text: &str) -> Option<(&str, Vec<&str>)> {
    let open = text.find('<')?;
    if !text.ends_with('>') || open == 0 {
        return None;
    }
    let inner = &text[open + 1..text.len() - 1];
    let args = split_top_level(inner, ',')?;
    if args.is_empty() || args.iter().any(|arg| arg.trim().is_empty()) {
        return None;
    }
    Some((text[..open].trim_end(), args))
}

/// Split `text` at top-level occurrences of `separator` (outside
/// `()`, `<>` and `[]`). `None` when brackets are unbalanced.
fn split_top_level(text: &str, separator: char) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        // `->` is an arrow, not a closing angle bracket.
        if ch == '-' && chars.peek().is_some_and(|(_, next)| *next == '>') {
            chars.next();
            continue;
        }
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            c if c == separator && depth == 0 => {
                parts.push(&text[start..index]);
                start = index + c.len_utf8();
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    parts.push(&text[start..]);
    Some(parts)
}

/// Strip a single trailing `*` from a normalized C type, returning the
/// pointee text (untrimmed at the start).
fn strip_pointer(text: &str) -> Option<&str> {
    text.trim_end().strip_suffix('*').map(str::trim_end)
}

/// The Swift spelling of a normalized C type, or `None` when the shape is
/// not a C type this module understands.
fn swift_c_type(text: &str) -> Option<String> {
    swift_c_type_at(text, 0)
}

/// [`swift_c_type`] at a nesting depth, bounded by [`MAX_TYPE_DEPTH`] so
/// deeply nested pointer/generic text cannot recurse without limit.
fn swift_c_type_at(text: &str, depth: usize) -> Option<String> {
    if depth > MAX_TYPE_DEPTH {
        return None;
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // `id`, `id<Proto>`, `id <Proto>`.
    if text == "id" {
        return Some("Any".to_owned());
    }
    if let Some(rest) = text.strip_prefix("id") {
        let rest = rest.trim_start();
        if let Some(list) = rest
            .strip_prefix('<')
            .and_then(|inner| inner.strip_suffix('>'))
        {
            return swift_protocol_list(list.trim());
        }
    }
    // Objective-C block or C function pointer.
    if let Some(swift) = swift_function_pointer(text) {
        return Some(swift);
    }
    // Generic class types (`NSArray<NSString *> *`): a trailing `*` after
    // the generic close is the Objective-C pointer of the container, which
    // is a reference type in Swift.
    let generic_text = match text.strip_suffix('*') {
        Some(stripped) if stripped.trim_end().ends_with('>') => stripped.trim_end(),
        _ => text,
    };
    if let Some((base, args)) = split_generic(generic_text) {
        let swift_args: Option<Vec<String>> = args
            .iter()
            .map(|arg| swift_c_type_at(arg, depth + 1))
            .collect();
        let swift_args = swift_args?;
        let joined = swift_args.join(", ");
        let named = match base {
            "NSArray" => format!("[{joined}]"),
            "NSDictionary" if swift_args.len() == 2 => {
                format!("[{}]", swift_args.join(": "))
            }
            "NSDictionary" => format!("[{joined}]"),
            "NSSet" => format!("Set<{joined}>"),
            _ if is_identifier(base) => format!("{base}<{joined}>"),
            _ => return None,
        };
        // The generic's own type: the bridged container or the declared
        // generic class (`NSArray<...>`, `NSArray<...> *`).
        return Some(named);
    }
    // Pointer types.
    if let Some(pointee) = strip_pointer(text) {
        let pointee = pointee.trim();
        if pointee.is_empty() {
            return None;
        }
        if pointee == "void" {
            return Some("UnsafeMutableRawPointer".to_owned());
        }
        if pointee == "char" {
            return Some("UnsafeMutablePointer<CChar>".to_owned());
        }
        if pointee == "signed char" {
            return Some("UnsafeMutablePointer<Int8>".to_owned());
        }
        if let Some(swift) = swift_primitive(pointee) {
            if swift == "Void" {
                return Some("UnsafeMutableRawPointer".to_owned());
            }
            return Some(format!("UnsafeMutablePointer<{swift}>"));
        }
        if let Some(rest) = pointee.strip_prefix("struct ") {
            if rest.starts_with("s_") {
                // An anonymously recovered structure: opaque pointer.
                return Some("UnsafeMutableRawPointer".to_owned());
            }
            if is_identifier(rest) {
                return Some(format!("UnsafeMutablePointer<{rest}>"));
            }
            return None;
        }
        if let Some(rest) = pointee.strip_prefix("enum ") {
            if rest.starts_with("s_") {
                return Some("UnsafeMutableRawPointer".to_owned());
            }
            if is_identifier(rest) {
                return Some(format!("UnsafeMutablePointer<{rest}>"));
            }
            return None;
        }
        // A pointer to an Objective-C class (`NSApplication *`,
        // `UIApplication *`): Swift sees the class itself. Bridged
        // Foundation pointer classes (`NSString *`) map to their value type.
        if let Some(bridged) = bridged_name(pointee) {
            return Some(bridged.to_owned());
        }
        // A class-like name (`NSApplication`, `NSAnimationContext`, or a
        // class the table does not know): an Objective-C object pointer is
        // the class itself in Swift, not a Swift pointer to an instance.
        if is_class_like(pointee) {
            return Some(pointee.to_owned());
        }
        // Another pointer (`T **`) or a pointer to a compound type.
        if let Some(inner) = swift_c_type_at(pointee, depth + 1) {
            return Some(format!("UnsafeMutablePointer<{inner}>"));
        }
        return None;
    }
    if let Some(swift) = swift_primitive(text) {
        return Some(swift.to_owned());
    }
    if let Some(rest) = text.strip_prefix("struct ") {
        if rest.starts_with("s_") {
            return Some("UnsafeMutableRawPointer".to_owned());
        }
        if is_identifier(rest) {
            return Some(rest.to_owned());
        }
        return None;
    }
    if is_class_like(text) {
        return Some(text.to_owned());
    }
    None
}

/// `id<A, B>` → `any A & B`; `id<A>` → `any A`; `id<NSObject>` → `AnyObject`.
fn swift_protocol_list(inner: &str) -> Option<String> {
    if inner.is_empty() {
        return None;
    }
    let names: Vec<&str> = inner.split(',').map(str::trim).collect();
    if names.iter().any(|name| !is_identifier(name)) {
        return None;
    }
    if names.len() == 1 && names[0] == "NSObject" {
        return Some("AnyObject".to_owned());
    }
    Some(format!("any {}", names.join(" & ")))
}

/// Parse an Objective-C block `R (^)(A, B)` or C function pointer
/// `R (*)(A, B)` into a Swift function type, or `None` for other text.
fn swift_function_pointer(text: &str) -> Option<String> {
    let text = text.trim();
    let marker = text.find('(')?;
    let (pointer, convention) = if text[marker..].starts_with("(^)") {
        (marker + "(^)".len(), "@convention(block)")
    } else if text[marker..].starts_with("(*)") {
        (marker + "(*)".len(), "@convention(c)")
    } else {
        return None;
    };
    let after = text[pointer..]
        .trim()
        .strip_prefix('(')?
        .strip_suffix(')')?;
    let result = text[..marker].trim();
    let swift_result = if result.is_empty() || result == "void" {
        "Void".to_owned()
    } else {
        swift_c_type(result)?
    };
    let mut params = Vec::new();
    if !after.trim().is_empty() && after.trim() != "void" {
        for arg in split_top_level(after, ',')? {
            params.push(swift_c_type(arg.trim())?);
        }
    }
    Some(format!(
        "{convention} ({}) -> {swift_result}",
        params.join(", ")
    ))
}

/// Whether a name has the conventional class spelling: a capitalised ASCII
/// identifier that is not a C type keyword in the tables.
fn is_class_like(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !is_known_c_type(name)
}

/// The Swift type spelling of a C/ABI type name from the emitter or the SDK
/// table.
///
/// Recognised forms (qualifiers `const`/`volatile`/nullability dropped
/// first):
/// * primitive and fixed-width C integer/float names → their Swift names
///   (`uint64_t` → `UInt64`, `int64_t` → `Int64`, `int32_t` → `Int32`,
///   `uint8_t` → `UInt8`, `long` → `Int`, `unsigned long` → `UInt`,
///   `int128_t`/`__int128` → `Int128`, `uint128_t` → `UInt128`, `void` →
///   `Void`, `size_t` → `Int`, `NSInteger` → `Int`, `BOOL` → `Bool`,
///   `SEL` → `Selector`, `instancetype` → `Self`, `NSRect` → `CGRect`);
/// * pointers to them → `UnsafeMutablePointer<T>` (`void *` and
///   `struct s_... *` → `UnsafeMutableRawPointer`, `char *` →
///   `UnsafeMutablePointer<CChar>`);
/// * Objective-C classes (`NSApplication *` → `NSApplication`), bridged
///   Foundation pointer classes (`NSString *` → `String`, `NSArray<T> *` →
///   `[T]`, `NSDictionary<K, V> *` → `[K: V]`, `NSSet<T> *` → `Set<T>`);
/// * `id` → `Any`, `id<Proto>` → `any Proto`, `id<NSObject>` → `AnyObject`;
/// * blocks and C function pointers → `@convention(block)`/`@convention(c)`
///   function types.
///
/// Anything not recognised is returned as trimmed normalized text: no
/// source type name is invented. Text longer than the bound is returned
/// unchanged.
pub fn swift_type(c_type: &str) -> String {
    if c_type.len() > MAX_TEXT {
        return c_type.to_owned();
    }
    let trimmed = c_type.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // A `const` pointee makes an immutable pointer: `const T *` →
    // `UnsafePointer<T>`, `const void *` → `UnsafeRawPointer`.
    if let Some(swift) = swift_const_pointer(trimmed) {
        return swift;
    }
    let normalized = normalize_type_text(trimmed);
    if let Some(swift) = swift_c_type(&normalized) {
        return swift;
    }
    normalized
}

/// `const T *` → `UnsafePointer<T>` and `const void *` → `UnsafeRawPointer`
/// (and `const struct s_... *` → `UnsafeRawPointer`); `None` for other
/// spellings.
fn swift_const_pointer(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    // `const` must qualify the pointee, not the pointer.
    let mut star = words.len();
    while star > 0 && words[star - 1].chars().all(|c| c == '*') {
        star -= 1;
    }
    let stars = words.len() - star;
    if stars != 1 || star == 0 {
        return None;
    }
    let pointee_words: Vec<&str> = words[..star]
        .iter()
        .filter(|word| !TYPE_QUALIFIERS.contains(*word))
        .copied()
        .collect();
    let has_const = words[..star].contains(&"const");
    if !has_const || pointee_words.is_empty() {
        return None;
    }
    let pointee = pointee_words.join(" ");
    if pointee == "void" {
        return Some("UnsafeRawPointer".to_owned());
    }
    if pointee.starts_with("struct s_") {
        return Some("UnsafeRawPointer".to_owned());
    }
    if let Some(swift) = swift_primitive(&pointee) {
        if swift == "Void" {
            return Some("UnsafeRawPointer".to_owned());
        }
        return Some(format!("UnsafePointer<{swift}>"));
    }
    Some(format!("UnsafePointer<{pointee}>"))
}

/// Convert a Swift metadata type path (as the demangler prints it:
/// `Swift.Optional<Swift.Array<Swift.String>>`, `Foundation.Notification`,
/// `__C.NSApplication`, `FixtureApp.AppDelegate`) into its Swift source
/// spelling.
///
/// * `__C.X` → `X` (a Clang-imported Objective-C class);
/// * `Swift.<Name>` drops the module for the standard library names above;
///   `Swift.Optional<T>` → `T?`, `Swift.Array<T>` → `[T]`,
///   `Swift.Dictionary<K, V>` → `[K: V]`, `Swift.Set<T>` → `Set<T>`, other
///   generic stdlib types keep their name with converted arguments;
/// * `Foundation.<Name>` drops the module for the Foundation names above
///   (`Foundation.Notification` → `Notification`);
/// * a path in another module is kept as written (`FixtureApp.AppDelegate`,
///   `FixtureApp.Holder<FixtureApp.Thing>` with converted arguments);
/// * a bare name is kept (`AppDelegate`, `Int`);
/// * tuple types keep labels (`(left: Swift.Int, right: Swift.Int)` →
///   `(left: Int, right: Int)`, `()` → `()`);
/// * a function/closure type converts its parameters, effect clause and
///   result and keeps the arrow (`(Swift.Int) async throws -> Swift.Bool` →
///   `(Int) async throws -> Bool`, `([FixtureApp.AppItem]) -> ()` →
///   `([FixtureApp.AppItem]) -> ()`, `((Swift.Int) -> ())?` →
///   `((Int) -> ())?`); `inout` parameters and leading attributes
///   (`@Sendable`, `@escaping`, `@convention(block)`, `@Module.Actor`) are
///   kept as written;
/// * optional suffixes `T?` / `T!` and collection shorthand `[T]` /
///   `[K: V]` convert like the `Swift.Optional` / `Swift.Array` /
///   `Swift.Dictionary` generic forms (a function type wrapped by an
///   optional is parenthesised: `Swift.Optional<(Swift.Int) -> ()>` →
///   `((Int) -> ())?`);
/// * a protocol composition `A & B` → `any A & B`;
/// * metatypes keep `.Type` / `.Protocol`.
///
/// Returns `None` for empty, overlong, unbalanced or otherwise malformed
/// paths, so the caller keeps the original text.
pub fn swift_type_from_metadata(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TEXT {
        return None;
    }
    let converted = metadata_type(trimmed, 0)?;
    if converted.len() > MAX_TEXT {
        return None;
    }
    Some(converted)
}

/// Recursive body of [`swift_type_from_metadata`].
fn metadata_type(text: &str, depth: usize) -> Option<String> {
    if depth > MAX_TYPE_DEPTH {
        return None;
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // Leading attributes on a type (`@Sendable`, `@escaping`,
    // `@autoclosure`, `@convention(block)`, `@Module.Actor`): kept as
    // written, with any trailing parenthesised argument.
    if text.starts_with('@') {
        let mut rest = text;
        let mut attributes: Vec<&str> = Vec::new();
        while rest.starts_with('@') {
            if attributes.len() >= 4 {
                return None;
            }
            let (attribute, after) = take_leading_attribute(rest)?;
            attributes.push(attribute);
            rest = after.trim_start();
        }
        if rest.is_empty() {
            return None;
        }
        let converted = metadata_type(rest, depth + 1)?;
        return Some(format!("{} {converted}", attributes.join(" ")));
    }
    // Function/closure type `(params) [async] [throws[(E)]] -> result`.
    if let Some((left, right)) = split_top_level_arrow(text) {
        let left = left.trim();
        let right = right.trim();
        if left.is_empty() || right.is_empty() {
            return None;
        }
        let (params_inner, effects_text) = take_paren_group(left)?;
        let params = if params_inner.trim().is_empty() {
            "()".to_owned()
        } else {
            let items = split_top_level(params_inner, ',')?;
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(format_parameter(item, depth)?);
            }
            format!("({})", parts.join(", "))
        };
        let effects = metadata_effects(effects_text.trim(), depth)?;
        let result = metadata_type(right, depth + 1)?;
        let clause = if effects.is_empty() {
            String::new()
        } else {
            format!(" {effects}")
        };
        return Some(format!("{params}{clause} -> {result}"));
    }
    // Optional / implicitly unwrapped optional suffix: `T?`, `T!`.
    if let Some(suffix) = text.chars().last().filter(|ch| matches!(ch, '?' | '!')) {
        let base = text[..text.len() - suffix.len_utf8()].trim_end();
        if base.is_empty() {
            return None;
        }
        let converted = metadata_type(base, depth + 1)?;
        return Some(optional_suffix(&converted, suffix));
    }
    // Tuple type: `(a, b)`, `(label: a, b)`, `()`.
    if text.starts_with('(') {
        if !text.ends_with(')') {
            return None;
        }
        let inner = &text[1..text.len() - 1];
        if inner.trim().is_empty() {
            return Some("()".to_owned());
        }
        let items = split_top_level(inner, ',')?;
        let mut parts = Vec::with_capacity(items.len());
        for item in items {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            match split_label(item) {
                Some((label, rest)) => {
                    if !is_identifier(label) {
                        return None;
                    }
                    parts.push(format!(
                        "{label}: {}",
                        metadata_type(rest.trim(), depth + 1)?
                    ));
                }
                None => parts.push(metadata_type(item, depth + 1)?),
            }
        }
        return Some(format!("({})", parts.join(", ")));
    }
    // Collection shorthand: `[T]` or `[K: V]`.
    if text.starts_with('[') {
        if !text.ends_with(']') {
            return None;
        }
        let inner = text[1..text.len() - 1].trim();
        if inner.is_empty() {
            return None;
        }
        let parts = split_top_level(inner, ':')?;
        return match parts.as_slice() {
            [only] => Some(format!("[{}]", metadata_type(only.trim(), depth + 1)?)),
            [key, value] => Some(format!(
                "[{}: {}]",
                metadata_type(key.trim(), depth + 1)?,
                metadata_type(value.trim(), depth + 1)?
            )),
            _ => None,
        };
    }
    // A metatype suffix stays.
    if let Some(base) = text.strip_suffix(".Type") {
        if base.is_empty() {
            return None;
        }
        let converted = metadata_type(base, depth + 1)?;
        return Some(format!("{converted}.Type"));
    }
    if let Some(base) = text.strip_suffix(".Protocol") {
        if base.is_empty() {
            return None;
        }
        let converted = metadata_type(base, depth + 1)?;
        return Some(format!("{converted}.Protocol"));
    }
    // Protocol composition `A & B`.
    let parts = split_top_level(text, '&')?;
    if parts.len() > 1 {
        let converted: Option<Vec<String>> = parts
            .iter()
            .map(|part| metadata_type(part.trim(), depth + 1))
            .collect();
        return Some(format!("any {}", converted?.join(" & ")));
    }
    // Generic application `Base<Arg, ...>`.
    if let Some((base, args)) = split_generic(text) {
        let converted: Option<Vec<String>> = args
            .iter()
            .map(|arg| metadata_type(arg.trim(), depth + 1))
            .collect();
        let converted = converted?;
        let joined = converted.join(", ");
        let (module, name) = split_module_name(base)?;
        if module == Some("Swift") {
            return match (name, converted.as_slice()) {
                ("Optional", [only]) => Some(optional_suffix(only, '?')),
                ("ImplicitlyUnwrappedOptional", [only]) => Some(optional_suffix(only, '!')),
                ("Array", [only]) => Some(format!("[{only}]")),
                ("ArraySlice", [only]) => Some(format!("ArraySlice<{only}>")),
                ("ContiguousArray", [only]) => Some(format!("ContiguousArray<{only}>")),
                ("Dictionary", [key, value]) => Some(format!("[{key}: {value}]")),
                ("Set", [only]) => Some(format!("Set<{only}>")),
                ("Optional" | "ImplicitlyUnwrappedOptional", _) => None,
                _ if SWIFT_STDLIB_NAMES.contains(&name) => Some(format!("{name}<{joined}>")),
                _ => Some(format!("Swift.{name}<{joined}>")),
            };
        }
        if module == Some("Foundation") && FOUNDATION_NAMES.contains(&name) {
            return Some(format!("{name}<{joined}>"));
        }
        return Some(format!("{base}<{joined}>"));
    }
    // Non-generic name: qualified or bare.
    let (module, name) = split_module_name(text)?;
    match module {
        Some("__C") => is_identifier(name).then(|| name.to_owned()),
        Some("Swift") => {
            if name == "Optional" || name == "ImplicitlyUnwrappedOptional" {
                // Optional without its argument is not a Swift spelling.
                return None;
            }
            if SWIFT_STDLIB_NAMES.contains(&name) {
                Some(name.to_owned())
            } else if is_identifier(name) {
                Some(format!("Swift.{name}"))
            } else {
                None
            }
        }
        Some("Foundation") => {
            if FOUNDATION_NAMES.contains(&name) {
                Some(name.to_owned())
            } else if is_identifier(name) {
                Some(format!("Foundation.{name}"))
            } else {
                None
            }
        }
        Some(_) => {
            // A user module path stays qualified; every component is an
            // identifier.
            if text.split('.').all(is_identifier) {
                Some(text.to_owned())
            } else {
                None
            }
        }
        None => is_identifier(name).then(|| name.to_owned()),
    }
}

/// Append an optional marker to a converted type, parenthesising a function
/// type so `(Int) -> ()` becomes `((Int) -> ())?` and not `(Int) -> ()?`.
fn optional_suffix(converted: &str, suffix: char) -> String {
    if split_top_level_arrow(converted).is_some() {
        format!("({converted}){suffix}")
    } else {
        format!("{converted}{suffix}")
    }
}

/// Read one leading type attribute `@Name[.Name...][(args)]` from `text`
/// (which starts with `@`): returns the attribute text verbatim and the
/// rest of the text. `None` for a malformed or unterminated attribute.
fn take_leading_attribute(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'@') {
        return None;
    }
    let mut end = 1usize;
    loop {
        let start = end;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        if end == start {
            return None;
        }
        if end < bytes.len() && bytes[end] == b'.' {
            end += 1;
            continue;
        }
        break;
    }
    // An attribute argument list `(...)`: balanced, non-empty, identifier
    // text only (`@convention(block)`).
    if bytes.get(end) == Some(&b'(') {
        let mut depth = 0i32;
        let mut index = end;
        while index < bytes.len() {
            match bytes[index] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        index += 1;
                        break;
                    }
                }
                b if b.is_ascii_control() => return None,
                _ => {}
            }
            index += 1;
        }
        if depth != 0 || index > bytes.len() {
            return None;
        }
        let inner = &text[end + 1..index - 1];
        if inner.trim().is_empty()
            || !inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b' '))
        {
            return None;
        }
        end = index;
    }
    Some((&text[..end], &text[end..]))
}

/// Split `text` at its first top-level `->` (outside `()`, `<>`, `[]`).
/// `None` when there is no top-level arrow or the brackets are unbalanced.
fn split_top_level_arrow(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'-' && bytes.get(index + 1) == Some(&b'>') {
            if depth == 0 {
                return Some((&text[..index], &text[index + 2..]));
            }
            // An arrow inside brackets is not a closing angle bracket.
            index += 2;
            continue;
        }
        match bytes[index] {
            b'(' | b'<' | b'[' => depth += 1,
            b')' | b'>' | b']' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Split a parenthesised group at the start of `text`: `(inner, rest)`.
fn take_paren_group(text: &str) -> Option<(&str, &str)> {
    if !text.starts_with('(') {
        return None;
    }
    let mut depth = 0i32;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[1..index], &text[index + 1..]));
                }
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

/// Convert one function-type parameter: `label: Type`, `inout Type` or
/// `Type`.
fn format_parameter(item: &str, depth: usize) -> Option<String> {
    let item = item.trim();
    if item.is_empty() {
        return None;
    }
    match split_label(item) {
        Some((label, rest)) => {
            if !is_identifier(label) {
                return None;
            }
            Some(format!(
                "{label}: {}",
                metadata_parameter(rest.trim(), depth)?
            ))
        }
        None => metadata_parameter(item, depth),
    }
}

/// Convert a parameter's type, keeping an `inout` marker in front of it.
fn metadata_parameter(text: &str, depth: usize) -> Option<String> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("inout")
        && rest.starts_with(|ch: char| ch.is_whitespace())
    {
        let rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        return Some(format!("inout {}", metadata_type(rest, depth + 1)?));
    }
    metadata_type(text, depth + 1)
}

/// Convert a function type's effect clause before the arrow: empty,
/// `async`, `throws`, `throws(Error)` or `rethrows` (in the order written,
/// joined by single spaces). `None` for any other word.
fn metadata_effects(text: &str, depth: usize) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if out.len() >= 3 {
            return None;
        }
        let word_end = rest
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .unwrap_or(rest.len());
        if word_end == 0 {
            return None;
        }
        let word = &rest[..word_end];
        let after = rest[word_end..].trim_start();
        match word {
            "async" => {
                out.push("async".to_owned());
                rest = after;
            }
            "rethrows" => {
                out.push("rethrows".to_owned());
                rest = after;
            }
            "throws" => {
                if after.starts_with('(') {
                    let (inner, remainder) = take_paren_group(after)?;
                    let converted = metadata_type(inner.trim(), depth + 1)?;
                    out.push(format!("throws({converted})"));
                    rest = remainder.trim_start();
                } else {
                    out.push("throws".to_owned());
                    rest = after;
                }
            }
            _ => return None,
        }
    }
    Some(out.join(" "))
}

/// Split `Module.Name` at the last dot: `(Some(module), name)` or
/// `(None, bare)`; `None` for empty parts or a dotted tail that is not an
/// identifier.
fn split_module_name(text: &str) -> Option<(Option<&str>, &str)> {
    match text.rsplit_once('.') {
        Some((module, name)) => {
            if module.is_empty() || !is_identifier(name) {
                return None;
            }
            // A module path may have several components (`FixtureKit.Models`);
            // each is an identifier.
            if !module.split('.').all(is_identifier) {
                return None;
            }
            Some((Some(module), name))
        }
        None => is_identifier(text).then_some((None, text)),
    }
}

/// Split a tuple element `label: Type` at its first top-level `:`.
fn split_label(item: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    let mut chars = item.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        // `->` is an arrow, not a closing angle bracket.
        if ch == '-' && chars.peek().is_some_and(|(_, next)| *next == '>') {
            chars.next();
            continue;
        }
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => depth -= 1,
            ':' if depth == 0 => return Some((&item[..index], &item[index + 1..])),
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Operator spelling
// ---------------------------------------------------------------------------

/// The Swift spelling of an emitted binary or comparison operator symbol.
///
/// Swift's arithmetic, bitwise, comparison and logical operators have the
/// same symbols as C, so those are returned unchanged; an unknown or empty
/// symbol is also returned unchanged: nothing is rewritten speculatively.
pub fn swift_binary_op(op: &str) -> &str {
    op
}

// ---------------------------------------------------------------------------
// Expression rewriting
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Ident,
    Number,
    String,
    Char,
    Comment,
    Punct,
}

/// A token of C text. `space_before` records whether whitespace preceded it
/// in the source, so re-joining can keep the original layout.
#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
    space_before: bool,
}

/// C operators kept as one token by the lexer (longest first).
const OPERATORS: [&str; 24] = [
    "<<=", ">>=", "->", "++", "--", "&&", "||", "==", "!=", "<=", ">=", "<<", ">>", "+=", "-=",
    "*=", "/=", "%=", "|=", "&=", "^=", "::", "...", "^^",
];

/// Split `text` into C tokens: identifiers, numbers, string/char literals
/// (escapes kept), comments (verbatim) and punctuation. Returns `None` when
/// the text has more than [`MAX_TOKENS`] tokens.
fn lex(text: &str) -> Option<Vec<Token>> {
    let mut tokens: Vec<Token> = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    let mut space_before = false;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if ch.is_ascii_whitespace() {
            space_before = true;
            index += 1;
            continue;
        }
        if tokens.len() >= MAX_TOKENS {
            return None;
        }
        let start = index;
        let kind;
        if ch == '/' && bytes.get(index + 1) == Some(&b'/') {
            index = text[index..]
                .find('\n')
                .map_or(text.len(), |offset| index + offset);
            kind = TokenKind::Comment;
        } else if ch == '/' && bytes.get(index + 1) == Some(&b'*') {
            index = text[index + 2..]
                .find("*/")
                .map_or(text.len(), |offset| index + 2 + offset + 2);
            kind = TokenKind::Comment;
        } else if ch == '"' || ch == '\'' {
            let quote = ch;
            let mut end = index + 1;
            let mut chars = text[end..].chars();
            while let Some(c) = chars.next() {
                end += c.len_utf8();
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        end += escaped.len_utf8();
                    }
                    continue;
                }
                if c == quote {
                    break;
                }
            }
            index = end;
            kind = if quote == '"' {
                TokenKind::String
            } else {
                TokenKind::Char
            };
        } else if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let mut end = index + 1;
            for c in text[end..].chars() {
                if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            index = end;
            kind = TokenKind::Ident;
        } else if ch.is_ascii_digit() {
            let mut end = index + 1;
            for c in text[end..].chars() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            // A single `.` between digits is part of a float literal; a `..`
            // is not.
            if end < text.len()
                && text.as_bytes()[end] == b'.'
                && text.as_bytes().get(end + 1).is_some_and(u8::is_ascii_digit)
            {
                end += 1;
                for c in text[end..].chars() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        end += c.len_utf8();
                    } else {
                        break;
                    }
                }
            }
            index = end;
            kind = TokenKind::Number;
        } else {
            let rest = &text[index..];
            let len = OPERATORS
                .iter()
                .find(|op| rest.starts_with(**op))
                .map(|op| op.len())
                .unwrap_or_else(|| ch.len_utf8());
            index += len;
            kind = TokenKind::Punct;
        }
        tokens.push(Token {
            kind,
            text: text[start..index].to_owned(),
            space_before,
        });
        space_before = false;
    }
    Some(tokens)
}

/// Re-join tokens keeping each token's original `space_before`, except that
/// a space is always put between two word tokens (so a rewrite cannot glue
/// an identifier to a number) and never before `,`, `;` or `)`.
fn join_tokens(tokens: &[Token]) -> String {
    let mut out = String::new();
    for (index, token) in tokens.iter().enumerate() {
        if index > 0 {
            let prev = &tokens[index - 1];
            let words = is_word(prev) && is_word(token);
            let tight_punct = matches!(token.text.as_str(), "," | ";" | ")" | "]" | ".");
            let tight_after = matches!(prev.text.as_str(), "(" | "[" | "." | "!");
            let space = if words {
                true
            } else if tight_punct || tight_after {
                false
            } else {
                token.space_before
            };
            if space {
                out.push(' ');
            }
        }
        out.push_str(&token.text);
    }
    out
}

fn is_word(token: &Token) -> bool {
    matches!(
        token.kind,
        TokenKind::Ident | TokenKind::Number | TokenKind::String | TokenKind::Char
    )
}

/// Read a parenthesised C cast starting at `tokens[open] == "("`, returning
/// `(tokens consumed, type text)`. The parentheses must hold only type
/// words and `*`.
fn cast_at(tokens: &[Token], open: usize) -> Option<(usize, String)> {
    if tokens.get(open)?.text != "(" {
        return None;
    }
    let mut index = open + 1;
    let mut parts: Vec<&str> = Vec::new();
    while let Some(token) = tokens.get(index) {
        if token.text == ")" {
            if parts.is_empty() {
                return None;
            }
            let ty = parts.join(" ");
            return Some((index - open + 1, ty));
        }
        if token.kind == TokenKind::Ident || token.text == "*" {
            parts.push(&token.text);
        } else {
            return None;
        }
        index += 1;
        if parts.len() > 10 {
            return None;
        }
    }
    None
}

/// Whether `ty` names an integer/float/typedef type in the tables (not a
/// pointer, not `void`).
fn scalar_type(ty: &str) -> Option<&'static str> {
    let ty = ty.trim();
    if ty.contains('*') {
        return None;
    }
    let swift = swift_primitive(ty)?;
    // `Void` has no constructor; `CGRect`/`CGPoint`/... and `Selector`/`Self`
    // are not integer constructors either. The integer widths and the
    // 128-bit pair (`uint128_t`/`int128_t`/`__int128`) rewrite.
    (swift != "Void").then_some(swift)
}

/// The index just past the parenthesised group that opens at `tokens[open]`
/// (which must be `(`), or `None` when it is unbalanced.
fn closing_paren(tokens: &[Token], open: usize) -> Option<usize> {
    if tokens.get(open)?.text != "(" {
        return None;
    }
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        match token.text.as_str() {
            "(" => depth += 1,
            ")" => {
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

/// Keywords after which an expression (and a cast or dereference) may start.
const EXPRESSION_KEYWORDS: [&str; 23] = [
    "return", "case", "sizeof", "else", "do", "throw", "await", "in", "is", "as", "let", "var",
    "where", "if", "while", "for", "switch", "default", "goto", "break", "continue", "typeof",
    "alignof",
];

/// Whether `previous` can end an operand: an identifier that is not an
/// expression keyword, a number, a string literal, or the closing `)`/`]`.
/// When it cannot, a following `(` or `*` begins a cast or a dereference.
fn ends_operand(previous: &Token) -> bool {
    match previous.kind {
        TokenKind::Number | TokenKind::String | TokenKind::Char => true,
        TokenKind::Ident => !EXPRESSION_KEYWORDS.contains(&previous.text.as_str()),
        TokenKind::Punct => matches!(previous.text.as_str(), ")" | "]"),
        TokenKind::Comment => false,
    }
}

/// Rewrite a token sequence (recursively for nested casts). Returns the new
/// tokens; the text of an unrecognised sequence is copied token for token.
fn rewrite_tokens(tokens: &[Token]) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut index = 0usize;
    while index < tokens.len() {
        let token = &tokens[index];
        // The emitter's `/* arguments inferred */` note is dropped; its
        // leading space is not kept.
        if token.kind == TokenKind::Comment && token.text == "/* arguments inferred */" {
            index += 1;
            continue;
        }
        if token.kind == TokenKind::Punct
            && token.text == "*"
            && let Some((consumed, rewritten)) = rewrite_deref_cast(tokens, index)
        {
            out.extend(rewritten);
            index += consumed;
            continue;
        }
        if token.kind == TokenKind::Punct
            && token.text == "*"
            && let Some((consumed, rewritten)) = rewrite_deref_address(tokens, index)
        {
            out.extend(rewritten);
            index += consumed;
            continue;
        }
        if token.kind == TokenKind::Punct && token.text == "(" {
            if let Some((consumed, rewritten)) = rewrite_cast(tokens, index) {
                out.extend(rewritten);
                index += consumed;
                continue;
            }
            // Not a cast: copy the whole parenthesised group with its
            // contents recursively rewritten.
            if let Some(close) = closing_paren(tokens, index) {
                out.push(token.clone());
                let inner = rewrite_tokens(&tokens[index + 1..close - 1]);
                extend_inner(&mut out, inner);
                out.push(Token {
                    kind: TokenKind::Punct,
                    text: ")".to_owned(),
                    space_before: false,
                });
                index = close;
                continue;
            }
        }
        out.push(token.clone());
        index += 1;
    }
    out
}

/// One postfix step at `end`: a call `(...)`, a member `.name` / `->name`,
/// a subscript `[...]` or generic type arguments `<...>`. Returns the
/// index just past it, or `None` when the token at `end` does not
/// continue a postfix expression.
fn postfix_step(tokens: &[Token], end: usize) -> Option<usize> {
    match tokens
        .get(end)
        .map(|token| (token.kind, token.text.as_str()))
    {
        Some((TokenKind::Punct, "<")) => {
            if !is_generic_type_head(tokens, end) {
                return None;
            }
            generic_angle_end(tokens, end)
        }
        Some((TokenKind::Punct, "(")) => closing_paren(tokens, end),
        Some((TokenKind::Punct, "[")) => {
            let mut depth = 0i32;
            let mut index = end;
            while let Some(token) = tokens.get(index) {
                match token.text.as_str() {
                    "[" => depth += 1,
                    "]" => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(index + 1);
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            None
        }
        Some((TokenKind::Punct, "." | "->")) => {
            if matches!(
                tokens.get(end + 1).map(|token| token.kind),
                Some(TokenKind::Ident)
            ) {
                Some(end + 2)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether the `<` at `open` starts generic type arguments rather than a
/// comparison: it directly follows an identifier that begins with an
/// uppercase ASCII letter (`Array<...>`, `Set<...>`, `Dictionary<...>`,
/// `Holder<...>`) with no whitespace before the `<`. A lowercase
/// identifier (`a < b`) or a spaced comparator (`A < B`) is not a type
/// head.
fn is_generic_type_head(tokens: &[Token], open: usize) -> bool {
    if open == 0 || tokens.get(open).is_none_or(|token| token.space_before) {
        return false;
    }
    let previous = &tokens[open - 1];
    previous.kind == TokenKind::Ident
        && previous
            .text
            .starts_with(|ch: char| ch.is_ascii_uppercase())
}

/// The index just past the closing angle bracket of generic type
/// arguments opening at `open` (`<`), or `None` when the brackets do not
/// close cleanly. `>>` (one lexer token) closes two nested lists; `->` is
/// an arrow, not a closing bracket; parentheses and brackets inside the
/// arguments are balanced; an operator token that cannot occur in a type
/// (`>=`, `<=`, `<<`, `=`, ...) makes the group invalid.
fn generic_angle_end(tokens: &[Token], open: usize) -> Option<usize> {
    if tokens.get(open)?.kind != TokenKind::Punct || tokens[open].text != "<" {
        return None;
    }
    let mut angle = 0i32;
    let mut round = 0i32;
    let mut square = 0i32;
    let mut index = open;
    while let Some(token) = tokens.get(index) {
        if token.kind == TokenKind::Punct {
            match token.text.as_str() {
                "(" => round += 1,
                ")" => {
                    round -= 1;
                    if round < 0 {
                        return None;
                    }
                }
                "[" => square += 1,
                "]" => {
                    square -= 1;
                    if square < 0 {
                        return None;
                    }
                }
                "<" => angle += 1,
                ">" => {
                    angle -= 1;
                    if angle == 0 {
                        return (round == 0 && square == 0).then_some(index + 1);
                    }
                    if angle < 0 {
                        return None;
                    }
                }
                ">>" => {
                    // One `>>` token closes two nested argument lists.
                    if angle < 2 {
                        return None;
                    }
                    angle -= 2;
                    if angle == 0 {
                        return (round == 0 && square == 0).then_some(index + 1);
                    }
                }
                "->" | "." | "," | ":" | "*" | "&" | "?" | "!" | "..." | "::" | "~" | "@" => {}
                _ => return None,
            }
        }
        index += 1;
    }
    None
}

/// Whether a postfix scan stopped at an opening `<` that looks like a
/// generic type argument list whose brackets did not close: rewriting
/// the operand only up to the identifier would split the type name from
/// its arguments, so the caller leaves the original tokens unchanged.
fn postfix_stops_on_open_angle(tokens: &[Token], end: usize) -> bool {
    tokens
        .get(end)
        .is_some_and(|token| token.kind == TokenKind::Punct && token.text == "<")
        && is_generic_type_head(tokens, end)
}

/// The end of the postfix chain continuing at `end` (the token after an
/// identifier or a parenthesised group).
fn postfix_after(tokens: &[Token], mut end: usize) -> usize {
    while let Some(next) = postfix_step(tokens, end) {
        end = next;
        if end > MAX_TOKENS {
            break;
        }
    }
    end
}

/// The end index of the postfix expression that starts at `start` (an
/// identifier): chains of `(...)` calls, `.name` member accesses,
/// `[...]` subscripts and `<...>` generic type arguments.
fn postfix_end(tokens: &[Token], start: usize) -> usize {
    postfix_after(tokens, start + 1)
}

/// Rewrite `(T) X` → `T(X)` for a scalar integer/float/typedef `T`, unless
/// the `(` directly follows an operand (`f (int)x` is not a cast).
fn rewrite_cast(tokens: &[Token], open: usize) -> Option<(usize, Vec<Token>)> {
    // A cast never follows an operand directly (`f (int)x` is not a cast).
    if let Some(previous) = open.checked_sub(1).and_then(|i| tokens.get(i))
        && ends_operand(previous)
    {
        return None;
    }
    rewrite_cast_at(tokens, open)
}

/// [`rewrite_cast`] at a position where an operand is expected: the operand
/// is an identifier or number, a string/char literal, a unary prefix
/// `-`/`~`/`!` with its operand, a parenthesised group `(expr)` (with any
/// trailing postfix chain) or another scalar cast `(T)X`. Returns the
/// tokens consumed from the cast's `(`.
fn rewrite_cast_at(tokens: &[Token], open: usize) -> Option<(usize, Vec<Token>)> {
    let (consumed, ty) = cast_at(tokens, open)?;
    let swift = scalar_type(&ty)?;
    let operand_index = open + consumed;
    let operand_token = tokens.get(operand_index)?;
    let space_before = tokens[open].space_before;
    let mut out: Vec<Token> = Vec::new();
    out.push(Token {
        kind: TokenKind::Ident,
        text: swift.to_owned(),
        space_before,
    });
    out.push(Token {
        kind: TokenKind::Punct,
        text: "(".to_owned(),
        space_before: false,
    });
    let after_operand = match operand_token.kind {
        TokenKind::Ident => {
            // A postfix expression: `x`, `foo()`, `a.b`, `p[i]`,
            // `foo().bar`, `Array<Int>.self`.
            let end = postfix_end(tokens, operand_index);
            if postfix_stops_on_open_angle(tokens, end) {
                return None;
            }
            let mut operand = rewrite_tokens(&tokens[operand_index..end]);
            if let Some(first) = operand.first_mut() {
                first.space_before = false;
            }
            out.extend(operand);
            end
        }
        TokenKind::Number | TokenKind::String | TokenKind::Char => {
            let mut operand = operand_token.clone();
            operand.space_before = false;
            out.push(operand);
            operand_index + 1
        }
        TokenKind::Punct if operand_token.text == "(" => {
            // `(T)(U)x`: the operand of the outer cast is a cast itself.
            if let Some((nested_consumed, nested)) = rewrite_cast_at(tokens, operand_index) {
                extend_inner(&mut out, nested);
                operand_index + nested_consumed
            } else {
                let close = closing_paren(tokens, operand_index)?;
                let inner_tokens = &tokens[operand_index + 1..close - 1];
                let end = postfix_after(tokens, close);
                if postfix_stops_on_open_angle(tokens, end) {
                    return None;
                }
                if end > close {
                    // `(T)(expr).field`: the member access applies to the
                    // group, so a compound group keeps its parentheses
                    // inside `T(...)`.
                    if inner_tokens.len() == 1 && inner_tokens[0].kind == TokenKind::Ident {
                        let mut inner = inner_tokens[0].clone();
                        inner.space_before = false;
                        out.push(inner);
                    } else {
                        out.push(Token {
                            kind: TokenKind::Punct,
                            text: "(".to_owned(),
                            space_before: false,
                        });
                        extend_inner(&mut out, rewrite_tokens(inner_tokens));
                        out.push(Token {
                            kind: TokenKind::Punct,
                            text: ")".to_owned(),
                            space_before: false,
                        });
                    }
                    extend_inner(&mut out, rewrite_tokens(&tokens[close..end]));
                } else {
                    let inner = rewrite_tokens(inner_tokens);
                    if let Some(chain) = strip_zero_offset(&inner) {
                        extend_inner(&mut out, chain);
                    } else {
                        extend_inner(&mut out, inner);
                    }
                }
                end
            }
        }
        TokenKind::Punct if operand_token.text == "*" => {
            // `Int64(*(uint64_t*)(p))`: a raw dereference-cast operand —
            // `(p).pointee`; the result is `Int64((p).pointee)`.
            let (deref_consumed, deref) = rewrite_deref_cast_after(tokens, operand_index, true)?;
            extend_inner(&mut out, deref);
            operand_index + deref_consumed
        }
        TokenKind::Punct if matches!(operand_token.text.as_str(), "-" | "~" | "!") => {
            // `Int64(-x)`: the unary prefix and its operand, recursively
            // rewritten.
            let mut prefix = operand_token.clone();
            prefix.space_before = false;
            out.push(prefix);
            let value = tokens.get(operand_index + 1)?;
            match value.kind {
                TokenKind::Ident => {
                    // A postfix operand: `(T)-foo()`, `(T)~a.b`.
                    let end = postfix_end(tokens, operand_index + 1);
                    if postfix_stops_on_open_angle(tokens, end) {
                        return None;
                    }
                    let mut operand = rewrite_tokens(&tokens[operand_index + 1..end]);
                    if let Some(first) = operand.first_mut() {
                        first.space_before = false;
                    }
                    out.extend(operand);
                    end
                }
                TokenKind::Number => {
                    let mut value = value.clone();
                    value.space_before = false;
                    out.push(value);
                    operand_index + 2
                }
                TokenKind::Punct if value.text == "(" => {
                    if let Some((nested_consumed, nested)) =
                        rewrite_cast_at(tokens, operand_index + 1)
                    {
                        extend_inner(&mut out, nested);
                        operand_index + 1 + nested_consumed
                    } else {
                        let close = closing_paren(tokens, operand_index + 1)?;
                        let inner_tokens = &tokens[operand_index + 2..close - 1];
                        let end = postfix_after(tokens, close);
                        if postfix_stops_on_open_angle(tokens, end) {
                            return None;
                        }
                        if inner_tokens.len() == 1 && inner_tokens[0].kind == TokenKind::Ident {
                            let mut inner = inner_tokens[0].clone();
                            inner.space_before = false;
                            if end > close {
                                // `-(x).field`: the member access binds
                                // tighter than the prefix; keep the group.
                                out.push(Token {
                                    kind: TokenKind::Punct,
                                    text: "(".to_owned(),
                                    space_before: false,
                                });
                                out.push(inner);
                                out.push(Token {
                                    kind: TokenKind::Punct,
                                    text: ")".to_owned(),
                                    space_before: false,
                                });
                                extend_inner(&mut out, rewrite_tokens(&tokens[close..end]));
                            } else {
                                out.push(inner);
                            }
                        } else {
                            // `-(a + b)`: the prefix applies to the whole
                            // group, so its parentheses are kept.
                            out.push(Token {
                                kind: TokenKind::Punct,
                                text: "(".to_owned(),
                                space_before: false,
                            });
                            extend_inner(&mut out, rewrite_tokens(inner_tokens));
                            out.push(Token {
                                kind: TokenKind::Punct,
                                text: ")".to_owned(),
                                space_before: false,
                            });
                            if end > close {
                                extend_inner(&mut out, rewrite_tokens(&tokens[close..end]));
                            }
                        }
                        end
                    }
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    out.push(Token {
        kind: TokenKind::Punct,
        text: ")".to_owned(),
        space_before: false,
    });
    Some((after_operand - open, out))
}

/// Push a group's rewritten inner tokens into `out`, without a leading
/// space on the first one.
fn extend_inner(out: &mut Vec<Token>, inner: Vec<Token>) {
    for (offset, token) in inner.into_iter().enumerate() {
        let mut token = token;
        if offset == 0 {
            token.space_before = false;
        }
        out.push(token);
    }
}

/// Rewrite `*(T *) X` → `X.pointee` for a scalar pointee type. The operand
/// is a parenthesised group `(expr)` — which becomes `(expr).pointee`, or
/// `ident.pointee` for a single identifier — or an identifier/number token.
fn rewrite_deref_cast(tokens: &[Token], star: usize) -> Option<(usize, Vec<Token>)> {
    rewrite_deref_cast_after(tokens, star, false)
}

/// [`rewrite_deref_cast`]; `after_cast` allows the `*` to follow a `)`, which
/// is a dereference when the parenthesised group was a scalar cast
/// (`(int64_t)*(uint64_t*)(p)`).
fn rewrite_deref_cast_after(
    tokens: &[Token],
    star: usize,
    after_cast: bool,
) -> Option<(usize, Vec<Token>)> {
    if tokens.get(star)?.text != "*" {
        return None;
    }
    // The `*` must be a unary dereference: it cannot follow an operand
    // (multiplication), except a `)` when that `)` closed a scalar cast
    // (`(int64_t)*(uint64_t*)(p)`).
    if let Some(previous) = star.checked_sub(1).and_then(|i| tokens.get(i))
        && ends_operand(previous)
        && !(after_cast && previous.text == ")")
    {
        return None;
    }
    let (consumed, ty) = cast_at(tokens, star + 1)?;
    // `*(T*)` needs the pointer star in the type: `*(uint64_t*)x`.
    let pointee = strip_pointer(&ty)?;
    let pointee = normalize_type_text(pointee);
    scalar_type(&pointee)?;
    let operand_index = star + 1 + consumed;
    let operand = tokens.get(operand_index)?;
    let space_before = tokens[star].space_before;
    let mut out: Vec<Token> = Vec::new();
    let next_index = if operand.text == "(" {
        // `*(T*)(U)x`: the operand is a cast itself.
        if let Some((nested_consumed, mut nested)) = rewrite_cast_at(tokens, operand_index) {
            if let Some(first) = nested.first_mut() {
                first.space_before = space_before;
            }
            out.extend(nested);
            operand_index + nested_consumed
        } else {
            let close = closing_paren(tokens, operand_index)?;
            let inner_tokens = &tokens[operand_index + 1..close - 1];
            let end = postfix_after(tokens, close);
            if postfix_stops_on_open_angle(tokens, end) {
                return None;
            }
            if inner_tokens.len() == 1 && inner_tokens[0].kind == TokenKind::Ident {
                out.push(Token {
                    kind: TokenKind::Ident,
                    text: inner_tokens[0].text.clone(),
                    space_before,
                });
            } else {
                out.push(Token {
                    kind: TokenKind::Punct,
                    text: "(".to_owned(),
                    space_before,
                });
                extend_inner(&mut out, rewrite_tokens(inner_tokens));
                out.push(Token {
                    kind: TokenKind::Punct,
                    text: ")".to_owned(),
                    space_before: false,
                });
            }
            if end > close {
                // `*(T*)(expr).field`: the member access applies to the
                // group, before the dereference.
                extend_inner(&mut out, rewrite_tokens(&tokens[close..end]));
            }
            end
        }
    } else if operand.text == "&" {
        // `*(uint64_t*)&symbol` — the address of a symbol or variable (or a
        // member/subscript chain on one).
        let value = tokens.get(operand_index + 1)?;
        if !matches!(value.kind, TokenKind::Ident) {
            return None;
        }
        out.push(Token {
            kind: TokenKind::Punct,
            text: "(".to_owned(),
            space_before,
        });
        out.push(Token {
            kind: TokenKind::Punct,
            text: "&".to_owned(),
            space_before: false,
        });
        let end = postfix_end(tokens, operand_index + 1);
        if postfix_stops_on_open_angle(tokens, end) {
            return None;
        }
        let mut chain = rewrite_tokens(&tokens[operand_index + 1..end]);
        if let Some(first) = chain.first_mut() {
            first.space_before = false;
        }
        out.extend(chain);
        out.push(Token {
            kind: TokenKind::Punct,
            text: ")".to_owned(),
            space_before: false,
        });
        end
    } else if operand.kind == TokenKind::Ident {
        // A postfix chain: `v1`, `foo()`, `a.b`, `arr[i]`; the dereference
        // applies to the whole chain.
        let end = postfix_end(tokens, operand_index);
        if postfix_stops_on_open_angle(tokens, end) {
            return None;
        }
        let mut base = rewrite_tokens(&tokens[operand_index..end]);
        if let Some(first) = base.first_mut() {
            first.space_before = space_before;
        }
        out.extend(base);
        end
    } else if operand.kind == TokenKind::Number {
        let mut base = operand.clone();
        base.space_before = space_before;
        out.push(base);
        operand_index + 1
    } else {
        return None;
    };
    out.push(Token {
        kind: TokenKind::Punct,
        text: ".".to_owned(),
        space_before: false,
    });
    out.push(Token {
        kind: TokenKind::Ident,
        text: "pointee".to_owned(),
        space_before: false,
    });
    Some((next_index - star, out))
}

/// Rewrite `*&X` → `X` for a simple lvalue chain `X` (`v1`,
/// `self.field`, `arr[i]`): the address-of and dereference cancel. A `*`
/// after an operand is multiplication and stays.
fn rewrite_deref_address(tokens: &[Token], star: usize) -> Option<(usize, Vec<Token>)> {
    if tokens.get(star)?.text != "*" {
        return None;
    }
    if let Some(previous) = star.checked_sub(1).and_then(|i| tokens.get(i))
        && ends_operand(previous)
    {
        return None;
    }
    let amp = star + 1;
    if tokens.get(amp)?.kind != TokenKind::Punct || tokens.get(amp)?.text != "&" {
        return None;
    }
    let operand = tokens.get(amp + 1)?;
    if operand.kind != TokenKind::Ident {
        return None;
    }
    let end = postfix_end(tokens, amp + 1);
    if postfix_stops_on_open_angle(tokens, end) {
        return None;
    }
    let space_before = tokens[star].space_before;
    let mut chain = rewrite_tokens(&tokens[amp + 1..end]);
    if let Some(first) = chain.first_mut() {
        first.space_before = space_before;
    }
    Some((end - star, chain))
}

/// Rewrite the C-specific forms of an emitted expression into Swift
/// spelling. The pass is token-level and conservative:
///
/// * `(uint64_t)x` → `UInt64(x)` for a cast to a scalar integer/float/
///   typedef type in the tables (`int64_t`, `uint32_t`, `int32_t`, `int`,
///   `unsigned`, `long`, `size_t`, `BOOL`, `NSInteger`, ...), and
///   `(int64_t)(expr)` → `Int64(expr)`;
/// * `*(uint64_t*)(a + 8)` / `*(uint64_t*)v1` → `(a + 8).pointee` /
///   `v1.pointee` (a raw dereference through a scalar pointer);
/// * `/* arguments inferred */` comments the emitter appends are removed;
/// * everything else — identifiers, numbers, string and char literals,
///   comments, operators, unknown casts such as `(struct s_0_1 *)x` — is
///   copied through token for token.
///
/// Text longer than the bound, or with more tokens than the bound, or whose
/// parentheses, brackets and braces are unbalanced (a truncated or already
/// damaged line), is returned unchanged: a rewrite that drops the closing
/// parenthesis of a leading cast must never add to an imbalance.
///
/// Normalizations run on the rewritten tokens: a `Double(bitPattern: 0x...)`
/// / `Float(bitPattern: 0x...)` / `CGFloat(bitPattern: 0x...)` constructor
/// with a finite hex bit pattern (optionally wrapped in `UInt64(...)` /
/// `UInt32(...)`) becomes a decimal literal; `*&chain` / `(chain + 0)` /
/// `(chain - 0)` collapse to the bare chain; and a 128-bit cast of a
/// dereference, `(uint128_t)*v11` / `(int128_t)*v11`, prints the value at
/// the pointer (`v11.pointee`, `(&symbol).pointee`). A bare hex literal,
/// including one on a ternary branch, is left as printed: floating-point
/// context has to come from a constructor or a lane label the source layer
/// turns into one.
pub fn swift_expr(text: &str) -> String {
    if text.len() > MAX_TEXT {
        return text.to_owned();
    }
    let Some(tokens) = lex(text) else {
        return text.to_owned();
    };
    if !groups_balanced(&tokens) {
        return text.to_owned();
    }
    join_tokens(&normalize_tokens(&rewrite_tokens(&tokens)))
}

/// Whether every `(`/`[`/`{` in `tokens` has its matching closer, in order.
/// Closers inside string/char literals and comments are not tokens, so they
/// do not count.
fn groups_balanced(tokens: &[Token]) -> bool {
    let mut stack: Vec<&str> = Vec::new();
    for token in tokens {
        if token.kind != TokenKind::Punct {
            continue;
        }
        match token.text.as_str() {
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop() != Some(token.text.as_str()) {
                    return false;
                }
            }
            _ => {}
        }
    }
    stack.is_empty()
}

// ---------------------------------------------------------------------------
// Declaration rewriting
// ---------------------------------------------------------------------------

/// Rewrite one emitted declaration line into Swift `let`/`var` form.
///
/// Understood shapes (the ones the generic emitter prints for Swift locals):
/// * `T name = expr;` → `let name: SwiftType = <swift_expr(expr)>` (the
///   type annotation is omitted for `Void`);
/// * `T name;` → `var name: SwiftType` (a declaration without an
///   initializer cannot be `let`);
/// * any other statement is returned as [`swift_expr`] of the line without
///   its trailing `;` (`return 0;` → `return 0`).
///
/// `struct`/`typedef`/`extern`/`union`/`enum` type definitions and comment
/// lines are returned unchanged; leading indentation is preserved.
pub fn swift_decl(line: &str) -> String {
    swift_decl_local(line, false)
}

/// [`swift_decl`] with the mutability given: `assigned_later` makes an
/// initialized local a `var` (it is assigned again later).
pub fn swift_decl_local(line: &str, assigned_later: bool) -> String {
    if line.len() > MAX_TEXT {
        return line.to_owned();
    }
    let trimmed_start = line.trim_start();
    if trimmed_start.is_empty() {
        return line.to_owned();
    }
    let indent = &line[..line.len() - trimmed_start.len()];
    let trimmed = trimmed_start.trim_end();
    if trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with("typedef ")
        || trimmed.starts_with("extern ")
        || trimmed.starts_with('#')
        || trimmed.ends_with('{')
        || trimmed == "};"
        || ((trimmed.starts_with("struct ")
            || trimmed.starts_with("union ")
            || trimmed.starts_with("enum "))
            && trimmed.contains('{'))
    {
        return format!("{indent}{trimmed}");
    }
    let body = trimmed.strip_suffix(';').unwrap_or(trimmed).trim_end();
    let Some(tokens) = lex(body) else {
        return format!("{indent}{}", swift_expr(body));
    };
    let Some(eq) = find_assignment(&tokens) else {
        // Not an initialized declaration; a plain statement.
        return match split_declarator(&tokens) {
            Some((type_range, name)) => {
                let ty = swift_type(&join_tokens(&tokens[type_range]));
                format!("{indent}var {name}: {ty}")
            }
            None => format!("{indent}{}", swift_expr(body)),
        };
    };
    let Some((type_range, name)) = split_declarator(&tokens[..eq]) else {
        return format!("{indent}{}", swift_expr(body));
    };
    let ty = swift_type(&join_tokens(&tokens[type_range]));
    let initializer = join_tokens(&tokens[eq + 1..]);
    let value = swift_expr(initializer.trim());
    let keyword = if assigned_later { "var" } else { "let" };
    if ty.is_empty() || ty == "Void" || value.is_empty() {
        format!("{indent}{keyword} {name} = {value}")
    } else {
        format!("{indent}{keyword} {name}: {ty} = {value}")
    }
}

/// Token-level normalizations applied after the cast and dereference
/// rewrite:
///
/// * `Double(bitPattern: 0x...)`, `Float(bitPattern: 0x...)` and
///   `CGFloat(bitPattern: 0x...)` (a hex literal, or one wrapped in
///   `UInt64(...)` / `UInt32(...)` / ...) become decimal floating
///   literals when the bits are a finite value: `Double` as a bare literal
///   (Swift's default floating type), `Float`/`CGFloat` keeping their
///   constructor (`Float(0.5)`) so the type is preserved. Infinite, NaN
///   and out-of-width bit patterns are left as written;
/// * `(chain + 0)` / `(chain - 0)` → `chain` for a bare identifier or
///   member chain (`(self + 0)` → `self`);
/// * `(uint128_t)*X` / `(int128_t)*X` → `X.pointee` (or `(&sym).pointee`):
///   the emitter prints a 128-bit xmm-pair result as a scalar cast of the
///   pointer it loads through. See [`rewrite_wide_cast_deref`].
///
/// A bare hex literal outside a floating-point constructor is never
/// converted: a raw 64-bit constant in an expression without a lane or
/// constructor label may be integer data (`0xa900000000000089` is an
/// inline-string tag word, not a double), so only `Double(bitPattern:)` /
/// `Float(bitPattern:)` / `CGFloat(bitPattern:)` and lane-labelled operands
/// the source layer has wrapped into them carry the floating-point claim.
fn normalize_tokens(tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut index = 0usize;
    while index < tokens.len() {
        if let Some((consumed, replacement)) = bit_pattern_call(tokens, index) {
            out.extend(replacement);
            index += consumed;
            continue;
        }
        if let Some((consumed, replacement)) = rewrite_wide_cast_deref(tokens, index) {
            out.extend(replacement);
            index += consumed;
            continue;
        }
        if tokens[index].kind == TokenKind::Punct
            && tokens[index].text == "("
            && let Some((end, chain_end)) = zero_offset_group(tokens, index)
        {
            let mut chain = tokens[index + 1..chain_end].to_vec();
            if let Some(first) = chain.first_mut() {
                first.space_before = tokens[index].space_before;
            }
            out.extend(chain);
            index = end;
            continue;
        }
        out.push(tokens[index].clone());
        index += 1;
    }
    out
}

/// Rewrite `(uint128_t)*X` / `(int128_t)*X` → `X.pointee` for a 128-bit
/// cast of a unary dereference. The emitter prints an xmm-pair result as a
/// width cast of the pointer (`Class::Flags`: `(uint128_t)*v11`), and the
/// Swift spelling of the value at the pointer is `v11.pointee` (the
/// `UInt128` cast is the width the ABI names, not a Swift conversion; a
/// 128-bit wide load cannot be read through a `UInt64` pointer).
///
/// The operand is the unary dereference that follows the cast: `*name`,
/// `*a.b`, `*arr[i]`, `*foo()`, `*&sym` and `*(expr)` all become
/// `<operand>.pointee` / `(&sym).pointee`. A cast directly after an
/// operand (`f (uint128_t)*p`, a call's parenthesised argument) is not a
/// cast and is rejected by the previous-token check; a binary operator
/// before the cast (`x * (uint128_t)*y`) is fine. Every narrower cast
/// (`(uint64_t)*p` keeps its existing spelling) and a cast not followed
/// by `*` (`(uint128_t)v`) are left alone. The pointer cast `*(T*)` is a
/// different token shape handled by the main pass.
fn rewrite_wide_cast_deref(tokens: &[Token], start: usize) -> Option<(usize, Vec<Token>)> {
    let (consumed, ty) = cast_at(tokens, start)?;
    let swift = scalar_type(&ty)?;
    if !matches!(swift, "UInt128" | "Int128") {
        return None;
    }
    if let Some(previous) = start.checked_sub(1).and_then(|i| tokens.get(i))
        && ends_operand(previous)
    {
        return None;
    }
    let star = start + consumed;
    let token = tokens.get(star)?;
    if token.kind != TokenKind::Punct || token.text != "*" {
        return None;
    }
    let space_before = tokens[start].space_before;
    let operand_index = star + 1;
    let operand = tokens.get(operand_index)?;
    let mut out: Vec<Token> = Vec::new();
    let next_index = if operand.text == "(" {
        // `(uint128_t)*(expr)`: the operand is a parenthesised expression.
        // A pointer-cast operand `*(uint64_t*)p` inside the parentheses was
        // already rewritten to `p.pointee` by the main pass, so it arrives
        // here as a normal group.
        let close = closing_paren(tokens, operand_index)?;
        let inner = &tokens[operand_index + 1..close - 1];
        if inner.len() == 1 && inner[0].kind == TokenKind::Ident {
            out.push(Token {
                kind: TokenKind::Ident,
                text: inner[0].text.clone(),
                space_before,
            });
        } else {
            out.push(Token {
                kind: TokenKind::Punct,
                text: "(".to_owned(),
                space_before,
            });
            extend_inner(&mut out, rewrite_tokens(inner));
            out.push(Token {
                kind: TokenKind::Punct,
                text: ")".to_owned(),
                space_before: false,
            });
        }
        let end = postfix_after(tokens, close);
        if end > close {
            extend_inner(&mut out, rewrite_tokens(&tokens[close..end]));
        }
        end
    } else if operand.text == "&" {
        let value = tokens.get(operand_index + 1)?;
        if value.kind != TokenKind::Ident {
            return None;
        }
        out.push(Token {
            kind: TokenKind::Punct,
            text: "(".to_owned(),
            space_before,
        });
        out.push(Token {
            kind: TokenKind::Punct,
            text: "&".to_owned(),
            space_before: false,
        });
        let end = postfix_end(tokens, operand_index + 1);
        let mut chain = rewrite_tokens(&tokens[operand_index + 1..end]);
        if let Some(first) = chain.first_mut() {
            first.space_before = false;
        }
        out.extend(chain);
        out.push(Token {
            kind: TokenKind::Punct,
            text: ")".to_owned(),
            space_before: false,
        });
        end
    } else if operand.kind == TokenKind::Ident {
        let end = postfix_end(tokens, operand_index);
        if postfix_stops_on_open_angle(tokens, end) {
            return None;
        }
        let mut chain = rewrite_tokens(&tokens[operand_index..end]);
        if let Some(first) = chain.first_mut() {
            first.space_before = space_before;
        }
        out.extend(chain);
        end
    } else if operand.kind == TokenKind::Number {
        let mut number = operand.clone();
        number.space_before = space_before;
        out.push(number);
        operand_index + 1
    } else {
        return None;
    };
    out.push(Token {
        kind: TokenKind::Punct,
        text: ".".to_owned(),
        space_before: false,
    });
    out.push(Token {
        kind: TokenKind::Ident,
        text: "pointee".to_owned(),
        space_before: false,
    });
    Some((next_index - start, out))
}

/// Match `Double(bitPattern: value)`, `Float(bitPattern: value)` or
/// `CGFloat(bitPattern: value)` (with an optional `Swift.` prefix) at
/// `start`. Returns the tokens consumed and the decimal-literal
/// replacement. `None` keeps the original tokens for non-finite values,
/// values wider than the type and any other spelling (`Float80`).
fn bit_pattern_call(tokens: &[Token], start: usize) -> Option<(usize, Vec<Token>)> {
    let mut name_index = start;
    if tokens
        .get(start)
        .is_some_and(|token| token.kind == TokenKind::Ident && token.text == "Swift")
        && tokens
            .get(start + 1)
            .is_some_and(|token| token.kind == TokenKind::Punct && token.text == ".")
    {
        name_index = start + 2;
    }
    let name = tokens.get(name_index)?;
    if name.kind != TokenKind::Ident {
        return None;
    }
    let kind = match name.text.as_str() {
        "Double" | "Float" | "CGFloat" => name.text.as_str(),
        _ => return None,
    };
    let open = name_index + 1;
    if tokens.get(open)?.kind != TokenKind::Punct || tokens[open].text != "(" {
        return None;
    }
    if tokens.get(open + 1)?.kind != TokenKind::Ident || tokens[open + 1].text != "bitPattern" {
        return None;
    }
    if tokens.get(open + 2)?.kind != TokenKind::Punct || tokens[open + 2].text != ":" {
        return None;
    }
    let value_start = open + 3;
    let (value_consumed, bits) = bit_pattern_value(tokens, value_start)?;
    let close = value_start + value_consumed;
    if tokens.get(close)?.kind != TokenKind::Punct || tokens[close].text != ")" {
        return None;
    }
    let space_before = tokens[start].space_before;
    let replacement = match kind {
        "Double" => {
            let value = f64::from_bits(bits);
            if !value.is_finite() {
                return None;
            }
            vec![Token {
                kind: TokenKind::Number,
                text: format!("{value:?}"),
                space_before,
            }]
        }
        "Float" => {
            if bits > u64::from(u32::MAX) {
                return None;
            }
            let value = f32::from_bits(bits as u32);
            if !value.is_finite() {
                return None;
            }
            typed_literal("Float", format!("{value:?}"), space_before)
        }
        "CGFloat" => {
            let value = f64::from_bits(bits);
            if !value.is_finite() {
                return None;
            }
            typed_literal("CGFloat", format!("{value:?}"), space_before)
        }
        _ => return None,
    };
    Some((close + 1 - start, replacement))
}

/// The value inside `T(bitPattern: value)`: a hex literal, or one wrapped
/// in an integer constructor (`UInt64(0x...)`, `UInt32(0x...)`, ...).
/// Returns the tokens consumed and the bits.
fn bit_pattern_value(tokens: &[Token], start: usize) -> Option<(usize, u64)> {
    let token = tokens.get(start)?;
    if let Some(bits) = hex_literal(token) {
        return Some((1, bits));
    }
    if token.kind == TokenKind::Ident
        && matches!(
            token.text.as_str(),
            "UInt64" | "UInt" | "Int64" | "Int" | "UInt32" | "Int32"
        )
        && tokens.get(start + 1)?.kind == TokenKind::Punct
        && tokens[start + 1].text == "("
        && tokens.get(start + 3)?.kind == TokenKind::Punct
        && tokens[start + 3].text == ")"
        && let Some(bits) = hex_literal(tokens.get(start + 2)?)
    {
        return Some((4, bits));
    }
    None
}

/// Parse a hexadecimal integer literal token (`0x3ff0000000000000`; an
/// optional C integer suffix and `_` separators are allowed).
fn hex_literal(token: &Token) -> Option<u64> {
    if token.kind != TokenKind::Number {
        return None;
    }
    let mut text = token.text.as_str();
    while let Some(last) = text.chars().last() {
        if matches!(last, 'u' | 'U' | 'l' | 'L') {
            text = &text[..text.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_') {
        return None;
    }
    let clean: String = digits.chars().filter(|ch| *ch != '_').collect();
    u64::from_str_radix(&clean, 16).ok()
}

/// `Name(literal)` tokens keeping the value's type (`Float(0.5)`).
fn typed_literal(name: &str, literal: String, space_before: bool) -> Vec<Token> {
    vec![
        Token {
            kind: TokenKind::Ident,
            text: name.to_owned(),
            space_before,
        },
        Token {
            kind: TokenKind::Punct,
            text: "(".to_owned(),
            space_before: false,
        },
        Token {
            kind: TokenKind::Number,
            text: literal,
            space_before: false,
        },
        Token {
            kind: TokenKind::Punct,
            text: ")".to_owned(),
            space_before: false,
        },
    ]
}

/// Match `(chain + 0)` or `(chain - 0)` starting at `open`: returns the
/// index past `)` and the end of the chain tokens inside.
fn zero_offset_group(tokens: &[Token], open: usize) -> Option<(usize, usize)> {
    if tokens.get(open)?.kind != TokenKind::Punct || tokens[open].text != "(" {
        return None;
    }
    let mut index = open + 1;
    let first = tokens.get(index)?;
    if first.kind != TokenKind::Ident || EXPRESSION_KEYWORDS.contains(&first.text.as_str()) {
        return None;
    }
    index += 1;
    loop {
        match tokens
            .get(index)
            .map(|token| (token.kind, token.text.as_str()))
        {
            Some((TokenKind::Punct, "." | "->")) => {
                if tokens.get(index + 1)?.kind != TokenKind::Ident {
                    return None;
                }
                index += 2;
            }
            _ => break,
        }
    }
    let chain_end = index;
    let op = tokens.get(index)?;
    if op.kind != TokenKind::Punct || !matches!(op.text.as_str(), "+" | "-") {
        return None;
    }
    if !tokens.get(index + 1).is_some_and(zero_literal) {
        return None;
    }
    let close = tokens.get(index + 2)?;
    if close.kind != TokenKind::Punct || close.text != ")" {
        return None;
    }
    Some((index + 3, chain_end))
}

/// If `tokens` is a simple identifier chain followed by `+ 0` or `- 0`,
/// return the chain (`self + 0` → `self`, `a.b - 0x0` → `a.b`). A call,
/// subscript or compound base is not touched.
fn strip_zero_offset(tokens: &[Token]) -> Option<Vec<Token>> {
    let len = tokens.len();
    if len < 3 || !zero_literal(&tokens[len - 1]) {
        return None;
    }
    let op = &tokens[len - 2];
    if op.kind != TokenKind::Punct || !matches!(op.text.as_str(), "+" | "-") {
        return None;
    }
    let chain = &tokens[..len - 2];
    if !is_simple_chain(chain) {
        return None;
    }
    Some(chain.to_vec())
}

/// Whether `tokens` is an identifier chain (`name`, `a.b`, `a->b`, ...);
/// the head is not an expression keyword.
fn is_simple_chain(tokens: &[Token]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    if first.kind != TokenKind::Ident
        || EXPRESSION_KEYWORDS.contains(&first.text.as_str())
        || tokens.len() % 2 == 0
    {
        return false;
    }
    let mut index = 1;
    while index < tokens.len() {
        let member = &tokens[index];
        if member.kind != TokenKind::Punct || !matches!(member.text.as_str(), "." | "->") {
            return false;
        }
        if tokens[index + 1].kind != TokenKind::Ident {
            return false;
        }
        index += 2;
    }
    true
}

/// Whether a number token is an integer zero literal (`0`, `0x0`, `0UL`).
fn zero_literal(token: &Token) -> bool {
    if token.kind != TokenKind::Number {
        return false;
    }
    let mut text = token.text.as_str();
    while let Some(last) = text.chars().last() {
        if matches!(last, 'u' | 'U' | 'l' | 'L') {
            text = &text[..text.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        !hex.is_empty() && hex.bytes().all(|b| b == b'0' || b == b'_')
    } else {
        !text.is_empty() && text.bytes().all(|b| b == b'0' || b == b'_')
    }
}

fn find_assignment(tokens: &[Token]) -> Option<usize> {
    let mut depth = 0i32;
    for (index, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            "=" if depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

/// Split a declarator `T name` (or `T name[N]`) into the token range of the
/// type and the variable name. `None` when the tokens are not a C
/// declaration of one identifier.
fn split_declarator(tokens: &[Token]) -> Option<(std::ops::Range<usize>, String)> {
    if tokens.len() < 2 {
        return None;
    }
    // Skip a trailing `[N]` array suffix.
    let mut end = tokens.len();
    if tokens[end - 1].text == "]" {
        let mut depth = 0i32;
        let mut index = end;
        while index > 0 {
            index -= 1;
            match tokens[index].text.as_str() {
                "]" => depth += 1,
                "[" => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        if depth != 0 || index == 0 {
            return None;
        }
        end = index;
    }
    if end < 2 {
        return None;
    }
    let name_token = &tokens[end - 1];
    if name_token.kind != TokenKind::Ident {
        return None;
    }
    // The leading token must begin a type: an identifier (`uint64_t`,
    // `struct`, `const`) — not a keyword like `return`/`if`.
    let first = &tokens[0];
    let statement_keyword = matches!(
        first.text.as_str(),
        "return"
            | "if"
            | "else"
            | "while"
            | "for"
            | "switch"
            | "case"
            | "do"
            | "goto"
            | "break"
            | "continue"
    );
    if first.kind != TokenKind::Ident || statement_keyword {
        return None;
    }
    // The type tokens may contain identifiers, `*`, `struct` and a trailing
    // `const`; anything else is not a type.
    for token in &tokens[..end - 1] {
        if token.kind != TokenKind::Ident && token.text != "*" {
            return None;
        }
    }
    Some((0..end - 1, name_token.text.clone()))
}

// ---------------------------------------------------------------------------
// Call formatting
// ---------------------------------------------------------------------------

/// Format a Swift call: `receiver.name(arg1, arg2)` when `receiver` is
/// non-empty, `name(arg1, arg2)` otherwise; no arguments gives `name()`.
pub fn swift_call(receiver: Option<&str>, name: &str, args: &[String]) -> String {
    swift_call_labeled(receiver, name, args, &[])
}

/// [`swift_call`] with argument labels: `labels[i]`, when it is a non-empty
/// identifier other than `_`, is printed as `label: args[i]`. A missing
/// label leaves that argument unlabeled.
pub fn swift_call_labeled(
    receiver: Option<&str>,
    name: &str,
    args: &[String],
    labels: &[Option<&str>],
) -> String {
    let mut out = String::new();
    if let Some(receiver) = receiver.filter(|receiver| !receiver.is_empty()) {
        out.push_str(receiver);
        out.push('.');
    }
    out.push_str(name);
    out.push('(');
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        if let Some(Some(label)) = labels.get(index) {
            let label = label.trim();
            if !label.is_empty() && label != "_" && is_identifier(label) {
                out.push_str(label);
                out.push_str(": ");
            }
        }
        out.push_str(arg);
    }
    out.push(')');
    out
}

/// The Swift argument labels of `selector` padded to `arg_count`: an
/// argument the selector does not name is `None` (so a truncated call does
/// not invent labels and an extra argument stays unlabelled).
///
/// A selector whose first segment is empty (`:atIndex:`) has no base name
/// in [`swift_labels`] (empty segments are dropped), but the leading colon
/// is an unlabelled first argument and the first named segment takes the
/// bridging rule: its labels are `_` followed by the labels of the
/// remainder taken as a first segment (`x:atIndex:` → `["_", "atIndex"]`).
fn padded_selector_labels(selector: &str, arg_count: usize) -> Vec<Option<String>> {
    let trimmed = selector.trim();
    let labels: Vec<String> = if trimmed.starts_with(':') && trimmed.contains(':') {
        let mut labels = vec!["_".to_owned()];
        let rest = trimmed.trim_start_matches(':');
        if rest.is_empty() {
            for _ in 1..trimmed.matches(':').count() {
                labels.push("_".to_owned());
            }
        } else {
            labels.extend(swift_labels(&format!("x:{rest}")));
        }
        labels
    } else {
        swift_labels(trimmed)
    };
    let mut padded: Vec<Option<String>> = labels
        .into_iter()
        .map(|label| (label != "_" && !label.is_empty()).then_some(label))
        .collect();
    padded.resize(arg_count, None);
    padded
}

/// Format a call to the Objective-C selector `selector`, using its Swift
/// base name ([`swift_base_name`]) and argument labels ([`swift_labels`]):
/// `buttonWithTitle:target:action:` → `button(title: t, target: target,
/// action: action)`, `setDelegate:` → `set(delegate: d)`,
/// `initWithFrame:` → `init(frame: frame)`, `run` → `run()`.
///
/// Labels apply positionally: an argument the selector does not name, or
/// past the selector's label count, is printed unlabelled.
pub fn swift_selector_call(receiver: Option<&str>, selector: &str, args: &[String]) -> String {
    let name = swift_base_name(selector);
    let padded = padded_selector_labels(selector, args.len());
    let borrowed: Vec<Option<&str>> = padded.iter().map(|label| label.as_deref()).collect();
    swift_call_labeled(receiver, &name, args, &borrowed)
}

/// Split an Objective-C selector at its colons into its segments
/// (`indexPathForRow:inSection:` → `["indexPathForRow", "inSection"]`).
fn selector_segments(selector: &str) -> Vec<&str> {
    selector
        .split(':')
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// Split a camelCase identifier into its words (`initWithFrame` →
/// `["init", "With", "Frame"]`, `URLString` → `["URL", "String"]`,
/// `indexPath` → `["index", "Path"]`). A run of capitals is one word; the
/// last capital of a run followed by a lowercase letter begins the next
/// word.
pub(super) fn camel_words(segment: &str) -> Vec<&str> {
    let bytes = segment.as_bytes();
    let mut words = Vec::new();
    let mut start = 0usize;
    for index in 1..bytes.len() {
        let current = bytes[index];
        let previous = bytes[index - 1];
        let next = bytes.get(index + 1).copied();
        let boundary = if current.is_ascii_uppercase() {
            previous.is_ascii_lowercase()
                || previous.is_ascii_digit()
                || (previous.is_ascii_uppercase() && next.is_some_and(|c| c.is_ascii_lowercase()))
        } else {
            false
        };
        if boundary {
            words.push(&segment[start..index]);
            start = index;
        }
    }
    if start < segment.len() {
        words.push(&segment[start..]);
    }
    words
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::new();
            out.extend(first.to_lowercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

/// Join words and lower the first letter of the first: `["With", "Frame"]`
/// with `With` dropped → `frame`.
fn label_from_words(words: &[&str]) -> String {
    let joined: String = words.concat();
    lower_first(&joined)
}

/// The first word of a camelCase segment: the method base name of the first
/// selector segment (`initWithFrame` → `init`, `indexPathForRow` → `index`,
/// `run` → `run`).
fn first_word(segment: &str) -> &str {
    camel_words(segment).first().copied().unwrap_or(segment)
}

/// The Swift argument labels for an Objective-C selector under the Clang
/// importer's bridging rule.
///
/// * a selector without colons (`run`, `init`) takes no arguments and has
///   no labels (`[]`);
/// * the first segment's leading word is the Swift base name, not a label:
///   the words after it are the first argument's label (`initWithFrame:` →
///   `["frame"]`; a segment with no words after the first, `setDelegate:`,
///   gives `_` — no label); a leading `With` in the remaining words is
///   dropped (`initWithContentsOf:` → `["contentsOf"]`);
/// * each later segment is one label, lower-cased at its first letter
///   (`indexPathForRow:inSection:` → `["pathForRow", "inSection"]`,
///   `application:openFile:` → `["_", "openFile"]`).
///
/// An unlabeled argument is spelled `"_"`. The Swift base name is
/// [`first_word`] of the first segment.
pub fn swift_labels(selector: &str) -> Vec<String> {
    if !selector.contains(':') {
        // A selector without colons takes no arguments.
        return Vec::new();
    }
    let segments = selector_segments(selector);
    if segments.is_empty() {
        return Vec::new();
    }
    let mut labels = Vec::with_capacity(segments.len());
    for (index, segment) in segments.iter().enumerate() {
        if index == 0 {
            let words = camel_words(segment);
            let rest = words.get(1..).unwrap_or(&[]);
            if rest.is_empty() {
                labels.push("_".to_owned());
                continue;
            }
            let rest = if rest
                .first()
                .is_some_and(|word| word.eq_ignore_ascii_case("with"))
            {
                &rest[1..]
            } else {
                rest
            };
            if rest.is_empty() {
                labels.push("_".to_owned());
            } else {
                labels.push(label_from_words(rest));
            }
        } else {
            labels.push(lower_first(segment));
        }
    }
    labels
}

/// The Swift base name of an Objective-C selector: the first word of its
/// first segment when the selector takes arguments
/// (`initWithFrame:` → `init`, `indexPathForRow:inSection:` → `index`,
/// `application:openFile:` → `application`); a selector without colons
/// keeps its whole name (`run`, `init`).
pub(crate) fn swift_base_name(selector: &str) -> String {
    if !selector.contains(':') {
        // A selector without colons takes no arguments: its name is the
        // whole selector (`run`, `init`).
        return selector.to_owned();
    }
    let segments = selector_segments(selector);
    let Some(first) = segments.first() else {
        return selector.to_owned();
    };
    first_word(first).to_owned()
}

/// Whether `selector` is the setter of `property`: `set<Property>:`.
fn is_setter_of(property: &str, selector: &str) -> bool {
    let Some(stem) = selector.strip_prefix("set") else {
        return false;
    };
    let Some(stem) = stem.strip_suffix(':') else {
        return false;
    };
    let mut chars = property.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let mut expected = first.to_uppercase().collect::<String>();
    expected.push_str(chars.as_str());
    stem == expected
}

/// Map an Objective-C selector on `class` to its Swift member form using the
/// built-in `objc_api` table.
///
/// * a property getter declared by the table (`-[NSApplication delegate]`,
///   `-[NSApplication isActive]`) → [`SwiftSelectorForm::Getter`] with the
///   property name (`delegate`, `active`);
/// * a property setter declared by the table (`-[NSApplication setDelegate:]`)
///   → [`SwiftSelectorForm::Setter`] with the property name;
/// * any other method the table declares on the class or its declared
///   superclasses → [`SwiftSelectorForm::Method`] with the Swift base name,
///   the bridging-rule argument labels ([`swift_labels`]) and the declared
///   return type (`run` → name `run`, no labels).
///
/// A class or selector the table does not declare gives `None`: no
/// declaration is invented.
pub fn objc_selector_swift(class: &str, selector: &str) -> Option<SwiftSelectorForm> {
    let class = class.trim();
    let selector = selector.trim();
    if class.is_empty() || !is_identifier(class) || selector.is_empty() {
        return None;
    }
    let takes_argument = selector.ends_with(':');
    if takes_argument {
        if let Some(method) = objc_api::instance_method(class, selector)
            && let Some(property) = method.property
            && is_setter_of(property, selector)
        {
            return Some(SwiftSelectorForm::Setter {
                property,
                returns: method.returns,
            });
        }
    } else if let Some(property) = objc_api::getter_property(class, selector) {
        let method = objc_api::instance_method(class, selector)
            .or_else(|| objc_api::class_method(class, selector))?;
        return Some(SwiftSelectorForm::Getter {
            property,
            returns: method.returns,
        });
    }
    let method = objc_api::instance_method(class, selector)
        .or_else(|| objc_api::class_method(class, selector))?;
    Some(SwiftSelectorForm::Method {
        name: swift_base_name(selector),
        labels: swift_labels(selector),
        returns: method.returns,
    })
}
