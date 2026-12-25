//! Names and types carried by Swift symbol manglings.
//!
//! The decompiler and the source renderer read Swift symbols in three
//! shapes:
//!
//! * a global variable demangles to `Module.member : Type` (or
//!   `static Module.Type.member : Type`), for example
//!   `FixtureApp.app : __C.NSApplication`, from which [`global`] gives the
//!   module, member, declared type and a short C identifier;
//! * a type metadata accessor (`Ma`) demangles to
//!   `type metadata accessor for Module.Type`, for example
//!   `type metadata accessor for FixtureApp.AppDelegate`, from which
//!   [`metadata_accessor`] gives the type path;
//! * callable and metadata entities, for which [`function`] and [`symbol`]
//!   give a readable Swift-like name and a C identifier
//!   (`AppDelegate.showPanel()`, `AppDelegate.applicationDidFinishLaunching`,
//!   `Panel.typeMetadata`).
//!
//! Demangled text comes from [`crate::demangle_swift::demangle`]; this
//! module parses and normalizes that text. It also reads the runtime class
//! names Swift puts in Objective-C metadata (`_TtC...`) and the
//! Objective-C method names (`-[Class selector]`) of the same metadata.
//! File-private discriminators (`33_<hash>LL`) are dropped from readable
//! names and kept only in the raw demangled text.
//!
//! A printed callee display name is the demangled text passed through the
//! decompiler's C identifier rules, which turns every non-identifier run
//! into `_`. That loses the distinction between `.`, spaces and `_`, so
//! [`metadata_accessor_display`] documents the heuristic it needs for
//! names that only exist in printed form; [`metadata_accessor`] on the raw
//! symbol is exact.
//!
//! Every parser is total: arbitrary, truncated or overlong input returns
//! `None` and never panics.

use crate::demangle_swift::{self, Demangled};

/// Longest printed display name parsed by [`metadata_accessor_display`].
const MAX_DISPLAY_BYTES: usize = 1_024;
/// Longest module, member, type path or declared type kept in a result.
const MAX_TEXT_BYTES: usize = 1_024;
/// Longest C identifier written, matching `decompile::callees::MAX_NAME_BYTES`.
const MAX_NAME_BYTES: usize = 160;
/// Longest raw or printed Swift symbol accepted, matching
/// [`crate::demangle_swift::MAX_SYMBOL_BYTES`].
pub const MAX_SYMBOL_BYTES: usize = demangle_swift::MAX_SYMBOL_BYTES;
/// Longest raw runtime class name parsed.
const MAX_RUNTIME_NAME: usize = 512;

/// Printed prefix of a type metadata accessor display name: the demangled
/// text `type metadata accessor for X` through `c_identifier`, followed by
/// the identifier-safe type path.
pub const METADATA_DISPLAY_PREFIX: &str = "type_metadata_accessor_for_";

/// Demangled prefix of a type metadata accessor (`Ma`, `type metadata
/// accessor for ...`).
const METADATA_DEMANGLED_PREFIX: &str = "type metadata accessor for ";

/// Swift's demangler spells Clang-imported Objective-C nominal types with
/// the pseudo-module `__C` (`__C.NSApplication`).
const OBJC_MODULE_PREFIX: &str = "__C.";

/// A Swift global variable read from its mangled symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftGlobal {
    /// The leading component of the qualified entity path: the Swift
    /// module name (`FixtureApp`).
    pub module: String,
    /// The entity path after the module as written: the variable name for
    /// a module global (`app`), or the remaining dotted path for a static
    /// member or an accessor (`Foo.bar`, `Foo.bar.getter`).
    pub member: String,
    /// The declared type with the `__C.` Objective-C module prefix
    /// removed: `NSApplication`, `FixtureApp.AppDelegate`,
    /// `Swift.Optional<Swift.Int>`.
    pub display_type: String,
    /// A C identifier for the global, built from `module` and `member`
    /// with the decompiler's identifier rules (`FixtureApp_app`,
    /// `main_Foo_bar`). It never spells the type, so no `___C_` run.
    pub c_name: String,
}

/// The nominal type a type metadata accessor describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftMetadata {
    /// Qualified type path with `__C.` removed: `FixtureApp.AppDelegate`,
    /// `FixtureApp.Outer.Inner`, `FixtureApp.Holder<FixtureApp.Thing>`.
    pub type_path: String,
    /// Unqualified last path component, generic arguments kept:
    /// `AppDelegate`, `Inner`, `Holder<FixtureApp.Thing>`.
    pub short_name: String,
}

/// Parse the declared type and name of a Swift global from its raw mangled
/// symbol (any of the `$s`, `_$s`, `$S`, `_$S` or `_T0` forms accepted by
/// [`crate::demangle_swift`]).
///
/// Accepted demangled shapes are variables (`Module.name : Type`,
/// `static Module.Type.name : Type`) and their accessor symbols
/// (`Module.Type.name.getter : Type`, whose `member` keeps the accessor
/// suffix). Metadata, field-offset and witness descriptors also contain
/// `" : "` in their demangled text but are rejected: their first component
/// is not an identifier.
///
/// Returns `None` for non-Swift names, partially decoded names, and
/// non-variable entities.
pub fn global(raw_symbol: &str) -> Option<SwiftGlobal> {
    if raw_symbol.is_empty() || raw_symbol.len() > demangle_swift::MAX_SYMBOL_BYTES {
        return None;
    }
    let Demangled::Full(text) = demangle_swift::demangle(raw_symbol) else {
        return None;
    };
    parse_global_text(strip_unmangled_suffix(&text))
}

/// The demangler appends ` with unmangled suffix "..."` when bytes follow
/// the mangled name. That note is not part of the declared type or path.
fn strip_unmangled_suffix(text: &str) -> &str {
    match text.split_once(" with unmangled suffix ") {
        Some((head, suffix)) if suffix.starts_with('"') => head,
        _ => text,
    }
}

/// Parse a Swift global from the already demangled text
/// (`FixtureApp.app : __C.NSApplication`).
fn parse_global_text(text: &str) -> Option<SwiftGlobal> {
    let text = text.strip_prefix("static ").unwrap_or(text).trim();
    let (entity, declared) = text.split_once(" : ")?;
    let declared = declared.trim();
    if declared.is_empty() || declared.len() > MAX_TEXT_BYTES {
        return None;
    }
    let display_type = strip_objc_module(declared);
    if display_type.is_empty() || display_type.len() > MAX_TEXT_BYTES {
        return None;
    }
    let entity = entity.trim();
    if entity.is_empty() || entity.len() > MAX_TEXT_BYTES {
        return None;
    }
    let parts = split_top_level(entity, &['.'], false)?;
    if parts.len() < 2 {
        return None;
    }
    let module = parts[0];
    if !is_module_name(module) {
        return None;
    }
    let member = parts[1..].join(".");
    if member.is_empty() || member.len() > MAX_TEXT_BYTES {
        return None;
    }
    // Identifier spelling of the qualified entity, with the same rules the
    // decompiler uses for every printed name. The type is not part of it.
    let c_name = c_identifier(&format!("{module}.{member}"));
    Some(SwiftGlobal {
        module: module.to_owned(),
        member,
        display_type,
        c_name,
    })
}

/// Whether `module` can be the first component of a Swift entity path: a
/// non-empty run of identifier characters. Printed descriptors such as
/// `direct field offset for main.Foo` have spaces in their first
/// component and are rejected here.
fn is_module_name(module: &str) -> bool {
    !module.is_empty()
        && module.len() <= MAX_TEXT_BYTES
        && module.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Parse the type described by a type metadata accessor symbol
/// (`_$s10FixtureApp11AppDelegateCMa`).
///
/// Only `type metadata accessor for ...` symbols are accepted; nominal
/// descriptors (`Mn`), metaclasses (`Mm`), value witness tables and other
/// metadata records return `None`.
pub fn metadata_accessor(raw_symbol: &str) -> Option<SwiftMetadata> {
    if raw_symbol.is_empty() || raw_symbol.len() > demangle_swift::MAX_SYMBOL_BYTES {
        return None;
    }
    let Demangled::Full(text) = demangle_swift::demangle(raw_symbol) else {
        return None;
    };
    let text = strip_unmangled_suffix(&text);
    let path = text.strip_prefix(METADATA_DEMANGLED_PREFIX)?;
    metadata_from_type_path(path)
}

/// Printed display prefixes, after any leading `_` run, that name the
/// metadata of a type: a type metadata accessor, its `merged` (lazy
/// accessor) variant and the lazy cache variable that holds it. The
/// demangler prints these as `type metadata accessor for X`, `merged type
/// metadata accessor for X`, `lazy cache variable for type metadata for X`
/// and (from older toolchains) `lazy cache variable for type metadata
/// accessor for X`, with an optional leading `merged `. The value is the
/// recorded metadata relationship (tag) of the prefix. The accessor kind is
/// spelled out per entry below rather than derived from the text, so the
/// `metadata_accessor_for_` inside a cache variable's name never makes it
/// an accessor.
const TYPE_METADATA_DISPLAY_PREFIXES: &[(&str, &str)] = &[
    (METADATA_DISPLAY_PREFIX, "typeMetadata"),
    ("merged_type_metadata_accessor_for_", "typeMetadata"),
    (
        "merged_lazy_cache_variable_for_type_metadata_for_",
        "lazyTypeMetadata",
    ),
    (
        "lazy_cache_variable_for_type_metadata_for_",
        "lazyTypeMetadata",
    ),
    (
        "merged_lazy_cache_variable_for_type_metadata_accessor_for_",
        "lazyTypeMetadata",
    ),
    (
        "lazy_cache_variable_for_type_metadata_accessor_for_",
        "lazyTypeMetadata",
    ),
];

/// What a printed metadata display name says about a type, as far as the
/// printed spelling determines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftTypeMetadataDisplay {
    /// The nominal type the metadata describes (`FixtureApp.SomeType`,
    /// `NSView`), recovered by the [`metadata_accessor_display`] heuristic.
    pub metadata: SwiftMetadata,
    /// Whether the display is a metadata accessor function
    /// (`type_metadata_accessor_for_`, `merged_type_metadata_accessor_for_`)
    /// rather than a metadata cache or other record. Accessors can be called
    /// with a context argument; other records are data.
    pub accessor: bool,
    /// The recorded metadata relationship this display names:
    /// `typeMetadata` for an accessor or merged accessor, `lazyTypeMetadata`
    /// for a lazy cache variable. It is not a verified identity: the printed
    /// spelling says which record kind printed the name, and a `merged`
    /// accessor and a lazy cache variable may print the same type.
    pub tag: &'static str,
}

/// Parse the printed display name of a type's metadata: a type metadata
/// accessor, its `merged` variant, or a lazy cache variable for the type
/// metadata.
///
/// Accepted display prefixes (after a leading run of `_`):
/// * `type_metadata_accessor_for_X` (`typeMetadata`, accessor);
/// * `merged_type_metadata_accessor_for_X` — the demangled text `merged
///   type metadata accessor for X` (`typeMetadata`, accessor);
/// * `merged_lazy_cache_variable_for_type_metadata_for_X`,
///   `lazy_cache_variable_for_type_metadata_for_X`,
///   `merged_lazy_cache_variable_for_type_metadata_accessor_for_X` and
///   `lazy_cache_variable_for_type_metadata_accessor_for_X`
///   (`lazyTypeMetadata`, data, not an accessor); the demangled text is
///   `[merged ]lazy cache variable for type metadata for X`;
/// * the demangled, space-separated text `type metadata accessor for X`,
///   `merged type metadata accessor for X` and `lazy cache variable for type
///   metadata for X` (`accessor` / `tag` as above).
///
/// The type `X` is parsed with [`metadata_accessor_display`]'s documented
/// heuristic: `__C_NSView` and `NSView` give `NSView`, `FixtureApp_SomeType`
/// gives `FixtureApp.SomeType`. Malformed suffixes (empty, overlong,
/// unbalanced brackets, whitespace in the printed form) return `None`.
pub fn type_metadata_display(display_name: &str) -> Option<SwiftTypeMetadataDisplay> {
    if display_name.is_empty() || display_name.len() > MAX_DISPLAY_BYTES {
        return None;
    }
    let trimmed = display_name.trim();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    while bytes.get(start) == Some(&b'_') {
        start += 1;
    }
    let name = &trimmed[start..];
    for (prefix, accessor, tag) in [
        (METADATA_DEMANGLED_PREFIX, true, "typeMetadata"),
        ("merged type metadata accessor for ", true, "typeMetadata"),
        (
            "lazy cache variable for type metadata for ",
            false,
            "lazyTypeMetadata",
        ),
        (
            "demangling cache variable for type metadata for ",
            false,
            "lazyTypeMetadata",
        ),
        (
            "mangled name ref for type metadata for ",
            false,
            "lazyTypeMetadata",
        ),
    ] {
        if let Some(path) = name.strip_prefix(prefix) {
            return Some(SwiftTypeMetadataDisplay {
                metadata: metadata_from_type_path(path)?,
                accessor,
                tag,
            });
        }
    }
    for (prefix, tag) in TYPE_METADATA_DISPLAY_PREFIXES {
        if let Some(suffix) = name.strip_prefix(prefix) {
            return Some(SwiftTypeMetadataDisplay {
                metadata: metadata_from_printed_suffix(suffix)?,
                accessor: matches!(
                    *prefix,
                    "type_metadata_accessor_for_" | "merged_type_metadata_accessor_for_"
                ),
                tag,
            });
        }
    }
    None
}

/// Recover a type from the identifier-safe suffix of a printed metadata
/// display (`merged_type_metadata_accessor_for_NSView`,
/// `lazy_cache_variable_for_type_metadata_for_FixtureApp_SomeType`): every
/// non-identifier run became one `_` through [`c_identifier`].
///
/// 1. The suffix must be non-empty and within the text bounds.
/// 2. A suffix starting with `__C_` (or at least two leading `_` before a
///    Clang-imported class name, as `c_identifier` of `__C.NSView` keeps the
///    double underscore and turns `.` into `_`) names an Objective-C class:
///    the marker is dropped and the rest is kept as one class name.
/// 3. Otherwise the suffix is split at `_` outside `<...>`, `(...)` and
///    `[...]`. Empty runs are dropped (lossy output of the sanitizer); two or
///    more components are joined with `.` (`FixtureApp_SomeType` becomes
///    `FixtureApp.SomeType`); a single component is the type path itself.
///    A file-private context prints as `(Name in HASH)` and becomes the
///    components `Name`, `in`, `HASH` (the separators collapse to one or
///    two `_`): an `in` component followed by a 16+ hex-digit hash is
///    dropped together with the hash, so
///    `FixtureApp_LaunchLayout_CodingKeys_in__HASH` keeps
///    `FixtureApp.FixtureLayout.CodingKeys` (`in` is never a path component).
/// 4. Unbalanced brackets, whitespace or characters that cannot appear in a
///    Swift identifier path make the parse fail (`None`).
fn metadata_from_printed_suffix(suffix: &str) -> Option<SwiftMetadata> {
    if suffix.is_empty() || suffix.len() > MAX_TEXT_BYTES {
        return None;
    }
    if let Some(class) = suffix.strip_prefix("__C_") {
        return metadata_from_type_path(class);
    }
    let parts: Vec<&str> = split_top_level(suffix, &['_'], true)?
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    let parts = drop_private_discriminator_parts(parts);
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 {
        return metadata_from_type_path(parts[0]);
    }
    let joined = parts.join(".");
    metadata_from_type_path(&joined)
}

/// Whether `text` is a file-private discriminator hash as the demangler
/// prints it inside `(Name in HASH)`: at least 16 ASCII hex digits, such as
/// `95627A31878B922D2620B3600AE7BB34`.
fn is_private_discriminator_hash(text: &str) -> bool {
    text.len() >= 16 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Drop the printed spelling of a file-private context `(Name in HASH)`
/// from `_`-separated path components: `in` followed by a 16+ hex-digit
/// hash is not part of the type path. `Name` stays a component; columns
/// that print the separators as `_in__HASH` reach here with the empty run
/// already removed.
fn drop_private_discriminator_parts<'a>(parts: Vec<&'a str>) -> Vec<&'a str> {
    let mut kept = Vec::with_capacity(parts.len());
    let mut index = 0usize;
    while index < parts.len() {
        if parts[index] == "in"
            && parts
                .get(index + 1)
                .is_some_and(|hash| is_private_discriminator_hash(hash))
        {
            index += 2;
            continue;
        }
        kept.push(parts[index]);
        index += 1;
    }
    kept
}

/// Parse a type metadata accessor from a printed display name such as
/// `type_metadata_accessor_for_FixtureApp_AppDelegate`,
/// `type_metadata_accessor_for_AppDelegate` or the merged accessor
/// `merged_type_metadata_accessor_for_FixtureApp_AppDelegate`.
///
/// The printed form was produced by running `c_identifier` over the
/// demangled text, which cannot be reversed exactly. The heuristic, in
/// order:
///
/// 1. A leading run of `_` before the prefix is ignored; the underscore
///    prefixes [`METADATA_DISPLAY_PREFIX`] and
///    `merged_type_metadata_accessor_for_` as well as the demangled
///    `type metadata accessor for ...` and `merged type metadata accessor
///    for ...` prefixes are accepted. A lazy cache variable for the type
///    metadata is not an accessor and is read with [`type_metadata_display`].
/// 2. A suffix starting with `__C_` names a Clang-imported Objective-C
///    class; the marker is dropped and the rest is kept as one class name
///    (underscores in class names are not separators).
/// 3. Otherwise the suffix is split at `_` outside `<...>`, `(...)` and
///    `[...]`. With two or more components the first is taken to be the
///    module and the components are joined with `.` (`FixtureApp_AppDelegate`
///    becomes `FixtureApp.AppDelegate`); a single component is the type path
///    itself (`AppDelegate`). `short_name` is the last `.`-component. A
///    file-private context `(Name in HASH)` prints as `Name`, `in`, `HASH`
///    after sanitizing: the `in` and 16+ hex-digit hash components are
///    dropped (`..._CodingKeys_in__HASH` keeps `CodingKeys`).
/// 4. Unbalanced brackets, top-level whitespace or characters that cannot
///    appear in a Swift identifier path make the parse fail (`None`).
///
/// Ambiguity is real: `_` in the printed name could have been a separator
/// or part of an identifier, and a generic type printed without brackets
/// (`FixtureApp_Holder_FixtureApp_Thing`) is indistinguishable from a nested
/// type path. The heuristic follows the common shape; callers that need
/// the exact path should use [`metadata_accessor`] on the raw symbol.
pub fn metadata_accessor_display(display_name: &str) -> Option<SwiftMetadata> {
    if display_name.is_empty() || display_name.len() > MAX_DISPLAY_BYTES {
        return None;
    }
    let trimmed = display_name.trim();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    while bytes.get(start) == Some(&b'_') {
        start += 1;
    }
    let name = &trimmed[start..];
    for prefix in [
        METADATA_DEMANGLED_PREFIX,
        "merged type metadata accessor for ",
    ] {
        if let Some(path) = name.strip_prefix(prefix) {
            return metadata_from_type_path(path);
        }
    }
    // Only the accessor prefixes, never the `metadata_accessor_for_` prefix
    // used by the lazy cache variable, name a metadata accessor.
    for (prefix, _) in TYPE_METADATA_DISPLAY_PREFIXES {
        if matches!(
            *prefix,
            "type_metadata_accessor_for_" | "merged_type_metadata_accessor_for_"
        ) && let Some(suffix) = name.strip_prefix(prefix)
        {
            return metadata_from_printed_suffix(suffix);
        }
    }
    None
}

/// The canonical printed display name for `meta`: the underscore prefix
/// followed by [`c_identifier`] of the type path. For paths that did not
/// carry the `__C.` prefix this is the spelling the symbol table prints.
pub fn metadata_accessor_display_name(meta: &SwiftMetadata) -> String {
    format!("{METADATA_DISPLAY_PREFIX}{}", c_identifier(&meta.type_path))
}

/// Parse and validate a qualified type path from demangled or display
/// form, removing the `__C.` module prefix.
fn metadata_from_type_path(path: &str) -> Option<SwiftMetadata> {
    let path = demangled_type_text(path)?;
    let parts = split_top_level(&path, &['.'], false)?;
    let short_name = (*parts.last()?).to_owned();
    if short_name.is_empty() || short_name.len() > MAX_TEXT_BYTES {
        return None;
    }
    Some(SwiftMetadata {
        type_path: path,
        short_name,
    })
}

/// Parse a demangled type written with parenthesized file-private contexts
/// (`FixtureApp.FixtureLayout.(CodingKeys in HASH)`): each `(Name in HASH)`
/// context component becomes `Name`, generic arguments after the
/// parenthesis stay attached, and non-private parentheses (tuple and
/// function types) are kept as written. Returns `None` for empty input,
/// unbalanced brackets, control bytes, a context without a name or an
/// overlong result. Used by [`parse_metadata_text`] for the type text of
/// metadata records, whose private nested types demangle this way.
fn demangled_type_text(path: &str) -> Option<String> {
    let path = strip_objc_module(path.trim());
    if path.is_empty() || path.len() > MAX_TEXT_BYTES {
        return None;
    }
    let parts = split_top_level(&path, &['.'], false)?;
    let mut cleaned = Vec::with_capacity(parts.len());
    for part in parts {
        cleaned.push(without_private_context(part)?);
    }
    let joined = cleaned.join(".");
    if joined.is_empty() || joined.len() > MAX_TEXT_BYTES {
        return None;
    }
    Some(joined)
}

/// Remove a demangled file-private context `(Name in HASH)` from one path
/// component, keeping `Name` and any generic arguments written after the
/// parenthesis. Parentheses that are not a `(Name in HASH)` context (a
/// tuple or function type) are kept as written. A context whose name is
/// empty or malformed gives `None`.
fn without_private_context(component: &str) -> Option<String> {
    if !component.starts_with('(') {
        return Some(component.to_owned());
    }
    let close = matching_close(component, 0)?;
    let inner = &component[1..close];
    let Some((name, hash)) = inner.rsplit_once(" in ") else {
        return Some(component.to_owned());
    };
    let name = name.trim();
    let hash = hash.trim();
    if !is_private_discriminator_hash(hash) {
        return Some(component.to_owned());
    }
    let tail = &component[close + 1..];
    let cleaned = if tail.is_empty() {
        name.to_owned()
    } else {
        // Generic arguments follow the context: `(Box in HASH)<T>`.
        format!("{name}{tail}")
    };
    if name.is_empty() || cleaned.len() > MAX_TEXT_BYTES || cleaned.contains(char::is_control) {
        return None;
    }
    Some(cleaned)
}

/// Remove the demangler's `__C.` Objective-C module prefix wherever it
/// qualifies a nominal type (`__C.NSApplication` becomes `NSApplication`,
/// `Swift.Optional<__C.NSWindow>` becomes `Swift.Optional<NSWindow>`).
/// The marker is only stripped where a type name can begin (start of the
/// text or after a non-identifier character), so a module whose own name
/// ends in `__C` keeps its text.
fn strip_objc_module(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous_is_identifier = false;
    let mut index = 0;
    while index < text.len() {
        if text[index..].starts_with(OBJC_MODULE_PREFIX) && !previous_is_identifier {
            index += OBJC_MODULE_PREFIX.len();
            previous_is_identifier = false;
            continue;
        }
        let ch = text[index..]
            .chars()
            .next()
            .expect("index is a char boundary");
        out.push(ch);
        previous_is_identifier = ch.is_alphanumeric() || ch == '_';
        index += ch.len_utf8();
    }
    out
}

/// Split `text` at characters in `separators` outside `<...>`, `(...)`
/// and `[...]`. Rejects unbalanced or mismatched brackets, control
/// characters, top-level whitespace and top-level characters that cannot
/// be part of a Swift qualified name. With `allow_empty` false, empty
/// components are rejected too.
fn split_top_level<'a>(
    text: &'a str,
    separators: &[char],
    allow_empty: bool,
) -> Option<Vec<&'a str>> {
    if text.len() > MAX_TEXT_BYTES.max(MAX_DISPLAY_BYTES) {
        return None;
    }
    let mut parts = Vec::new();
    let mut stack: Vec<char> = Vec::new();
    let mut start = 0usize;
    let mut previous: Option<char> = None;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' => stack.push('>'),
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            // `->` is a function-type arrow, never a closing `>`.
            '>' if previous == Some('-') => {}
            '>' | ')' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
            }
            c if c.is_control() => return None,
            c if stack.is_empty() && separators.contains(&c) => {
                let part = &text[start..index];
                if !allow_empty && part.is_empty() {
                    return None;
                }
                parts.push(part);
                start = index + c.len_utf8();
            }
            c if stack.is_empty() && c.is_whitespace() => return None,
            c if stack.is_empty()
                && !(c.is_alphanumeric() || c == '_' || c == '.' || c == '?' || c == '!') =>
            {
                return None;
            }
            _ => {}
        }
        previous = Some(ch);
    }
    if !stack.is_empty() {
        return None;
    }
    let last = &text[start..];
    if !allow_empty && last.is_empty() {
        return None;
    }
    parts.push(last);
    Some(parts)
}

/// A name as a C-like identifier: characters of C identifiers, `::` between
/// the parts of a qualified name and `~` that starts a destructor's part.
/// Every other run of bytes becomes one `_`, trailing `_` added by the
/// rewrite is dropped, and an empty or digit-leading result gets a leading
/// `_`. The result is at most 160 bytes, the decompiler's name bound.
/// Matches `decompile::callees::c_identifier` without depending on it.
pub fn c_identifier(name: &str) -> String {
    c_identifier_of(name, MAX_NAME_BYTES)
}

fn c_identifier_of(name: &str, max: usize) -> String {
    let mut out = String::new();
    let bytes = name.as_bytes();
    let mut index = 0;
    while index < bytes.len() && out.len() < max {
        let byte = bytes[index];
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            out.push(byte as char);
        } else if byte == b':'
            && bytes.get(index + 1) == Some(&b':')
            && !out.is_empty()
            && !out.ends_with(':')
            && index + 2 < bytes.len()
        {
            out.push_str("::");
            index += 1;
        } else if byte == b'~' && (out.is_empty() || out.ends_with("::")) {
            out.push('~');
        } else if !out.ends_with('_') {
            out.push('_');
        }
        index += 1;
    }
    while out.ends_with(':') {
        out.pop();
    }
    while out.len() > 1 && out.ends_with('_') && !name.ends_with('_') {
        out.pop();
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// The kind of Swift entity a raw symbol names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwiftNameKind {
    /// A global variable or static property.
    Global,
    /// A free function or method.
    Function,
    /// A property accessor (`getter`, `setter`, `modify`, ...).
    Accessor,
    /// An initializer (`init` or `__allocating_init`).
    Initializer,
    /// A deinitializer (`deinit` or `__deallocating_deinit`).
    Deinitializer,
    /// A closure nested in a function.
    Closure,
    /// A thunk (`@objc`, dispatch, partial apply, specialized, ...).
    Thunk,
    /// A field offset descriptor.
    FieldOffset,
    /// A type metadata accessor (`Ma`).
    TypeMetadataAccessor,
    /// A nominal type descriptor or other type metadata record.
    TypeDescriptor,
    /// Another metadata, witness or descriptor record.
    Metadata,
    /// An Objective-C method name (`-[Class selector]`).
    ObjCMethod,
    /// A runtime class or protocol name (`_TtC...`).
    Class,
}

/// One parameter of a demangled Swift signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftParameter {
    /// The argument label (`x`), or `None` for an unlabeled parameter (`_`).
    pub label: Option<String>,
    /// The parameter type with `__C.` stripped.
    pub ty: String,
}

impl SwiftParameter {
    /// The label as Swift writes it: the label, or `_` when unlabeled.
    pub fn label_text(&self) -> &str {
        self.label.as_deref().unwrap_or("_")
    }
}

/// A parsed Swift entity: callable, global, field or metadata record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftSymbol {
    /// What the symbol names.
    pub kind: SwiftNameKind,
    /// The leading module component, empty for an Objective-C class or a
    /// symbol with no readable module.
    pub module: String,
    /// Type and member context after the module, without generic arguments
    /// or private discriminators (`["Outer", "AppDelegate"]`).
    pub context: Vec<String>,
    /// The final entity name (`showPanel`, `settings.getter`, `app`),
    /// carrying a `.forwarder`, `.methodDescriptor` or `.merged` suffix
    /// where a thunk must stay distinct from its target.
    pub name: String,
    /// The readable qualified path without the module and without a
    /// parameter list (`AppDelegate.showPanel`, `AppDelegate.settings.getter`).
    pub path: String,
    /// The readable Swift-like name used in source text: for a function it
    /// carries the parameter labels (`AppDelegate.showPanel()`,
    /// `AppDelegate.applicationDidFinishLaunching(_:)`); for other entities
    /// it is [`Self::path`]. The effect clause is not part of it; see
    /// [`Self::is_throwing`], [`Self::effect_clause`] and [`Self::signature`].
    pub display: String,
    /// A C identifier for the entity, built with the decompiler's rules and
    /// bounded to 160 bytes (`AppDelegate_showPanel`). For Swift functions
    /// the module is omitted so long module-qualified spellings do not
    /// appear in calls and definitions.
    pub c_name: String,
    /// Parameters with labels and types, empty when the symbol has none.
    pub parameters: Vec<SwiftParameter>,
    /// Return or declared type with `__C.` stripped.
    pub result: Option<String>,
    /// Whether the demangled text began with `static`, or the symbol is an
    /// enum case constructor (`enum case for Module.Enum.case(...) -> ...`,
    /// a `WC` witness), which is a static factory of its enum.
    pub is_static: bool,
    /// The printed signature tail: `(types) [async] [throws] -> result`
    /// for a function (the effect clause kept in the demangler's order, so
    /// `Module.Type.f(x:) -> () throws -> ()` is written
    /// `(Swift.Int) throws -> ()`), ` : type` for a variable or accessor,
    /// empty otherwise. A function throws when [`Self::is_throwing`] says
    /// so, i.e. when the top-level clause before the return arrow is
    /// `throws` or `rethrows`; arrows inside closure parameter or result
    /// types never count.
    pub signature: String,
}

impl SwiftSymbol {
    /// The readable typed spelling `path(ParamType, ...)` for a function or
    /// closure, and [`Self::path`] for other entities
    /// (`AppDelegate.applicationDidFinishLaunching(Foundation.Notification)`).
    pub fn typed_display(&self) -> String {
        if matches!(
            self.kind,
            SwiftNameKind::Function
                | SwiftNameKind::Closure
                | SwiftNameKind::Thunk
                | SwiftNameKind::Initializer
        ) {
            format!(
                "{}({})",
                self.path,
                normalized_param_types(&self.parameters)
            )
        } else {
            self.path.clone()
        }
    }

    /// [`Self::typed_display`] with the result (` -> Result`) when known.
    pub fn full_signature(&self) -> String {
        let typed = self.typed_display();
        match &self.result {
            Some(result) if typed != self.path => format!("{typed} -> {result}"),
            _ => typed,
        }
    }

    /// Whether the function or closure has a `throws` (or `rethrows`) effect
    /// clause: the demangled `... -> T throws -> U`, `... async throws -> U`
    /// or `... throws -> ()` tail carries `throws` before its return arrow.
    /// Callers that render a Swift declaration add ` throws` between the
    /// parameter list and ` -> Result` when this is true; the effect clause
    /// is also visible in [`Self::signature`] as ` throws` or ` async throws`
    /// before `" -> "`.
    pub fn is_throwing(&self) -> bool {
        matches!(
            self.kind,
            SwiftNameKind::Function
                | SwiftNameKind::Closure
                | SwiftNameKind::Thunk
                | SwiftNameKind::Initializer
        ) && signature_throws(&self.signature)
    }

    /// The effect clause of the printed tail without surrounding spaces:
    /// `"throws"`, `"rethrows"`, `"async"`, `"async throws"` or empty for a
    /// function that is neither async nor throwing. Empty for entities with
    /// no return arrow.
    pub fn effect_clause(&self) -> String {
        if top_level_arrow(&self.signature).is_none() {
            return String::new();
        }
        let (effect, _, _) = parse_tail_clauses(&self.signature);
        let words: Vec<&str> = effect
            .split_whitespace()
            .filter(|word| matches!(*word, "async" | "throws" | "rethrows"))
            .collect();
        words.join(" ")
    }
}

/// Alias for callers that read functions rather than arbitrary symbols.
pub type SwiftFunction = SwiftSymbol;

/// The readable typed spelling of a callable symbol
/// (`AppDelegate.applicationDidFinishLaunching(Foundation.Notification)`,
/// `AppDelegate.showPanel()`), or `None` for non-callables.
pub fn function_signature(raw_symbol: &str) -> Option<String> {
    function(raw_symbol).map(|symbol| symbol.typed_display())
}

/// Whether `name` carries a Swift mangling prefix (`$s`, `_$s`, `$S`,
/// `_$S`, `$e`, `_T0`), the same test [`crate::demangle_swift::is_swift_symbol`]
/// uses.
pub fn is_swift_symbol(name: &str) -> bool {
    demangle_swift::is_swift_symbol(name)
}

/// Parse a printed, already demangled Swift callable name
/// (`Module.Owner.method(x: Swift.Int) -> ()`, `@objc ...`,
/// `partial apply forwarder for ...`, `Module.Owner.prop.getter : Type`)
/// or an Objective-C method name (`-[Class selector]`) into a readable
/// callable symbol.
///
/// Unlike [`function`], the input is not remangled: it is the text
/// `crate::demangle_swift::demangle` printed (or a message metadata name).
/// Non-callable text and malformed input return `None`.
pub fn parse_function_name(text: &str) -> Option<SwiftSymbol> {
    let text = strip_unmangled_suffix(text.trim());
    if text.is_empty() || text.len() > MAX_SYMBOL_BYTES {
        return None;
    }
    if text.starts_with("-[") || text.starts_with("+[") {
        return objc_method(text);
    }
    // Metadata records and witnesses are not callables even when their
    // demangled text carries a signature (`protocol witness for ...`).
    if parse_metadata_text(text).is_some() {
        return None;
    }
    let symbol = parse_entity_text(text)
        .filter(|symbol| matches!(symbol.kind, SwiftNameKind::Accessor | SwiftNameKind::Thunk))
        .or_else(|| parse_function_text(text))?;
    matches!(
        symbol.kind,
        SwiftNameKind::Function
            | SwiftNameKind::Accessor
            | SwiftNameKind::Initializer
            | SwiftNameKind::Deinitializer
            | SwiftNameKind::Closure
            | SwiftNameKind::Thunk
            | SwiftNameKind::ObjCMethod
    )
    .then_some(symbol)
}

/// Parse a callable Swift symbol (function, method, initializer,
/// deinitializer, property accessor, closure or thunk) into a readable name.
///
/// The input is the raw symbol (`_$s...`, `$S...`, `_T0...`) or a printed
/// Objective-C method name (`-[Class selector]`). Metadata records, type
/// records, field offsets and global variables return `None`; use
/// [`symbol`] for those.
pub fn function(raw_symbol: &str) -> Option<SwiftSymbol> {
    let symbol = symbol(raw_symbol)?;
    matches!(
        symbol.kind,
        SwiftNameKind::Function
            | SwiftNameKind::Accessor
            | SwiftNameKind::Initializer
            | SwiftNameKind::Deinitializer
            | SwiftNameKind::Closure
            | SwiftNameKind::Thunk
            | SwiftNameKind::ObjCMethod
    )
    .then_some(symbol)
}

/// Parse any Swift entity this module understands: callables, globals,
/// field offsets, type metadata accessors and descriptors, witness records
/// and runtime class names.
///
/// The readable forms are:
/// * function or method: `AppDelegate.showPanel()`,
///   `AppDelegate.applicationDidFinishLaunching(_:)`,
///   `Panel.compute(x:y:)`; the module is omitted;
/// * file-private names: the `33_<hash>LL` discriminator is dropped
///   (`AppDelegate.setupPanel()`, `AppDelegate_showPanel`);
/// * `@objc` / `dispatch thunk of` / `merged` thunks: the name of the
///   method they forward to; partial apply forwarders and method
///   descriptors get a `.forwarder` or `.methodDescriptor` suffix so they
///   remain distinct;
/// * accessors: `AppDelegate.settings.getter`, `AppDelegate.settings.setter`;
/// * protocol witnesses: the conforming type and the witnessed member
///   (`CIContextOption.init`, `NSURLResourceKey.hashValue`,
///   `LaunchLayout.CodingKeys.hash`); `signature` is `witness`;
/// * value witnesses: the type and operation (`CGPoint.getEnumTagSinglePayload`);
/// * closures and forwarders: `Container.setupViews.closure1`,
///   `Container.setupViews.closure1.closure2`, `...closure1.forwarder`;
/// * outlined helpers: `Type.outlinedInitWithTake`;
/// * metadata accessors and descriptors: `AppDelegate.typeMetadata`,
///   `AppDelegate.typeDescriptor`, and the other metadata tags;
/// * globals: `FixtureApp.app`, with `c_name` `FixtureApp_app`;
/// * metadata accessors and descriptors: `FixtureApp.AppDelegate.typeMetadata`,
///   `FixtureApp.AppDelegate.typeDescriptor`, and the other metadata tags;
/// * field offsets: `AppDelegate.settings`, with the field type in
///   `result`;
/// * runtime class names (`_TtC...`): `FixtureApp.Panel`.
pub fn symbol(raw_symbol: &str) -> Option<SwiftSymbol> {
    if raw_symbol.is_empty() || raw_symbol.len() > demangle_swift::MAX_SYMBOL_BYTES {
        return None;
    }
    if raw_symbol.starts_with("-[") || raw_symbol.starts_with("+[") {
        return objc_method(raw_symbol);
    }
    if let Some(class) = runtime_class(raw_symbol) {
        return Some(class_symbol(class));
    }
    match demangle_swift::demangle(raw_symbol) {
        Demangled::Full(text) => parse_symbol_text(strip_unmangled_suffix(&text)),
        Demangled::Partial { .. } => partial_symbol(raw_symbol),
        Demangled::NotSwift => None,
    }
}

/// The concise readable display of a Swift symbol for symbol lists and
/// pseudo-code headers: a Swift-like path with types shortened and no
/// module column, or `None` for non-Swift input or a symbol without a
/// readable name.
///
/// Forms:
/// * functions, methods, accessors, initializers, deinitializers, closures
///   and thunks: the module-less path with argument labels
///   (`AppDelegate.showPanel()`, `AppDelegate.applicationDidFinishLaunching(_:)`,
///   `FixtureOwner.throwsAndClosure(_:)`, `LaunchContainerView.setupViews.closure1`,
///   `AppDelegate.setupPanel.closure1.forwarder`);
/// * protocol witnesses: the conforming type and witnessed member
///   (`CIContextOption.init(rawValue:)`, `NSURLResourceKey.hashValue`,
///   `LaunchLayout.CodingKeys.hash(into:)`, `Hashable.==`);
/// * value witnesses: the type and operation (`CGPoint.getEnumTagSinglePayload`,
///   `CodingKeys.storeEnumTagSinglePayload`);
/// * enum case constructors: `Enum.case` (`FixtureQoS.QoSClass.userInitiated`);
/// * type metadata accessors and other type records: `<Type>.self`
///   (`LaunchContainerView.CodingKeys.self`); metadata code tags keep their
///   path (`Panel.methodLookup`);
/// * witness tables and conformance descriptors: `<Type>.witnessTable`,
///   `<Type>.<Protocol>.conformance`;
/// * property accessors: the module-less path (`PanelSettings.title.setter`);
///   accessor and function thunks: their target path (`Panel.showPanel()`,
///   `JSONEncoder.outputFormatting.setter`, `Panel.canBecomeKey.getter`),
///   with `.methodDescriptor` for method descriptors
///   (`Panel.showPanel.methodDescriptor`);
/// * generic conformance descriptors: `<Type>.<Protocol>.conformance` with
///   the generic signature dropped (`Dictionary.Encodable.conformance`,
///   `Array.Encodable.conformance`);
/// * globals and field offsets: `Module.member`, `Type.field`;
/// * Objective-C methods and runtime class names keep their readable form
///   (`NSApplication.setDelegate`, `FixtureApp.Panel`).
///
/// The module column is dropped from the path, as in
/// [`function_display`] (`FixtureApp.AppDelegate.showPanel` is
/// `AppDelegate.showPanel`); the first component stays qualified when the
/// symbol has no module (`CGPoint` is a Clang-imported C type). Parameter
/// types in [`SwiftSymbol::display`] are already `__C.`-stripped.
/// The result is bounded to `MAX_NAME_BYTES`; `None` when the symbol
/// itself has no readable name.
pub fn display_name(raw_symbol: &str) -> Option<String> {
    // A raw symbol (`_$s...`) or its demangled text (`protocol witness
    // for ...`, `partial apply forwarder ...`): the demangled text carries
    // spaces, the raw mangling never does.
    let symbol = match symbol(raw_symbol) {
        Some(symbol) => symbol,
        None if raw_symbol.contains(' ') => {
            parse_symbol_text(strip_unmangled_suffix(raw_symbol.trim()))?
        }
        None => return None,
    };
    let text = match symbol.kind {
        SwiftNameKind::Global => symbol.display,
        SwiftNameKind::FieldOffset => symbol.display,
        SwiftNameKind::Class | SwiftNameKind::ObjCMethod => symbol.display,
        SwiftNameKind::Accessor => symbol.path,
        SwiftNameKind::TypeMetadataAccessor
        | SwiftNameKind::TypeDescriptor
        | SwiftNameKind::Metadata => metadata_display_name(&symbol),
        SwiftNameKind::Thunk if symbol.path.ends_with(".methodDescriptor") => symbol.path,
        SwiftNameKind::Function
        | SwiftNameKind::Thunk
        | SwiftNameKind::Initializer
        | SwiftNameKind::Deinitializer
        | SwiftNameKind::Closure => symbol.display,
    };
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_NAME_BYTES {
        return None;
    }
    Some(text.to_owned())
}

/// The protocol name without its module column (`FixtureApp.Hashable` →
/// `Hashable`, `__C.Foo` → `Foo`), when the text is a dotted identifier.
fn short_protocol_name(protocol: &str) -> Option<String> {
    let stripped = strip_objc_module(protocol.trim());
    let parts: Vec<&str> = stripped.split('.').collect();
    let short = match parts.as_slice() {
        [] => return None,
        [only] => (*only).to_owned(),
        [_, rest @ ..] => rest.join("."),
    };
    (!short.is_empty()
        && short
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_'))
    .then_some(short)
}

/// The concise display of a metadata, witness or type record:
/// `<Type>.self` for metadata accessors and descriptors, the record's own
/// path for witness tables, conformance descriptors, value witnesses and
/// protocol witnesses, and the path as is for metadata code tags
/// (`Panel.methodLookup`).
fn metadata_display_name(symbol: &SwiftSymbol) -> String {
    match symbol.kind {
        SwiftNameKind::TypeMetadataAccessor | SwiftNameKind::TypeDescriptor => {
            let base = symbol
                .path
                .trim_end_matches(".typeMetadata")
                .trim_end_matches(".typeDescriptor");
            if base.is_empty() {
                symbol.display.clone()
            } else {
                format!("{base}.self")
            }
        }
        _ => {
            // Witness tables and conformance descriptors are the type's
            // record: `<Type>.witnessTable` and `<Type>.<Protocol>.conformance`
            // (module-less, as in `swift_runtime`). A protocol witness
            // (`Metadata` with the witness signature marker) is the
            // conforming type's member. Value witnesses carry their
            // operation as the member. Other metadata code tags keep the
            // module-less path as displayed.
            if symbol.kind == SwiftNameKind::Metadata && symbol.signature == "witness" {
                // A protocol witness: the conforming type and the witnessed
                // member (`CIContextOption.init`), no `.witness` suffix.
                return symbol.path.clone();
            }
            let last = symbol.name.rsplit('.').next().unwrap_or(&symbol.name);
            match last {
                "protocolWitnessTableAccessor"
                | "protocolWitnessTableCache"
                | "protocolWitnessTablePattern"
                | "protocolWitnessTable" => {
                    let base = symbol.path.trim_end_matches(&format!(".{last}"));
                    if base.is_empty() {
                        symbol.display.clone()
                    } else {
                        format!("{base}.witnessTable")
                    }
                }
                "protocolConformance" => {
                    let base = symbol.path.trim_end_matches(".protocolConformance");
                    let result = symbol.result.as_deref().unwrap_or("");
                    let protocol = split_top_level_sep(result, " : ")
                        .map(|(_, rest)| rest.trim())
                        .and_then(|rest| rest.split(" in ").next())
                        .map(str::trim)
                        .and_then(short_protocol_name)
                        .or_else(|| {
                            symbol
                                .signature
                                .strip_prefix("conformance ")
                                .and_then(short_protocol_name)
                        });
                    match protocol {
                        Some(protocol) if !base.is_empty() => {
                            format!("{base}.{protocol}.conformance")
                        }
                        _ if !base.is_empty() => format!("{base}.conformance"),
                        _ => symbol.display.clone(),
                    }
                }
                "getEnumTagSinglePayload"
                | "storeEnumTagSinglePayload"
                | "initializeBufferWithCopyOfBuffer"
                | "initializeWithCopy"
                | "initializeWithTake"
                | "assignWithCopy"
                | "assignWithTake"
                | "destroy"
                | "getEnumTag"
                | "destructiveProjectEnumData"
                | "destructiveInjectEnumTag"
                | "valueWitnessTable" => symbol.path.clone(),
                _ => symbol.display.clone(),
            }
        }
    }
}

/// The readable Swift-like display name of a callable, or `None`.
pub fn function_display(raw_symbol: &str) -> Option<String> {
    function(raw_symbol).map(|symbol| symbol.display)
}

/// The readable C identifier of a Swift *callable* symbol (function,
/// method, initializer, deinitializer, accessor, closure or thunk), or
/// `None` for globals, metadata, field offsets, Objective-C method names
/// and runtime class names.
///
/// This is the entry point a decompiler's call-name and definition-name
/// paths should use when replacing the released spelling of Swift
/// functions (`AppDelegate_showPanel`, `AppDelegate_applicationDidFinishLaunching`,
/// `AppDelegate_setupPanel_closure1`) under a profile-gated layer; globals
/// keep their `crate::swift_names::global` answer and other symbols keep
/// their existing spelling.
pub fn function_display_name(raw_symbol: &str) -> Option<String> {
    let symbol = symbol(raw_symbol)?;
    matches!(
        symbol.kind,
        SwiftNameKind::Function
            | SwiftNameKind::Accessor
            | SwiftNameKind::Initializer
            | SwiftNameKind::Deinitializer
            | SwiftNameKind::Closure
            | SwiftNameKind::Thunk
    )
    .then_some(symbol.c_name)
}

/// The readable C identifier of the Swift record at `raw_symbol` when the
/// decompiler prints that record by value rather than as a callable: a type
/// metadata accessor (`FixtureApp_AppDelegate_typeMetadata`), a partial
/// apply forwarder (`AppDelegate_setupPanel_closure1_forwarder`) or a
/// closure (`AppDelegate_setupPanel_closure1`). Everything else
/// (functions, metadata descriptors, data symbols, non-Swift symbols) gives
/// `None`.
///
/// The answer comes from the symbol's own raw mangling through
/// [`symbol`]; a forwarder keeps only its parent's module-less identifier
/// plus `_closure<N>_forwarder`, so nested closure forwarders still name
/// the method that owns them.
pub fn record_display_name(raw_symbol: &str) -> Option<String> {
    let symbol = symbol(raw_symbol)?;
    match symbol.kind {
        SwiftNameKind::TypeMetadataAccessor => {
            // Keep the module: the printed name does not separate it from a
            // nested type, so dropping it could make two accessors collide.
            let qualified = if symbol.module.is_empty() {
                symbol.path.clone()
            } else {
                format!("{}.{}", symbol.module, symbol.path)
            };
            Some(c_identifier(&qualified))
        }
        SwiftNameKind::Thunk => forwarder_display(&symbol.display),
        SwiftNameKind::Closure => Some(symbol.c_name),
        _ => None,
    }
}

/// A closure or partial apply forwarder recovered from its printed
/// identifier form: the demangled text passed through [`c_identifier`]
/// (`partial_apply_forwarder_for_closure_1_in_FixtureApp_AppDelegate_setupPanel_in__HASH`
/// for a file-private method, or `closure_1_in_FixtureApp_topLevel` for a
/// closure in a top-level function).
///
/// The printed form is lossy: the closure's parameter and result columns
/// collapse to `_`, and the enclosing method's columns cannot be separated
/// from its signature columns without a private discriminator. The
/// recovered fields follow the documented heuristic of [`printed_closure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftPrintedClosure {
    /// The module column (`FixtureApp`).
    pub module: String,
    /// Owner type columns after the module (`["AppDelegate"]`,
    /// `["Outer", "Inner"]`); empty for a top-level function.
    pub context: Vec<String>,
    /// The enclosing function or method name (`setupPanel`). When the
    /// parent prints a private `(name in HASH)` context, every column
    /// between the owner and `_in_` belongs to the mangled identifier and
    /// is joined back with `_`; otherwise the first lower-case column after
    /// the owner is taken as the name and the rest of the printed parent is
    /// treated as signature columns (so an underscore in a non-private
    /// method name is read as the start of those columns).
    pub method: String,
    /// The closure number: `1` for `closure #1`.
    pub number: u32,
    /// Whether the printed prefix was a partial apply forwarder
    /// (`partial_apply_forwarder_for_closure_...` or the ObjC variant)
    /// rather than a closure (`closure_...`).
    pub forwarder: bool,
    /// The readable qualified path without the module:
    /// `AppDelegate.setupPanel.closure1` or
    /// `AppDelegate.setupPanel.closure1.forwarder`.
    pub path: String,
    /// The readable C identifier the name layer prints for the closure or
    /// forwarder: `AppDelegate_setupPanel_closure1` or
    /// `AppDelegate_setupPanel_closure1_forwarder`.
    pub c_name: String,
}

/// Parse a closure or partial apply forwarder from its printed identifier
/// form (`partial_apply_forwarder_for_closure_1_in_...`,
/// `partial_apply_ObjC_forwarder_for_closure_1_in_...`,
/// `closure_1_in_...`, with an optional leading `_`).
///
/// The printed identifier is [`c_identifier`] of the demangled text
/// (`partial apply forwarder for closure #1 () -> () in
/// FixtureApp.AppDelegate.(setupPanel in _8F89...)() -> ()`), so every
/// separator is `_`:
///
/// 1. The prefix names the closure number and whether it is a forwarder.
/// 2. The closure signature columns between the number and `_in_` are
///    dropped. The first `_in_` after the number separates the closure
///    from its parent; if the signature itself contains a column named
///    `in` the split is ambiguous and follows the first `_in_`.
/// 3. The parent columns before a private `_in__<32 hex>` discriminator
///    name the method: the first column is the module (which must start
///    with an upper-case letter), following upper-case columns are the
///    owner path, and the remaining columns are the method name joined
///    with `_` (`FixtureApp_AppDelegate_setup_panel_in__HASH` gives
///    `AppDelegate.setup_panel`).
/// 4. Without a private discriminator, upper-case columns after the module
///    are the owner path and the next column is the method name; later
///    columns are the lossy signature and are dropped
///    (`FixtureApp_AppDelegate_showPanel_Swift_Int` gives
///    `AppDelegate.showPanel`).
///
/// Returns `None` for non-Swift text, malformed prefixes or numbers,
/// missing parent or method columns, an overlong input or characters
/// outside ASCII identifiers and `_`.
pub fn printed_closure(display: &str) -> Option<SwiftPrintedClosure> {
    let trimmed = display.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DISPLAY_BYTES {
        return None;
    }
    // A leading `_` is accepted for the `_partial_apply_forwarder_...`
    // spelling seen in printed callee columns.
    let name = trimmed.strip_prefix('_').unwrap_or(trimmed);
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let (forwarder, rest) =
        if let Some(rest) = name.strip_prefix("partial_apply_forwarder_for_closure_") {
            (true, rest)
        } else if let Some(rest) = name
            .strip_prefix("partial_apply_ObjC_forwarder_for_closure_")
            .or_else(|| name.strip_prefix("partial_apply_objc_forwarder_for_closure_"))
        {
            (true, rest)
        } else if let Some(rest) = name.strip_prefix("closure_") {
            (false, rest)
        } else {
            return None;
        };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 || rest.starts_with('0') {
        return None;
    }
    let number = rest[..digits].parse::<u32>().ok()?;
    let tail = rest[digits..].strip_prefix('_')?;
    let parent = if let Some(parent) = tail.strip_prefix("in_") {
        parent
    } else {
        let at = tail.find("_in_")?;
        &tail[at + "_in_".len()..]
    };
    if parent.is_empty() {
        return None;
    }
    let (columns, private): (Vec<&str>, bool) = match split_discriminator(parent) {
        Some((before, _hash)) => (
            before
                .split('_')
                .filter(|column| !column.is_empty())
                .collect(),
            true,
        ),
        None => (
            parent
                .split('_')
                .filter(|column| !column.is_empty())
                .collect(),
            false,
        ),
    };
    if columns.len() < 2 {
        return None;
    }
    let is_type = |column: &str| {
        column
            .trim_start_matches('_')
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
    };
    let module = columns[0];
    if !is_type(module) {
        return None;
    }
    let mut context = Vec::new();
    let mut index = 1usize;
    while index < columns.len() && is_type(columns[index]) {
        context.push(columns[index].to_owned());
        index += 1;
    }
    if index >= columns.len() {
        return None;
    }
    let method = if private {
        columns[index..].join("_")
    } else {
        columns[index].to_owned()
    };
    let valid = |component: &str| {
        !component.is_empty()
            && component.len() <= 200
            && component
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };
    if !valid(module) || !valid(&method) || !context.iter().all(|component| valid(component)) {
        return None;
    }
    let closure = format!(
        "closure{number}{}",
        if forwarder { ".forwarder" } else { "" }
    );
    let mut parts = context.clone();
    parts.push(method.clone());
    parts.push(closure);
    let path = parts.join(".");
    let c_name = c_identifier(&path);
    Some(SwiftPrintedClosure {
        module: module.to_owned(),
        context,
        method,
        number,
        forwarder,
        path,
        c_name,
    })
}

/// The readable C identifier of a printed closure or partial apply
/// forwarder ([`printed_closure`]): `AppDelegate_setupPanel_closure1` for
/// a closure, `AppDelegate_setupPanel_closure1_forwarder` for a forwarder.
/// Returns `None` for text that is not a printed closure spelling.
pub fn printed_closure_display(display: &str) -> Option<String> {
    printed_closure(display).map(|closure| closure.c_name)
}

/// The Swift path of a printed enum case constructor identifier: the
/// [`c_identifier`] of a `WC` witness' demangled text
/// (`enum case for Dispatch.DispatchQoS.QoSClass.userInitiated(Dispatch.DispatchQoS.QoSClass.Type) -> Dispatch.DispatchQoS.QoSClass`)
/// flattens to
/// `enum_case_for_Dispatch_DispatchQoS_QoSClass_userInitiated_Dispatch_DispatchQoS_QoSClass_Type_Dispatch_DispatchQoS_QoSClass`.
/// That spelling repeats the enum's type path around the `(Enum.Type)`
/// parameter and the return type, so the case path can be recovered without
/// guessing:
///
/// * strip `enum_case_for_`;
/// * the remainder is `N _ Q _Type_ Q`, where `Q` is the identifier-safe
///   type path including its module column and `N` is `Q` plus `_case`;
/// * both occurrences of the type path must agree (the text before
///   `_Type_` ends in `_ Q` and the text after it is `Q`), leaving the case
///   column `N` without `Q`; the module column (`Dispatch`) is dropped, as
///   for [`symbol`] on the raw symbol;
/// * the result is `DispatchQoS.QoSClass.userInitiated`.
///
/// Returns `None` for any other text, a malformed or inconsistent
/// spelling, an overlong input or characters outside ASCII identifiers and
/// `_`.
pub fn printed_enum_case_path(display: &str) -> Option<String> {
    let trimmed = display.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DISPLAY_BYTES {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let rest = trimmed.strip_prefix("enum_case_for_")?;
    let mut search = 0usize;
    while let Some(found) = rest[search..].find("_Type_") {
        let at = search + found;
        search = at + 1;
        let before = &rest[..at];
        let after = &rest[at + "_Type_".len()..];
        if after.is_empty() || before.len() <= after.len() + 1 || !before.ends_with(after) {
            continue;
        }
        let Some(prefix) = before[..before.len() - after.len()].strip_suffix('_') else {
            continue;
        };
        let Some(case) = prefix
            .strip_prefix(after)
            .and_then(|rest| rest.strip_prefix('_'))
        else {
            continue;
        };
        if case.is_empty() || case.starts_with('_') || case.ends_with('_') {
            continue;
        }
        let columns: Vec<&str> = after
            .split('_')
            .filter(|column| !column.is_empty())
            .collect();
        if columns.len() < 2 {
            continue;
        }
        let module = columns[0];
        if !module
            .trim_start_matches('_')
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            continue;
        }
        let mut path = columns[1..].join(".");
        path.push('.');
        path.push_str(case);
        if path.len() > MAX_TEXT_BYTES {
            return None;
        }
        return Some(path);
    }
    None
}

/// The readable identifier of a partial apply forwarder from its demangled
/// display (`partial apply forwarder for closure #2 (...) in
/// FixtureApp.AppDelegate.(setupPanel in _HASH)() -> ()` becomes
/// `AppDelegate_setupPanel_closure2_forwarder`), its printed identifier
/// (`partial_apply_forwarder_for_closure_2_in_...`, see [`printed_closure`])
/// or its parsed display (`AppDelegate.setupPanel.closure2.forwarder()`),
/// or `None` when `display` is not a partial apply forwarder.
pub fn forwarder_display(display: &str) -> Option<String> {
    let text = strip_unmangled_suffix(display.trim());
    if text.is_empty() || text.len() > MAX_SYMBOL_BYTES {
        return None;
    }
    if let Some(closure) = printed_closure(text) {
        return closure.forwarder.then_some(closure.c_name);
    }
    let symbol = parse_function_text(text)?;
    // The demangler's own text (`partial apply forwarder for closure #1 ...`)
    // reaches `parse_function_text` with its prefix and parses as a thunk
    // whose name ends in `.forwarder`.
    if symbol.kind == SwiftNameKind::Thunk
        && let Some(name) = symbol.name.strip_suffix(".forwarder")
        && name.starts_with("closure")
        && !symbol.c_name.is_empty()
    {
        return Some(symbol.c_name);
    }
    // An already parsed Swift closure forwarder display
    // (`Module.Type.method.closure1.forwarder()`) carries no prefix; its
    // `.forwarder` path component is the marker.
    let path = symbol.path.strip_suffix(".forwarder")?;
    let last = path.rsplit('.').next()?;
    if !last.starts_with("closure") || symbol.c_name.is_empty() {
        return None;
    }
    let qualified = if symbol.module.is_empty() {
        symbol.path.clone()
    } else {
        format!("{}.{}", symbol.module, symbol.path)
    };
    Some(c_identifier(&qualified))
}

/// Recognise the runtime class name Swift puts in Objective-C metadata:
/// `_TtC10FixtureKit5Panel`, `_TtCC10FixtureKit5Outer5Inner`,
/// `_TtCV10FixtureKit4Host6Nested`, `_TtCs12_SwiftObject`, and the
/// protocol form `_TtP...`. Returns the qualified path and short name.
pub fn runtime_class(raw: &str) -> Option<SwiftMetadata> {
    if raw.is_empty() || raw.len() > MAX_RUNTIME_NAME {
        return None;
    }
    let mut name = raw;
    for prefix in [
        "_OBJC_CLASS_$_",
        "OBJC_CLASS_$_",
        "_OBJC_CLASS_$",
        "OBJC_CLASS_$",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            name = rest;
            break;
        }
    }
    let name = name.strip_prefix('_').unwrap_or(name);
    let rest = name.strip_prefix("Tt")?;
    let bytes = rest.as_bytes();
    let mut index = 0usize;
    let mut kinds = 0usize;
    while index < bytes.len() && matches!(bytes[index], b'C' | b'V' | b'O' | b'P' | b'A') {
        index += 1;
        kinds += 1;
        if kinds > 8 {
            return None;
        }
    }
    if kinds == 0 {
        return None;
    }
    let mut words: Vec<String> = Vec::new();
    let module = if bytes.get(index) == Some(&b's') {
        index += 1;
        "Swift".to_owned()
    } else {
        parse_swift_identifier(rest, &mut index, &mut words)?
    };
    let mut components = Vec::with_capacity(kinds);
    for _ in 0..kinds {
        components.push(parse_swift_identifier(rest, &mut index, &mut words)?);
    }
    if index != bytes.len() {
        return None;
    }
    let short_name = components.last()?.clone();
    let mut path = module;
    if path.is_empty() {
        return None;
    }
    for component in &components {
        path.push('.');
        path.push_str(component);
    }
    (path.len() <= MAX_TEXT_BYTES).then_some(SwiftMetadata {
        type_path: path,
        short_name,
    })
}

/// Parse an Objective-C method name `-[Class selector]`,
/// `+[Class selector]` or `-[Class(Category) selector]` into a readable
/// name. A runtime Swift class (`_TtC...`) is resolved to its Swift path.
pub fn objc_method(name: &str) -> Option<SwiftSymbol> {
    if name.is_empty() || name.len() > MAX_DISPLAY_BYTES {
        return None;
    }
    let name = name.trim();
    let class_method = match name.as_bytes().first()? {
        b'-' => false,
        b'+' => true,
        _ => return None,
    };
    let inner = name.get(1..)?.strip_prefix('[')?.strip_suffix(']')?;
    let (owner, selector) = inner.split_once(' ')?;
    let owner = owner
        .split_once('(')
        .map_or(owner, |(class, _)| class)
        .trim();
    let selector = selector.trim();
    if owner.is_empty() || selector.is_empty() || selector.contains(char::is_control) {
        return None;
    }
    let (module, context) = match runtime_class(owner) {
        Some(meta) => split_type_path(&meta.type_path),
        None => {
            let parts = split_qualified(owner)?;
            let parts: Vec<String> = parts
                .into_iter()
                .map(|part| clean_component(&part))
                .collect::<Option<Vec<_>>>()?;
            if parts.len() > 1 {
                if parts[0] == "__C" {
                    (String::new(), parts[1..].to_vec())
                } else {
                    (parts[0].clone(), parts[1..].to_vec())
                }
            } else {
                (String::new(), parts)
            }
        }
    };
    if context.is_empty() {
        return None;
    }
    let (base, labels) = objc_selector_parts(selector)?;
    let mut path_parts = context.clone();
    path_parts.push(base.clone());
    let path = path_parts.join(".");
    let parameters: Vec<SwiftParameter> = labels
        .into_iter()
        .map(|label| SwiftParameter {
            label,
            ty: String::new(),
        })
        .collect();
    let label_sig = label_signature(&parameters);
    let display = format!("{path}{label_sig}");
    let c_name = sanitized_name(&format!(
        "{}.{}",
        context.join("."),
        selector_ident(selector)
    ));
    Some(SwiftSymbol {
        kind: SwiftNameKind::ObjCMethod,
        module,
        context,
        name: base,
        path,
        display,
        c_name,
        parameters,
        result: None,
        is_static: class_method,
        signature: label_sig,
    })
}

/// The base identifier of an Objective-C selector: the part before the
/// first colon (`setDelegate:` -> `setDelegate`, `init` -> `init`).
fn selector_ident(selector: &str) -> &str {
    selector.split(':').next().unwrap_or(selector)
}

/// Split `Class` or `Module.Class` into module and context, resolving a
/// Swift runtime class name.
fn split_type_path(path: &str) -> (String, Vec<String>) {
    let path = strip_objc_module(path);
    let parts: Vec<String> = split_qualified(&path).unwrap_or_default();
    match parts.split_first() {
        Some((module, rest)) if !rest.is_empty() => (module.clone(), rest.to_vec()),
        _ => (String::new(), parts),
    }
}

/// Selector `foo:bar:` -> base `foo` and one label per colon (`None` for an
/// unlabeled argument, `Some("bar")` for a named following part).
fn objc_selector_parts(selector: &str) -> Option<(String, Vec<Option<String>>)> {
    if selector.is_empty() || selector.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut segments = selector.split(':');
    let base = segments.next()?.trim();
    if base.is_empty() || base.contains(char::is_whitespace) {
        return None;
    }
    let mut rest: Vec<&str> = segments.collect();
    if rest.is_empty() {
        return Some((base.to_owned(), Vec::new()));
    }
    // A trailing empty segment is the empty label after the last colon
    // (`setDelegate:` has one unlabeled argument; `application:openFile:`
    // has an unlabeled first argument and a labeled second argument).
    if rest.last().is_some_and(|segment| segment.trim().is_empty()) {
        rest.pop();
    }
    let labeled = |segment: &&str| {
        let segment = segment.trim();
        (!segment.is_empty()).then(|| segment.to_owned())
    };
    let mut labels = Vec::with_capacity(rest.len() + 1);
    labels.push(None);
    labels.extend(rest.iter().map(labeled));
    Some((base.to_owned(), labels))
}

/// Parse demangled text into a symbol at the first shape that fits.
fn parse_symbol_text(text: &str) -> Option<SwiftSymbol> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return None;
    }
    // Descriptors and entities with a declared type contain ` : ` and are
    // not callables; check them before functions so `name : Type` is never
    // read as a parameter signature. The metadata parser owns protocol
    // witnesses too (`protocol witness for ... in conformance ...`): a
    // witness clause that fails to parse is not a function.
    if text.starts_with("protocol witness for ") {
        return parse_metadata_text(text);
    }
    if let Some(symbol) = parse_metadata_text(text) {
        return Some(symbol);
    }
    if let Some(symbol) = parse_entity_text(text) {
        return Some(symbol);
    }
    if let Some(function) = parse_function_text(text) {
        return Some(function);
    }
    let global = parse_global_text(text)?;
    let parts: Vec<&str> = global.member.split('.').collect();
    let name = parts.last()?.to_string();
    let context: Vec<String> = parts[..parts.len().saturating_sub(1)]
        .iter()
        .map(|part| (*part).to_owned())
        .collect();
    let path = global.member.clone();
    Some(SwiftSymbol {
        kind: SwiftNameKind::Global,
        module: global.module.clone(),
        context,
        name,
        path: path.clone(),
        display: format!("{}.{}", global.module, global.member),
        c_name: global.c_name,
        parameters: Vec::new(),
        result: Some(global.display_type),
        is_static: text.starts_with("static "),
        signature: text
            .split_once(" : ")
            .map(|(_, ty)| format!(" : {}", ty.trim()))
            .unwrap_or_default(),
    })
}

/// Parse a variable or property accessor from `Module.Type.name : Type`
/// text (after the normal module prefix and any `static`). Returns `None`
/// when the text is a function or a descriptor.
fn parse_entity_text(text: &str) -> Option<SwiftSymbol> {
    let mut text = text.trim();
    let mut is_static = false;
    let mut method_descriptor = false;
    let mut thunk = false;
    let mut merged = false;
    loop {
        if let Some(rest) = text.strip_prefix("static ") {
            is_static = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("method descriptor for ") {
            method_descriptor = true;
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("dispatch thunk of ") {
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text
            .strip_prefix("@objc ")
            .or_else(|| text.strip_prefix("@nonobjc "))
            .or_else(|| text.strip_prefix("dynamic "))
            .or_else(|| text.strip_prefix("super "))
        {
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("merged ") {
            merged = true;
            text = rest.trim();
        } else {
            break;
        }
    }
    let (entity, declared) = text.split_once(" : ")?;
    let declared = strip_objc_module(declared.trim());
    if declared.is_empty() || declared.len() > MAX_TEXT_BYTES {
        return None;
    }
    let parts = split_qualified(entity)?;
    if parts.len() < 2 || !is_module_name(&parts[0]) {
        return None;
    }
    let module = parts[0].clone();
    let cleaned: Vec<String> = parts[1..]
        .iter()
        .map(|part| clean_component(part))
        .collect::<Option<Vec<_>>>()?;
    let accessor = matches!(
        cleaned.last().map(String::as_str),
        Some(
            "getter"
                | "setter"
                | "modify"
                | "materializeForSet"
                | "willset"
                | "didset"
                | "read"
                | "unsafeMutableAddressor"
                | "owningMutableAddressor"
                | "nativeOwningMutableAddressor"
                | "unsafeAddressor"
                | "owningAddressor"
                | "nativeOwningAddressor"
        )
    );
    if (thunk || merged) && !accessor {
        // A thunk or method descriptor always names a function or an
        // accessor, never a global variable.
        return None;
    }
    let mut name = if accessor && cleaned.len() >= 2 {
        format!(
            "{}.{}",
            cleaned[cleaned.len() - 2],
            cleaned[cleaned.len() - 1]
        )
    } else {
        cleaned.last()?.clone()
    };
    let context = if accessor && cleaned.len() >= 2 {
        cleaned[..cleaned.len() - 2].to_vec()
    } else {
        cleaned[..cleaned.len() - 1].to_vec()
    };
    let mut path = if context.is_empty() {
        name.clone()
    } else {
        format!("{}.{}", context.join("."), name)
    };
    let (kind, display) = if accessor {
        if method_descriptor {
            name.push_str(".methodDescriptor");
            path.push_str(".methodDescriptor");
            (SwiftNameKind::Thunk, path.clone())
        } else if thunk || merged {
            // `dispatch thunk of T.prop.setter : U`, `@objc T.prop.getter : U`:
            // the accessor's readable path, module-less.
            (SwiftNameKind::Thunk, path.clone())
        } else {
            (SwiftNameKind::Accessor, format!("{module}.{path}"))
        }
    } else {
        (SwiftNameKind::Global, format!("{module}.{path}"))
    };
    let c_name = c_identifier(&format!("{module}.{path}"));
    Some(SwiftSymbol {
        kind,
        module,
        context,
        name,
        path,
        display,
        c_name,
        parameters: Vec::new(),
        result: Some(declared.clone()),
        is_static,
        signature: format!(" : {declared}"),
    })
}

/// Parse a callable function, method, initializer, closure or thunk from
/// demangled text.
/// Byte offset of the `>` matching the `<` that opened `text` (the text
/// starts right after that `<`). Nested `<...>` groups (a generic type
/// among the specialization arguments, `Swift.Array<Swift.String>`) are
/// skipped.
fn matching_angle(text: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_function_text(text: &str) -> Option<SwiftSymbol> {
    let mut text = text.trim();
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut is_static = false;
    let mut forwarder = false;
    let mut method_descriptor = false;
    let mut merged = false;
    let mut thunk = false;
    let mut specialized = false;
    let mut enum_case = false;
    let mut closure_prefix = None;
    loop {
        if let Some(rest) = text.strip_prefix("static ") {
            is_static = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("enum case for ") {
            // `WC` witness: the static constructor function of one enum
            // case, `enum case for M.Enum.case(M.Enum.Type) -> M.Enum`.
            enum_case = true;
            text = rest.trim();
        } else if let Some(rest) = text
            .strip_prefix("@objc ")
            .or_else(|| text.strip_prefix("@nonobjc "))
            .or_else(|| text.strip_prefix("dynamic "))
            .or_else(|| text.strip_prefix("super "))
        {
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("merged ") {
            merged = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("dispatch thunk of ") {
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text
            .strip_prefix("partial apply forwarder for ")
            .or_else(|| text.strip_prefix("partial apply ObjC forwarder for "))
        {
            forwarder = true;
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("method descriptor for ") {
            method_descriptor = true;
            thunk = true;
            text = rest.trim();
        } else if let Some(rest) = text.strip_prefix("generic specialization <") {
            // `generic specialization <Swift.String> of Module.Type.method(...)`:
            // the specialization arguments are not part of the name; the
            // base entity is the callable with the `.specialized` suffix.
            let close = matching_angle(rest)?;
            let after = rest[close + 1..].trim_start();
            let after = after.strip_prefix("of ")?;
            specialized = true;
            thunk = true;
            text = after.trim();
        } else if let Some(rest) = text.strip_prefix("function signature specialization <") {
            // `function signature specialization <Arg[0] = Dead> of
            // Module.Type.method(...)`: the specialization attributes are
            // not part of the name. The `of ` after the closing `>` must
            // follow; a malformed prefix returns `None`.
            let close = matching_angle(rest)?;
            let after = rest[close + 1..].trim_start();
            let after = after.strip_prefix("of ")?;
            specialized = true;
            thunk = true;
            text = after.trim();
        } else if let Some(rest) = text.strip_prefix("outlined ") {
            // `outlined init with copy of Module.Type`,
            // `outlined destroy of Module.Type`, ...: a value-witness helper
            // over a type (`Type.outlinedInitWithCopy`). The operation is
            // kept in the name as the suffix; the type is the path.
            let (operation, type_text) = rest
                .split_once(" of ")
                .map(|(operation, type_text)| (operation.trim(), type_text.trim()))?;
            if operation.is_empty() || type_text.is_empty() {
                return None;
            }
            return parse_outlined_text(operation, type_text, is_static);
        } else if let Some(rest) = text.strip_prefix("closure #") {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let number = rest[..digits].parse::<u32>().ok()?;
            closure_prefix = Some((number, rest[digits..].trim().to_owned()));
            break;
        } else {
            break;
        }
    }
    if let Some((number, header)) = closure_prefix {
        return parse_closure_text(
            number,
            &header,
            ClosureFlags {
                is_static,
                forwarder,
                merged,
                thunk,
            },
        );
    }
    // A no-argument function (`foo() -> ()`) can be confused with a
    // context parenthesized as `(name in _HASH)`; only a parameter list
    // opening after a complete qualified name is the signature.
    let signature = split_signature(text);
    if enum_case && signature.is_none() {
        // An enum case constructor always prints its `(Enum.Type) -> Enum`
        // signature; a bare name after `enum case for` is not one.
        return None;
    }
    let (qual, params, tail) = match signature {
        Some(parts) => parts,
        None => {
            // A no-argument entity without a parameter list
            // (`Module.Type.__deallocating_deinit`): it must be a dotted
            // qualified name without whitespace.
            if !text.contains('.') || text.contains(char::is_whitespace) {
                return None;
            }
            (text, "", "")
        }
    };
    let (module, context, base_name) = parse_qualified_entity(qual)?;
    let (parameters, raw_signature) = parse_parameters(params, &tail)?;
    let label_sig = label_signature(&parameters);
    let result = parse_result(&tail);
    let suffix = if forwarder {
        ".forwarder"
    } else if method_descriptor {
        ".methodDescriptor"
    } else if merged {
        ".merged"
    } else if specialized {
        ".specialized"
    } else {
        ""
    };
    let path_name = format!("{base_name}{suffix}");
    let path = if context.is_empty() {
        path_name.clone()
    } else {
        format!("{}.{path_name}", context.join("."))
    };
    let display = format!("{path}{label_sig}");
    let kind = if !suffix.is_empty() || thunk {
        SwiftNameKind::Thunk
    } else if base_name == "init" || base_name == "__allocating_init" {
        SwiftNameKind::Initializer
    } else if base_name == "deinit" || base_name == "__deallocating_deinit" {
        SwiftNameKind::Deinitializer
    } else {
        SwiftNameKind::Function
    };
    let c_base = if context.is_empty() {
        path_name.clone()
    } else {
        format!("{}.{path_name}", context.join("."))
    };
    Some(SwiftSymbol {
        kind,
        module,
        context,
        name: format!("{base_name}{suffix}"),
        path,
        display,
        c_name: sanitized_name(&c_base),
        parameters,
        result,
        is_static: is_static || enum_case,
        signature: raw_signature,
    })
}

/// Parse an `outlined <operation> of <Type>` demangled helper
/// (`outlined init with take of Foundation.URL?`, `outlined consume of
/// Foundation.Data._Representation`, `outlined init with copy of
/// Swift.Optional<Foundation.URL>`): the readable type with the operation
/// as its `.outlinedInitWithTake`-style member.
///
/// The type is shortened for the path ([`readable_outlined_type`]):
/// `Foundation.URL?` and `Swift.Optional<Foundation.URL>` both spell
/// `URL?`, `Foundation.Data._Representation` spells `Data._Representation`,
/// a tuple `(Swift.String, FixtureApp.AppItem)` spells `(String, AppItem)`.
/// The leading module column of the original type stays in `module` (the
/// path omits it, as for every other symbol). `result` is `None`: the type
/// is the operation's receiver, not a Swift return type.
fn parse_outlined_text(operation: &str, type_text: &str, is_static: bool) -> Option<SwiftSymbol> {
    let tag = outlined_operation_tag(operation)?;
    let type_text = type_text.trim();
    if type_text.is_empty() || type_text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let readable = readable_outlined_type(type_text)?;
    if readable.is_empty() || readable.len() > MAX_TEXT_BYTES || readable.contains(char::is_control)
    {
        return None;
    }
    let module = leading_type_module(type_text).unwrap_or_default();
    let path = format!("{readable}.{tag}");
    let c_name = c_identifier(&path);
    Some(SwiftSymbol {
        kind: SwiftNameKind::Thunk,
        module,
        context: vec![readable],
        name: tag.to_owned(),
        path: path.clone(),
        display: path,
        c_name,
        parameters: Vec::new(),
        result: None,
        is_static,
        signature: String::new(),
    })
}

/// The module of a raw Swift symbol's leading nominal (`_$s10Foundation3URLV`
/// → `Foundation`): the first length-prefixed identifier after the
/// mangling payload prefix, when it is a module name.
fn mangled_module(raw: &str) -> Option<String> {
    let body = raw
        .trim_start_matches('_')
        .strip_prefix('$')?
        .strip_prefix('s')
        .or_else(|| {
            raw.trim_start_matches('_')
                .strip_prefix('$')?
                .strip_prefix('S')
        })?;
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let length: usize = body[..digits].parse().ok()?;
    if length == 0 || length > 64 {
        return None;
    }
    let name = body.get(digits..digits + length)?;
    is_module_name(name).then(|| name.to_owned())
}

/// The leading module column of a demangled type text, when it has one
/// (`Foundation.URL?` → `Foundation`, `Swift.Optional<Foundation.URL>` →
/// `Swift`, `(Swift.String, FixtureApp.AppItem)` → `None`). `__C.` is
/// stripped before the split, so a Clang-imported type has no module.
fn leading_type_module(text: &str) -> Option<String> {
    let cleaned = demangled_type_text(text)?;
    let parts = split_qualified(&cleaned)?;
    if parts.len() < 2 {
        return None;
    }
    let module = clean_component(&parts[0])?;
    is_module_name(&module).then_some(module)
}

/// Shorten a demangled Swift type for an outlined helper's path:
/// module columns are dropped at every nominal group, `Swift.Optional<T>`
/// and `T?` spell `T?`, `Swift.Array<T>` spells `[T]`,
/// `Swift.Dictionary<K, V>` spells `[K: V]`, tuples `(A, B)` and function
/// types `A -> B` convert their parts recursively, and nested types keep
/// their inner components (`Data._Representation`, `LaunchLayout.CodingKeys`).
///
/// Returns `None` for empty input, unbalanced brackets, control bytes,
/// depth or length overflow, or a group that is not a type spelling.
fn readable_outlined_type(text: &str) -> Option<String> {
    readable_outlined_type_at(text, 0)
}

fn readable_outlined_type_at(text: &str, depth: usize) -> Option<String> {
    if depth > 8 {
        return None;
    }
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_TEXT_BYTES || text.contains(char::is_control) {
        return None;
    }
    // Effect and ownership prefixes keep their word.
    for prefix in [
        "inout ",
        "isolated ",
        "sending ",
        "borrowing ",
        "consuming ",
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let converted = readable_outlined_type_at(rest, depth + 1)?;
            return Some(format!("{prefix}{converted}"));
        }
    }
    // Attributes (`@Sendable`, `@escaping`, `@convention(block)`): keep as
    // written before the converted type.
    if text.starts_with('@') {
        let rest = text;
        let mut attributes: Vec<String> = Vec::new();
        let mut rest = rest;
        while rest.starts_with('@') {
            if attributes.len() >= 4 {
                return None;
            }
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let attribute = &rest[..end];
            if attribute.len() < 2
                || !attribute[1..]
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.')
            {
                return None;
            }
            attributes.push(attribute.to_owned());
            rest = rest[end..].trim_start();
        }
        let converted = readable_outlined_type_at(rest, depth + 1)?;
        return Some(format!("{} {converted}", attributes.join(" ")));
    }
    // Optional suffix `T?` / `T!` (keep the metatype suffix `.Type` as
    // a component of the nominal path below).
    if let Some(base) = text.strip_suffix('?') {
        let base = base.trim_end();
        if base.is_empty() {
            return None;
        }
        return Some(format!("{}?", readable_outlined_type_at(base, depth + 1)?));
    }
    if let Some(base) = text.strip_suffix('!') {
        let base = base.trim_end();
        if base.is_empty() {
            return None;
        }
        return Some(format!("{}!", readable_outlined_type_at(base, depth + 1)?));
    }
    // Function type: top-level arrow.
    if let Some(arrow) = top_level_arrow(text) {
        let left = readable_outlined_type_at(text[..arrow].trim(), depth + 1)?;
        let right = readable_outlined_type_at(text[arrow + 2..].trim(), depth + 1)?;
        return Some(format!("{left} -> {right}"));
    }
    // Tuple or parenthesised type: `(A, B)`, `(label: A)`, `()`.
    if text.starts_with('(') {
        let close = matching_close(text, 0)?;
        if close != text.len() - 1 {
            return None;
        }
        let inner = &text[1..close];
        if inner.trim().is_empty() {
            return Some("()".to_owned());
        }
        let parts = split_arguments(inner, ',')?;
        let mut converted = Vec::with_capacity(parts.len());
        for part in parts {
            let part = part.trim();
            if part.is_empty() {
                return None;
            }
            if let Some(colon) = top_level_char(part, ':') {
                let label = part[..colon].trim();
                let ty = readable_outlined_type_at(part[colon + 1..].trim(), depth + 1)?;
                if label.is_empty() || !label.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                    return None;
                }
                converted.push(format!("{label}: {ty}"));
            } else {
                converted.push(readable_outlined_type_at(part, depth + 1)?);
            }
        }
        return Some(format!("({})", converted.join(", ")));
    }
    // Generic application `Base<Arg, ...>` occupying the whole text.
    if let Some(open) = top_level_open_angle(text) {
        let close = matching_close(text, open)?;
        if close != text.len() - 1 {
            return None;
        }
        let base_text = text[..open].trim();
        let base = short_nominal_path(base_text)?;
        let short = base.rsplit('.').next()?;
        // Only the Swift standard-library containers are sugar; a type
        // named `Optional` in another module keeps its generic spelling.
        let stdlib = !base_text.contains('.')
            || base_text.starts_with("Swift.")
            || base_text.starts_with("_Concurrency.");
        let args = split_arguments(&text[open + 1..close], ',')?;
        let mut converted = Vec::with_capacity(args.len());
        for arg in args {
            converted.push(readable_outlined_type_at(arg.trim(), depth + 1)?);
        }
        if stdlib {
            match (short, converted.as_slice()) {
                ("Optional", [only]) => return Some(format!("{only}?")),
                ("Array", [only]) => return Some(format!("[{only}]")),
                ("Dictionary", [key, value]) => return Some(format!("[{key}: {value}]")),
                _ => {}
            }
        }
        return Some(format!("{base}<{}>", converted.join(", ")));
    }
    short_nominal_path(text)
}

/// The byte index of the first `<` outside `(...)` and `[...]`, or `None`.
fn top_level_open_angle(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'<' if stack.is_empty() => return Some(index),
            b'<' => stack.push(b'>'),
            b'(' | b'[' => stack.push(if bytes[index] == b'(' { b')' } else { b']' }),
            b'>' if index > 0 && bytes[index - 1] == b'-' => {}
            b'>' | b')' | b']' => {
                if stack.pop() != Some(bytes[index]) {
                    return None;
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Drop the leading module column of a nominal type path and strip `__C.`
/// (`Foundation.Data._Representation` → `Data._Representation`,
/// `FixtureApp.AppItem` → `AppItem`, `__C.URL` → `URL`, `URL` → `URL`).
/// Components must be identifiers; a generic suffix is not accepted here.
fn short_nominal_path(text: &str) -> Option<String> {
    let text = strip_objc_module(text.trim());
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let parts = split_top_level(&text, &['.'], false)?;
    if parts.len() >= 2 {
        let module = parts[0];
        if !is_module_name(module) {
            return None;
        }
        for part in &parts[1..] {
            if part.is_empty() || !part.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                return None;
            }
        }
        return Some(parts[1..].join("."));
    }
    let only = parts[0];
    if only.is_empty() || !only.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
        return None;
    }
    Some(only.to_owned())
}

/// The member name for an outlined value-witness operation as the demangler
/// words it (`outlined init with take of X` → `outlinedInitWithTake`). Only
/// the operations the demangler prints are accepted; any other text returns
/// `None` rather than inventing a member name.
fn outlined_operation_tag(operation: &str) -> Option<&'static str> {
    Some(match operation {
        "init with copy" => "outlinedInitWithCopy",
        "init with take" => "outlinedInitWithTake",
        "assign with take" => "outlinedAssignWithTake",
        "assign with copy" => "outlinedAssignWithCopy",
        "consume" => "outlinedConsume",
        "destroy" => "outlinedDestroy",
        "copy" => "outlinedCopy",
        "retain" => "outlinedRetain",
        "release" => "outlinedRelease",
        "enum get tag" => "outlinedEnumGetTag",
        _ => return None,
    })
}

struct ClosureFlags {
    is_static: bool,
    forwarder: bool,
    merged: bool,
    thunk: bool,
}

fn parse_closure_text(number: u32, header: &str, flags: ClosureFlags) -> Option<SwiftSymbol> {
    // `closure #2 (types) -> result in <parent>`: the parent is the
    // enclosing function (`Module.Type.(method in HASH)() -> ()`) or another
    // closure header (`closure #1 () -> () in Module.Type.method() -> ()`).
    let (header, parent_text) = split_top_level_word(header, " in ")?;
    let parent_text = parent_text.trim();
    let parent = parse_function_text(parent_text).or_else(|| {
        let rest = parent_text.strip_prefix("closure #")?;
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let number = rest[..digits].parse::<u32>().ok()?;
        parse_closure_text(
            number,
            rest[digits..].trim(),
            ClosureFlags {
                is_static: false,
                forwarder: false,
                merged: false,
                thunk: false,
            },
        )
    })?;
    let (params, tail) = split_closure_header(header.trim())?;
    let closure_name = format!("closure{number}");
    let (parameters, _) = parse_parameters(&params, &tail)?;
    let label_sig = label_signature(&parameters);
    let result = parse_result(&tail);
    let mut suffix = String::new();
    if flags.forwarder {
        suffix.push_str(".forwarder");
    } else if flags.merged {
        suffix.push_str(".merged");
    }
    let base_path = format!("{}.{closure_name}{suffix}", parent.path);
    let base_c = format!("{}_{closure_name}{suffix}", parent.c_name);
    let c_name = c_name_from_path(&base_c);
    let display = format!("{base_path}{label_sig}");
    let signature = format!(
        "({}){}",
        normalized_param_types(&parameters),
        tail.trim_end()
    );
    Some(SwiftSymbol {
        kind: if flags.forwarder || flags.merged || flags.thunk {
            SwiftNameKind::Thunk
        } else {
            SwiftNameKind::Closure
        },
        module: parent.module.clone(),
        context: {
            let mut context = parent.context.clone();
            context.push(parent.name.clone());
            context
        },
        name: format!("{closure_name}{suffix}"),
        path: base_path,
        display,
        c_name,
        parameters,
        result,
        is_static: parent.is_static || flags.is_static,
        signature,
    })
}

fn c_name_from_path(path: &str) -> String {
    c_identifier(path)
}

fn sanitized_name(path: &str) -> String {
    c_identifier(path)
}

/// Split a demangled function body into `(qualified name, parameter text,
/// tail)` at the parameter list parentheses. Parenthesized context
/// components such as private names `(setupPanel in _HASH)` contain a
/// top-level ` in ` and are kept as part of the qualified name.
fn split_signature<'a>(text: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'<' => {
                stack.push(b'>');
                index += 1;
            }
            b'(' if stack.is_empty() => {
                let close = matching_close(text, index)?;
                let inner = &text[index + 1..close];
                if top_level_word(inner, " in ").is_some() {
                    // Private or extension context: part of the qualified
                    // name; continue looking for the parameter list.
                    index = close + 1;
                    continue;
                }
                let prefix = text[..index].trim();
                let tail = text[close + 1..].trim();
                if prefix.is_empty() {
                    return None;
                }
                return Some((prefix, inner, tail));
            }
            b'(' | b'[' => {
                stack.push(if byte == b'(' { b')' } else { b']' });
                index += 1;
            }
            b'>' | b')' | b']' => {
                if stack.pop() != Some(byte) {
                    return None;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    None
}

fn matching_close(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'<' => stack.push(b'>'),
            b'(' | b'[' => stack.push(if byte == b'(' { b')' } else { b']' }),
            b'>' if index > 0 && bytes[index - 1] == b'-' => {}
            b'>' | b')' | b']' => {
                if stack.pop() != Some(byte) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Split `text` at a top-level keyword such as `" in "` outside brackets.
fn split_top_level_word<'a>(text: &'a str, word: &str) -> Option<(&'a str, &'a str)> {
    let index = top_level_word(text, word)?;
    Some((&text[..index], &text[index + word.len()..]))
}

fn top_level_word(text: &str, word: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'<' => {
                stack.push(b'>');
                index += 1;
            }
            b'(' | b'[' => {
                stack.push(if byte == b'(' { b')' } else { b']' });
                index += 1;
            }
            // `->` is a function-type arrow, never a closing `>`.
            b'>' if index > 0 && bytes[index - 1] == b'-' => index += 1,
            b'>' | b')' | b']' => {
                if stack.pop() != Some(byte) {
                    return None;
                }
                index += 1;
            }
            _ if stack.is_empty() && text[index..].starts_with(word) => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// Split `text` at the first top-level occurrence of a multi-character
/// separator (outside `<>`, `()`, `[]`; `->` is never a bracket).
fn split_top_level_sep<'a>(text: &'a str, sep: &str) -> Option<(&'a str, &'a str)> {
    let index = top_level_word(text, sep)?;
    Some((&text[..index], &text[index + sep.len()..]))
}

/// Lexical helper: take a non-empty delimited identifier at the start of
/// `bytes`. Used by runtime class names (`10FixtureKit5Panel`).
fn parse_qualified_entity(qual: &str) -> Option<(String, Vec<String>, String)> {
    let parts = split_qualified(qual)?;
    if parts.is_empty() {
        return None;
    }
    let mut cleaned = Vec::with_capacity(parts.len());
    for part in &parts {
        cleaned.push(clean_component(part)?);
    }
    if cleaned.len() == 1 {
        return Some((String::new(), Vec::new(), cleaned.pop()?));
    }
    let module = cleaned.remove(0);
    if module.is_empty() {
        return None;
    }
    let name = cleaned.pop()?;
    Some((module, cleaned, name))
}

/// Split a qualified entity path at top-level `.`, allowing spaces and
/// operator punctuation inside components (for example `+ infix`). Bracket
/// groups stay inside their component.
fn split_qualified(text: &str) -> Option<Vec<String>> {
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut parts = Vec::new();
    let mut stack: Vec<char> = Vec::new();
    let mut start = 0usize;
    let mut previous: Option<char> = None;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' => stack.push('>'),
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            '>' if previous == Some('-') => {}
            '>' | ')' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
            }
            c if c.is_control() => return None,
            '.' if stack.is_empty() => {
                let part = text[start..index].trim();
                if part.is_empty() {
                    return None;
                }
                parts.push(part.to_owned());
                start = index + 1;
            }
            _ => {}
        }
        previous = Some(ch);
    }
    if !stack.is_empty() {
        return None;
    }
    let last = text[start..].trim();
    if last.is_empty() {
        return None;
    }
    parts.push(last.to_owned());
    Some(parts)
}

/// A readable component: private and local declaration names keep the
/// declared name, generic arguments are dropped, and long components are
/// rejected.
fn clean_component(component: &str) -> Option<String> {
    let component = component.trim();
    if component.is_empty() || component.len() > MAX_TEXT_BYTES {
        return None;
    }
    // A private or local context `(name in HASH)` / `(name #N)`, with any
    // generic arguments after the closing parenthesis (`(Box in HASH)<T>`),
    // is cleaned to `name` plus those arguments. Parentheses without a
    // context inside are kept whole (a tuple or function type).
    let owned;
    let base = if component.starts_with('(') {
        match matching_close(component, 0) {
            Some(close) => {
                let inner = &component[1..close];
                let tail = &component[close + 1..];
                if let Some((name, _)) = inner
                    .rsplit_once(" in ")
                    .or_else(|| inner.rsplit_once(" #"))
                {
                    let name = name.trim();
                    if name.is_empty() || name.contains(char::is_control) {
                        return None;
                    }
                    if tail.is_empty() {
                        name
                    } else {
                        owned = format!("{name}{tail}");
                        owned.as_str()
                    }
                } else {
                    component
                }
            }
            None => component,
        }
    } else {
        component
    };
    let (base, suffix) = match base.find('<') {
        Some(index) => {
            let generic = &base[index..];
            let close = generic.rfind('>')?;
            let tail = generic[close + 1..].trim();
            (&base[..index], tail)
        }
        None => (base, ""),
    };
    let base = base.trim();
    if base.is_empty() || base.len() > MAX_TEXT_BYTES || base.contains(char::is_control) {
        return None;
    }
    let mut clean = base.to_owned();
    if suffix == "?" {
        clean.push('?');
    }
    Some(clean)
}

/// Split a closure's own header, `[@Attr ...] (params) -> result`, into
/// owned `(params, " -> result")`. The attribute prefixes the demangler
/// prints (`@Sendable`, `@Swift.MainActor`) are not parameters.
fn split_closure_header(header: &str) -> Option<(String, String)> {
    let mut rest = header.trim();
    while rest.starts_with('@') {
        let end = rest.find(' ')?;
        rest = rest[end..].trim_start();
    }
    if !rest.starts_with('(') {
        return None;
    }
    let close = matching_close(rest, 0)?;
    let params = rest[1..close].to_owned();
    let tail = rest[close + 1..].trim();
    let tail = if let Some(result) = tail.strip_prefix("->") {
        format!(" -> {}", result.trim())
    } else if tail.is_empty() {
        String::new()
    } else {
        format!(" {tail}")
    };
    Some((params, tail))
}

/// Split parameter text at top-level commas, parse each as `label: Type`
/// or `Type`, and return the parameters and a normalized raw signature.
fn parse_parameters(params: &str, tail: &str) -> Option<(Vec<SwiftParameter>, String)> {
    let params = params.trim();
    if params.len() > MAX_TEXT_BYTES {
        return None;
    }
    let mut parameters = Vec::new();
    if !params.is_empty() {
        let items = split_arguments(params, ',')?;
        for item in items {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            let (label, ty) = split_parameter_label(item);
            if ty.is_empty() || ty.len() > MAX_TEXT_BYTES {
                return None;
            }
            parameters.push(SwiftParameter {
                label: label.map(str::to_owned),
                ty: strip_objc_module(ty.trim()),
            });
        }
    }
    let tail = normalized_tail(tail);
    let signature = format!("({}){}", normalized_param_types(&parameters), tail);
    Some((parameters, signature))
}

/// Split `label: Type` at the first top-level colon. A type that is only a
/// type keeps no label.
fn split_parameter_label(item: &str) -> (Option<&str>, &str) {
    if let Some(colon) = top_level_char(item, ':') {
        let label = item[..colon].trim();
        let ty = item[colon + 1..].trim();
        if !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '_') {
            // `_: Type` is an explicitly unlabeled parameter; the demangler
            // writes it this way when a later parameter has a label.
            return ((label != "_").then_some(label), ty);
        }
    }
    (None, item.trim())
}

fn top_level_char(text: &str, needle: char) -> Option<usize> {
    let mut stack: Vec<char> = Vec::new();
    let mut previous: Option<char> = None;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' => stack.push('>'),
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            '>' if previous == Some('-') => {}
            '>' | ')' | ']' => {
                stack.pop()?;
            }
            c if c == needle && stack.is_empty() => return Some(index),
            _ => {}
        }
        previous = Some(ch);
    }
    None
}

/// Split text at a top-level separator, preserving bracket groups.
fn split_arguments(text: &str, separator: char) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut stack: Vec<char> = Vec::new();
    let mut start = 0usize;
    let mut previous: Option<char> = None;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' => stack.push('>'),
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            '>' if previous == Some('-') => {}
            '>' | ')' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
            }
            c if c == separator && stack.is_empty() => {
                parts.push(&text[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
        previous = Some(ch);
    }
    if !stack.is_empty() {
        return None;
    }
    parts.push(&text[start..]);
    Some(parts)
}

fn normalized_param_types(parameters: &[SwiftParameter]) -> String {
    parameters
        .iter()
        .map(|parameter| parameter.ty.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse the text after a parameter list: the effect and throws clauses
/// (`async`, `throws`, `rethrows`) that precede the return arrow, the
/// result after it, and whether the function throws.
///
/// The demangler prints an effect clause only when present and always in
/// the order ` async throws -> Result`: a throwing function prints
/// `... throws -> ()`, an async one `... async -> Swift.Int`, an async
/// throwing one `... async throws -> Swift.Int`. A non-throwing function
/// has no clause at all (`... -> Swift.Bool`). The return arrow must be
/// top-level: arrows inside parenthesized parameter or result types
/// (`((Swift.Int) -> ())?`) belong to those types.
///
/// Returns the effect clause with its leading space and surrounding
/// spaces (`""`, `" throws"`, `" async"`, `" async throws"`), the result
/// text after the arrow (with `__C.` removed) when there is one, and
/// whether `throws` or `rethrows` appeared. A clause-like word that is not
/// in the demangler's order (`throws async -> T`) is kept verbatim in the
/// effect text and still counts as throwing.
fn parse_tail_clauses(tail: &str) -> (String, Option<String>, bool) {
    let tail = tail.trim();
    if let Some(arrow) = top_level_arrow(tail) {
        let before = tail[..arrow].trim();
        let after = tail[arrow + 2..].trim();
        // Only the words after the parameter list (the last top-level
        // `)`) are effect clauses; `throws` inside a closure parameter
        // type stays inside that type.
        let before = match before.rfind(')') {
            Some(close) => before[close + 1..].trim(),
            None => before,
        };
        let mut effect = String::new();
        let mut throws = false;
        for word in before.split_whitespace() {
            match word {
                "throws" | "rethrows" | "async" => {
                    if matches!(word, "throws" | "rethrows") {
                        throws = true;
                    }
                    effect.push(' ');
                    effect.push_str(word);
                }
                other => {
                    // An unknown effect word is kept verbatim; `throws` in
                    // it is not an effect clause.
                    effect.push(' ');
                    effect.push_str(other);
                }
            }
        }
        let result = strip_objc_module(after);
        let result = (!result.is_empty() && result.len() <= MAX_TEXT_BYTES).then_some(result);
        return (effect, result, throws);
    }
    (String::new(), None, false)
}

fn normalized_tail(tail: &str) -> String {
    let tail = tail.trim();
    if top_level_arrow(tail).is_some() {
        let (effect, result, _) = parse_tail_clauses(tail);
        format!("{effect} -> {}", result.unwrap_or_default())
    } else if let Some(rest) = tail.strip_prefix(':') {
        format!(" : {}", strip_objc_module(rest.trim()))
    } else if tail.is_empty() {
        String::new()
    } else {
        format!(" {tail}")
    }
}

fn top_level_arrow(tail: &str) -> Option<usize> {
    let bytes = tail.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        match bytes[index] {
            b'<' => stack.push(b'>'),
            b'(' | b'[' => stack.push(if bytes[index] == b'(' { b')' } else { b']' }),
            b'>' if index > 0 && bytes[index - 1] == b'-' => {}
            b'>' | b')' | b']' => {
                stack.pop()?;
            }
            b'-' if stack.is_empty() && bytes[index + 1] == b'>' => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

fn parse_result(tail: &str) -> Option<String> {
    let tail = tail.trim();
    if top_level_arrow(tail).is_some() {
        return parse_tail_clauses(tail).1;
    }
    if let Some(rest) = tail.strip_prefix(':') {
        let result = strip_objc_module(rest.trim());
        return (!result.is_empty() && result.len() <= MAX_TEXT_BYTES).then_some(result);
    }
    None
}

/// Whether a parsed Swift symbol's printed signature carries a `throws` or
/// `rethrows` effect clause before its return arrow
/// ([`SwiftSymbol::is_throwing`]).
pub fn signature_throws(signature: &str) -> bool {
    top_level_arrow(signature).is_some() && parse_tail_clauses(signature).2
}

fn label_signature(parameters: &[SwiftParameter]) -> String {
    if parameters.is_empty() {
        return "()".to_owned();
    }
    let labels: Vec<String> = parameters
        .iter()
        .map(|parameter| format!("{}:", parameter.label_text()))
        .collect();
    format!("({})", labels.join(""))
}

/// Strip a leading generic signature `<...>` from demangled metadata text
/// (`<A where A: Swift.Encodable> Swift.Array<A>` →
/// `Swift.Array<A>`). Text that does not start with a balanced `<...>` is
/// returned trimmed and unchanged.
fn strip_generic_signature_prefix(text: &str) -> &str {
    let trimmed = text.trim_start();
    if trimmed.starts_with('<')
        && let Some(close) = matching_close(trimmed, 0)
    {
        return trimmed[close + 1..].trim_start();
    }
    trimmed
}

/// Parse metadata and descriptor records that demangle to an English
/// sentence (`type metadata accessor for ...`, `nominal type descriptor for
/// ...`, `direct field offset for ...`, protocol witnesses, ...).
fn parse_metadata_text(text: &str) -> Option<SwiftSymbol> {
    let text = text.strip_prefix("static ").map(str::trim).unwrap_or(text);
    let text = text.strip_prefix("merged ").map(str::trim).unwrap_or(text);
    let text = text.strip_prefix("merged ").map(str::trim).unwrap_or(text);
    if let Some(rest) = text.strip_prefix("lazy cache variable for type metadata accessor for ") {
        let type_text = split_top_level_sep(rest, " : ").map_or(rest, |(head, _)| head);
        return metadata_symbol(type_text, "lazyTypeMetadata", SwiftNameKind::TypeDescriptor);
    }
    if let Some(field) = text
        .strip_prefix("direct field offset for ")
        .or_else(|| text.strip_prefix("indirect field offset for "))
    {
        return parse_field_offset(field);
    }
    const TYPES: &[(&str, &str, SwiftNameKind)] = &[
        (
            "type metadata accessor for ",
            "typeMetadata",
            SwiftNameKind::TypeMetadataAccessor,
        ),
        (
            "nominal type descriptor for ",
            "typeDescriptor",
            SwiftNameKind::TypeDescriptor,
        ),
        ("metaclass for ", "metaclass", SwiftNameKind::TypeDescriptor),
        (
            "full type metadata for ",
            "fullTypeMetadata",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "noncanonical specialized generic type metadata for ",
            "specializedTypeMetadata",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "class metadata base offset for ",
            "classMetadataBaseOffset",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "lazy cache variable for type metadata for ",
            "lazyTypeMetadata",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "demangling cache variable for type metadata for ",
            "lazyTypeMetadata",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "mangled name ref for type metadata for ",
            "lazyTypeMetadata",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "type metadata singleton initialization cache for ",
            "typeMetadataCache",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "method lookup function for ",
            "methodLookup",
            SwiftNameKind::Metadata,
        ),
        (
            "ObjC metadata update function for ",
            "objcMetadataUpdate",
            SwiftNameKind::Metadata,
        ),
        (
            "type metadata instantiation function for ",
            "typeMetadataInstantiation",
            SwiftNameKind::Metadata,
        ),
        (
            "type metadata instantiation cache for ",
            "typeMetadataInstantiationCache",
            SwiftNameKind::Metadata,
        ),
        (
            "generic type metadata pattern for ",
            "typeMetadataPattern",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "type metadata completion function for ",
            "typeMetadataCompletion",
            SwiftNameKind::Metadata,
        ),
        (
            "type metadata for ",
            "typeMetadata",
            SwiftNameKind::TypeDescriptor,
        ),
        (
            "property descriptor for ",
            "propertyDescriptor",
            SwiftNameKind::Metadata,
        ),
        (
            "protocol descriptor for ",
            "protocolDescriptor",
            SwiftNameKind::Metadata,
        ),
    ];
    for (prefix, tag, kind) in TYPES {
        if let Some(rest) = text.strip_prefix(prefix) {
            return metadata_symbol(rest, tag, *kind);
        }
    }
    if let Some(rest) = text.strip_prefix("lazy protocol witness table accessor for type ") {
        let type_text =
            split_top_level_sep(rest, " and conformance ").map_or(rest, |(head, _)| head);
        return metadata_symbol(
            type_text,
            "protocolWitnessTableAccessor",
            SwiftNameKind::Metadata,
        );
    }
    if let Some(rest) = text.strip_prefix("lazy protocol witness table cache variable for type ") {
        let type_text =
            split_top_level_sep(rest, " and conformance ").map_or(rest, |(head, _)| head);
        return metadata_symbol(
            type_text,
            "protocolWitnessTableCache",
            SwiftNameKind::Metadata,
        );
    }
    if let Some(rest) = text.strip_prefix("protocol witness table pattern for ") {
        let type_text =
            split_top_level_sep(rest, " in conformance ").map_or(rest, |(head, _)| head);
        return metadata_symbol(
            type_text,
            "protocolWitnessTablePattern",
            SwiftNameKind::Metadata,
        );
    }
    if let Some(rest) = text.strip_prefix("protocol witness table for ") {
        let type_text =
            split_top_level_sep(rest, " in conformance ").map_or(rest, |(head, _)| head);
        return metadata_symbol(type_text, "protocolWitnessTable", SwiftNameKind::Metadata);
    }
    if let Some(rest) = text
        .strip_prefix("protocol conformance descriptor for ")
        .or_else(|| text.strip_prefix("protocol conformance descriptor runtime record for "))
    {
        // A generic conformance opens with its signature
        // (`<A where A: Swift.Encodable> Swift.Array<A>` or
        // `< where A: Swift.Encodable, B: Swift.Encodable> Swift.Dictionary<A, B>`);
        // the signature is not part of the type path.
        let rest = strip_generic_signature_prefix(rest);
        let type_text = split_top_level_sep(rest, " : ").map_or(rest, |(head, _)| head);
        let mut symbol =
            metadata_symbol(type_text, "protocolConformance", SwiftNameKind::Metadata)?;
        if let Some((_, after)) = split_top_level_sep(rest, " : ") {
            let protocol = after.split(" in ").next().unwrap_or(after).trim();
            if !protocol.is_empty() {
                symbol.signature = format!("conformance {protocol}");
            }
        }
        return Some(symbol);
    }
    if let Some(rest) = text.strip_prefix("protocol witness for ") {
        return parse_protocol_witness_text(rest);
    }
    if let Some((kind_text, rest)) = text.split_once(" value witness for ") {
        // `getEnumTagSinglePayload value witness for X`: the operation name
        // in camelCase (`X.getEnumTagSinglePayload`), not a `ValueWitness`
        // suffix. A kind that is not a known value-witness operation keeps
        // the old `…ValueWitness` tag so nothing is dropped.
        let tag = value_witness_tag(kind_text.trim());
        return metadata_symbol(rest, &tag, SwiftNameKind::Metadata);
    }
    if let Some(rest) = text.strip_prefix("value witness table for ") {
        return metadata_symbol(rest, "valueWitnessTable", SwiftNameKind::Metadata);
    }
    None
}

/// Parse the text after `protocol witness for `:
/// `<Entity>[(types) -> result | : Type] in conformance <Type> : <Protocol>
/// in <Module>`.
///
/// The witness is named after the CONFORMING type and the witnessed member
/// (`CIContextOption.init`, `NSURLResourceKey.hashValue`,
/// `LaunchLayout.CodingKeys.hash`, `Hashable.==`): the requirement owner
/// (`Swift.Hashable`, `Swift.RawRepresentable`) is a protocol, not a type
/// with the witness. The module column of the conforming type is dropped
/// (as for [`symbol`] on ordinary entities) and accessor tags
/// (`getter`, `setter`, `modify`, ...) are removed. `__allocating_init`
/// and `allocating_init` are normalized to `init`; `static` keeps
/// `is_static`. The protocol requirement and conformance stay in `result`
/// (`<Type> : <Protocol> in <Module>`). No `.witness` suffix is added: the
/// readable path is the member it witnesses.
///
/// A conformance type that is a generic placeholder (`Swift.Array<A>`) is
/// not a concrete conforming type, so the requirement's own path is used.
/// Returns `None` when the conformance clause is missing or the entity is
/// malformed.
fn parse_protocol_witness_text(rest: &str) -> Option<SwiftSymbol> {
    let (entity, conformance) = split_top_level_sep(rest, " in conformance ")?;
    let entity = entity.trim();
    if entity.is_empty() || entity.len() > MAX_TEXT_BYTES {
        return None;
    }
    let is_static = entity.starts_with("static ");
    let entity = entity
        .strip_prefix("static ")
        .map(str::trim)
        .unwrap_or(entity);
    // A typed accessor (`hashValue.getter : Swift.Int`) has ` : ` before
    // the witness clause; a callable has a parameter list.
    let entity_core = split_top_level_sep(entity, " : ")
        .map_or(entity, |(head, _)| head)
        .trim();
    let qualified = match split_signature(entity_core) {
        Some((qual, _, _)) => qual.trim(),
        None => entity_core,
    };
    let parts = split_qualified(qualified)?;
    if parts.len() < 2 {
        return None;
    }
    let mut cleaned = Vec::with_capacity(parts.len());
    for part in &parts {
        cleaned.push(clean_component(part)?);
    }
    while cleaned.len() >= 2
        && matches!(
            cleaned.last().map(String::as_str),
            Some(
                "getter"
                    | "setter"
                    | "modify"
                    | "materializeForSet"
                    | "willset"
                    | "didset"
                    | "read"
                    | "unsafeMutableAddressor"
                    | "owningMutableAddressor"
                    | "nativeOwningMutableAddressor"
                    | "unsafeAddressor"
                    | "owningAddressor"
                    | "nativeOwningAddressor"
            )
        )
    {
        cleaned.pop();
    }
    if cleaned.len() < 2 {
        return None;
    }
    let raw_member = cleaned.last()?.clone();
    let member = normalize_member_name(&raw_member)?;
    let requirement_module = cleaned.first().cloned()?;
    let requirement_owner = cleaned[1..cleaned.len() - 1].join(".");
    // The conforming type is the `Type` of `<Type> : <Protocol> in <Module>`
    // before the top-level ` : `.
    let conformance = strip_objc_module(conformance.trim());
    let concrete = split_top_level_sep(&conformance, " : ").map(|(head, _)| head.trim());
    let conforming = concrete.and_then(|concrete| {
        let full = demangled_type_text(concrete)?;
        if type_text_has_generic_placeholder(&full) {
            return None;
        }
        let parts = split_qualified(&full)?;
        let mut cleaned = Vec::with_capacity(parts.len());
        for part in &parts {
            cleaned.push(clean_component(part)?);
        }
        if cleaned.is_empty() {
            return None;
        }
        if cleaned.len() == 1 {
            // A Clang-imported type (`__C.NSURLResourceKey`) has no module
            // column after `__C.` is stripped.
            return Some((String::new(), cleaned));
        }
        Some((cleaned[0].clone(), cleaned[1..].to_vec()))
    });
    let (module, context) = match conforming {
        Some((module, context)) => (module, context),
        None => (
            requirement_module,
            requirement_owner.split('.').map(str::to_owned).collect(),
        ),
    };
    let path = if context.is_empty() {
        member.clone()
    } else {
        format!("{}.{}", context.join("."), member)
    };
    let c_name = c_identifier(&path);
    Some(SwiftSymbol {
        kind: SwiftNameKind::Metadata,
        module,
        context,
        name: member.clone(),
        path: path.clone(),
        display: path,
        c_name,
        parameters: Vec::new(),
        result: Some(conformance),
        is_static,
        // The marker `witness` lets callers tell a metadata witness record
        // from other metadata code (`swift_source` callable detection,
        // `display_name`).
        signature: "witness".to_owned(),
    })
}

/// Normalize a member column: `__allocating_init` / `allocating_init` to
/// `init`; other identifiers unchanged. `None` for an empty or malformed
/// member.
fn normalize_member_name(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 200 || raw.contains(char::is_control) {
        return None;
    }
    if matches!(raw, "__allocating_init" | "allocating_init") {
        return Some("init".to_owned());
    }
    // An operator member is printed with its kind word (`== infix`,
    // `+ prefix`); the readable name is the operator alone.
    let raw = raw
        .strip_suffix(" infix")
        .or_else(|| raw.strip_suffix(" prefix"))
        .or_else(|| raw.strip_suffix(" postfix"))
        .unwrap_or(raw)
        .trim();
    if raw.is_empty() {
        return None;
    }
    Some(raw.to_owned())
}

/// Whether a demangled type text spells one of its generic arguments with
/// a single-letter generic parameter placeholder (`Swift.Array<A>`,
/// `Swift.Array<Swift.Array<A>>`): not a concrete conforming type.
fn type_text_has_generic_placeholder(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let start = index + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'>' && bytes[end] != b',' {
                end += 1;
            }
            let argument = &text[start..end];
            if argument.len() == 1
                && argument
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_uppercase())
            {
                return true;
            }
        }
        index += 1;
    }
    false
}

/// The tag of a `value witness for` operation (`getEnumTagSinglePayload`
/// → `getEnumTagSinglePayload`; an unknown kind keeps its PascalCase
/// `…ValueWitness` tag).
fn value_witness_tag(kind: &str) -> String {
    if kind.is_empty() || kind.len() > 64 {
        return format!("{}ValueWitness", pascal_words(kind));
    }
    let known = [
        "initializeBufferWithCopyOfBuffer",
        "destroy",
        "initializeWithCopy",
        "assignWithCopy",
        "initializeWithTake",
        "assignWithTake",
        "getEnumTagSinglePayload",
        "storeEnumTagSinglePayload",
        "getEnumTag",
        "destructiveProjectEnumData",
        "destructiveInjectEnumTag",
    ];
    if let Some(tag) = known.iter().find(|tag| **tag == kind) {
        return (*tag).to_owned();
    }
    format!("{}ValueWitness", pascal_words(kind))
}

fn pascal_words(text: &str) -> String {
    let mut out = String::new();
    let mut upper = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            if upper {
                out.extend(ch.to_uppercase());
                upper = false;
            } else {
                out.push(ch);
            }
        } else {
            upper = true;
        }
    }
    out
}

fn metadata_symbol(type_text: &str, tag: &str, kind: SwiftNameKind) -> Option<SwiftSymbol> {
    let type_text = type_text.trim();
    // ` : ` and ` in ` also occur inside a private-name context
    // `(CodingKeys in _HASH)`, so only a top-level separator ends the type.
    let type_text = split_top_level_sep(type_text, " : ")
        .map_or(type_text, |(head, _)| head)
        .trim();
    let type_text = split_top_level_sep(type_text, " in ")
        .map_or(type_text, |(head, _)| head)
        .trim();
    if type_text.is_empty() || type_text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let full = demangled_type_text(type_text)?;
    let parts = split_qualified(&full)?;
    let mut cleaned = Vec::new();
    for part in &parts {
        cleaned.push(clean_component(part)?);
    }
    let (module, context) = if cleaned.len() > 1 {
        (cleaned[0].clone(), cleaned[1..].to_vec())
    } else {
        (String::new(), cleaned.clone())
    };
    let path = if context.is_empty() {
        tag.to_owned()
    } else {
        format!("{}.{tag}", context.join("."))
    };
    let c_name = sanitized_name(&path);
    let display = if module.is_empty() {
        path.clone()
    } else {
        format!("{module}.{path}")
    };
    Some(SwiftSymbol {
        kind,
        module,
        context,
        name: tag.to_owned(),
        path: path.clone(),
        display,
        c_name,
        parameters: Vec::new(),
        result: Some(full),
        is_static: false,
        signature: String::new(),
    })
}

/// A stored property read from the demangled `direct field offset` symbol
/// of a Swift class (`direct field offset for FixtureApp.AppDelegate.panel
/// : FixtureApp.Panel`).
///
/// The owner is the nominal type that declares the property: its module,
/// its path without the module (`AppDelegate`, `Outer.Inner`), its
/// unqualified last component (`AppDelegate`), the C identifier the
/// decompiler prints for owner and property together
/// (`AppDelegate_panel`) and the property's type with `__C.` removed.
/// A field offset of a generic type keeps the type's generic arguments in
/// `type_path`; `generic` says so, and a use site cannot compare such an
/// owner by its short name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftFieldOffset {
    pub module: String,
    /// The owner type path with the `__C.` pseudo-module removed and file-
    /// private discriminators dropped: `FixtureApp.AppDelegate`,
    /// `FixtureApp.Box<T>`.
    pub type_path: String,
    /// The owner path without the module (`AppDelegate`, `Outer.Inner`).
    pub owner: String,
    /// The unqualified last component of the owner, generic arguments
    /// dropped: `AppDelegate`, `Box`.
    pub short_name: String,
    /// The owner is a generic type (`Box<Item>`): its unqualified name is
    /// not an identity.
    pub generic: bool,
    /// The stored property's name.
    pub field: String,
    /// The property type with `__C.` removed: `FixtureApp.Panel`,
    /// `NSImageView`, `Swift.Optional<Swift.Int>`, `() -> ()`.
    pub field_type: String,
    /// The field offset symbol's own readable identifier, owner and
    /// property with the decompiler's identifier rules (`AppDelegate_panel`).
    pub c_name: String,
}

/// A field offset from the identifier the decompiler printed for an offset
/// symbol: `direct_field_offset_for_Owner_property_in__HASH_Type`, the
/// identifier rules run over the demangled
/// `direct field offset for Module.Owner.property : Type` (ELFs and other
/// images that keep only the mapped spelling of the `vpWvd` data).
///
/// The identifier is lossy: `_` runs, the module boundary and the end of a
/// file-private discriminator all collapse. What can be read is the owner
/// run after the prefix (every component but the last before the
/// discriminator, or the whole run when there is none), the property name
/// just before the discriminator, and the printed type after its 32 hex
/// digits. The owner's exact type path is not recoverable from the identifier
/// alone, so a caller matches `owner_run` against the demangled owner of the
/// field offset symbols the image holds and only then uses the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftFieldOffsetDisplay {
    /// The printed identifier, which is the symbol's `c_name`.
    pub c_name: String,
    /// The identifier run of the owner: the C identifier part of the
    /// owner's type path, `Module` and the owner's components joined by `_`.
    pub owner_run: String,
    /// The unqualified owner: the last `_` component of `owner_run`.
    pub short_name: String,
    /// The property name.
    pub field: String,
    /// The printed type after the discriminator's hex hash, `_`-joined as
    /// `c_identifier` wrote it, without the hash.
    pub field_type: String,
}

impl SwiftFieldOffsetDisplay {
    /// Readable names for the extern declaration of the offset symbol:
    /// (type path with the module, C identifier of the field).
    ///
    /// The type path is everything in `owner_run` but the last `_`
    /// component, joined by `.`, which is lossy for nested names
    /// (`Outer_Inner` is either `Outer.Inner` or one type with an
    /// underscore); the C identifier is the full printed alias
    /// (`Module_Owner_field`), so two symbols never collide.
    pub fn declaration(&self) -> (String, String) {
        let module_path = self.owner_run.replace('_', ".");
        (module_path, self.c_name.clone())
    }
}

/// Read a printed field offset identifier (see [`SwiftFieldOffsetDisplay`]).
///
/// Returns `None` when the identifier is not one, when its discriminator is
/// not followed by a 32-digit hash, or when it carries no owner run.
pub fn field_offset_display(display: &str) -> Option<SwiftFieldOffsetDisplay> {
    const PREFIX: &str = "direct_field_offset_for_";
    if display.len() > MAX_DISPLAY_BYTES
        || display.is_empty()
        || display.starts_with(|c: char| c.is_ascii_digit())
        || !display
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let rest = display.strip_prefix(PREFIX)?;
    // Without a discriminator a public field prints the property last and
    // the type after it, and the two cannot be told apart from the
    // identifier alone: require the `_in__HASH` discriminator.
    let (before, tail_start) = split_discriminator(rest)?;
    let (owner_run, field) = before
        .rsplit_once('_')
        .filter(|(owner_run, field)| !owner_run.is_empty() && !field.is_empty())?;
    let short_name = owner_run.rsplit('_').next()?;
    if short_name.is_empty() || short_name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let tail = &rest[tail_start..];
    let digits = tail.bytes().take_while(u8::is_ascii_hexdigit).count();
    if digits != 32 {
        return None;
    }
    let field_type = tail[digits..].trim_start_matches('_').to_owned();
    if field_type
        .bytes()
        .any(|byte| !byte.is_ascii_alphanumeric() && byte != b'_')
    {
        return None;
    }
    Some(SwiftFieldOffsetDisplay {
        c_name: display.to_owned(),
        owner_run: owner_run.to_owned(),
        short_name: short_name.to_owned(),
        field: field.to_owned(),
        field_type,
    })
}

/// `rest` up to `_in_` plus a 32-hex-digit hash, and the index where the
/// hash begins. `_in__HASH` is how `(property in _HASH)` prints after the
/// identifier rules (`in` and the hash separated by one `_`).
fn split_discriminator(rest: &str) -> Option<(&str, usize)> {
    let bytes = rest.as_bytes();
    let mut search = 0usize;
    while let Some(found) = rest[search..].find("_in_") {
        let at = search + found;
        let mut after = at + 4;
        while bytes.get(after) == Some(&b'_') {
            after += 1;
        }
        let digits = rest[after..]
            .bytes()
            .take_while(u8::is_ascii_hexdigit)
            .count();
        if digits == 32
            && rest
                .as_bytes()
                .get(after + digits)
                .is_none_or(|byte| *byte == b'_' || byte.is_ascii_uppercase())
        {
            // The index of the first hash digit: the caller reads the 32
            // digits and the type after them.
            return Some((&rest[..at], after));
        }
        search = at + 1;
    }
    None
}

/// Parse a stored-property offset symbol (`...vpWvd`, demangling to
/// `direct field offset for Module.Owner.property : Module.Type`).
///
/// Returns `None` for non-Swift names, other kinds of Swift entity and
/// partially decoded names. The field type is normalised like any other
/// declared type: `__C.` removed, parameter labels of tuple or function
/// types dropped.
pub fn field_offset(raw_symbol: &str) -> Option<SwiftFieldOffset> {
    if raw_symbol.is_empty() || raw_symbol.len() > demangle_swift::MAX_SYMBOL_BYTES {
        return None;
    }
    let Demangled::Full(text) = demangle_swift::demangle(raw_symbol) else {
        return None;
    };
    let text = strip_unmangled_suffix(&text);
    let text = text.strip_prefix("static ").map(str::trim).unwrap_or(text);
    let field = text
        .strip_prefix("direct field offset for ")
        .or_else(|| text.strip_prefix("indirect field offset for "))?;
    let symbol = parse_field_offset(field)?;
    let declared = symbol.result?;
    let field_type = normalized_type(&declared)?;
    if field_type.is_empty() || field_type.len() > MAX_TEXT_BYTES {
        return None;
    }
    // The owner is every path component of the demangled entity but the
    // last, which names the property (`Module.Owner.field`). A component
    // written `(name in _HASH)` is cleaned to `name`; a generic component
    // `Name<Arguments>` keeps its arguments in `type_path` and gives
    // `Name` as its short name.
    let (entity, _) = field.split_once(" : ")?;
    let parts = split_qualified(entity.trim())?;
    let owner_parts = parts.get(1..parts.len().checked_sub(1)?)?;
    if owner_parts.is_empty() {
        return None;
    }
    let mut type_parts = Vec::with_capacity(owner_parts.len());
    let mut short_name = String::new();
    let mut generic = false;
    for part in owner_parts {
        let part = part.trim();
        let base = if let Some(inner) = part.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            inner.rsplit_once(" in ").map(|(name, _)| name.trim())?
        } else {
            part
        };
        let (name, arguments) = match base.find('<') {
            Some(open) => {
                let close = base.rfind('>')?;
                if close <= open {
                    return None;
                }
                (&base[..open], Some(&base[open..=close]))
            }
            None => (base, None),
        };
        let name = name.trim();
        if name.is_empty() || name.len() > MAX_TEXT_BYTES || name.contains(char::is_control) {
            return None;
        }
        match arguments {
            Some(arguments) if !arguments.contains(char::is_control) => {
                type_parts.push(format!("{name}{arguments}"));
                generic = true;
            }
            Some(_) => return None,
            None => type_parts.push(name.to_owned()),
        }
        short_name = name.to_owned();
    }
    let owner = type_parts.join(".");
    let type_path = strip_objc_module(&format!("{}.{owner}", parts[0]));
    if short_name.is_empty() || type_path.is_empty() || type_path.len() > MAX_TEXT_BYTES {
        return None;
    }
    Some(SwiftFieldOffset {
        module: parts[0].clone(),
        type_path,
        owner,
        short_name,
        generic,
        field: symbol.name,
        field_type,
        c_name: symbol.c_name,
    })
}

/// Read the stored property an identifier printed for a field offset
/// symbol names: `direct_field_offset_for_Owner_property_in__HASH_Type`,
/// the identifier rules run over the demangled
/// `direct field offset for Module.Owner.property : Type` (see
/// [`field_offset_display`]).
///
/// The printed identifier is lossy: its owner comes back as an `_`-joined
/// run (`Module_Owner`, or `Module_Outer_Inner` for a nested type) and the
/// module boundary is just another `_`. Given the module the identifier's
/// owner belongs to, `module` is stripped from the run and the remainder is
/// returned as `owner` (`Owner`, `Outer_Inner`); with `module` `None` the
/// run's first component is the module. `generic` is always false and
/// `short_name` is the run's last component: the identifier cannot tell a
/// generic owner or a dotted nested path from one type name, so a caller
/// that must not confuse generic instantiations compares the whole run
/// with [`Self::type_path`]'s owner spelling. `field_type` is the printed
/// type after the hash with the identifier rules undone (`.` for `_`), and
/// `c_name` is `<module>_<owner>_<field>`.
///
/// Returns `None` when the identifier is not a field offset display, is not
/// under `module`, or carries no owner.
pub fn field_offset_identifier(display: &str, module: Option<&str>) -> Option<SwiftFieldOffset> {
    let parsed = field_offset_display(display)?;
    let run = parsed.owner_run.as_str();
    let (module, owner) = match module {
        Some(module) => {
            if module.is_empty() || module.len() > MAX_TEXT_BYTES {
                return None;
            }
            let rest = run.strip_prefix(module)?.strip_prefix('_')?;
            (module.to_owned(), rest.to_owned())
        }
        None => {
            let (first, rest) = run.split_once('_')?;
            (first.to_owned(), rest.to_owned())
        }
    };
    if owner.is_empty()
        || parsed.field.is_empty()
        || parsed.field.len() + owner.len() + module.len() > 3 * MAX_TEXT_BYTES
    {
        return None;
    }
    let short_name = owner.rsplit('_').next()?.to_owned();
    if short_name.is_empty() || short_name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let field_type = parsed.field_type.trim_matches('_').replace('_', ".");
    Some(SwiftFieldOffset {
        type_path: format!("{module}.{owner}"),
        c_name: format!("{module}_{owner}_{}", parsed.field),
        module,
        owner,
        short_name,
        generic: false,
        field: parsed.field,
        field_type,
    })
}

/// Whether a printed field offset identifier names a stored property of the
/// type at `type_path` (`Module.Owner`, `Module.Outer.Inner`, a generic
/// owner's spelling as its raw `vpWvd` symbol demangles it, `Module.Box<T>`).
///
/// The printed identifier's owner run is compared with the type path's
/// components joined by `_`, module included. Both spellings are lossy
/// (`Outer_Inner` also reads as one type `Outer_Inner`), so this is a
/// positive match of the observed run, never a way to decode one; a generic
/// owner's path keeps its arguments, so a non-generic type's offset never
/// matches it.
///
/// Returns `None` when `display` is not a field offset identifier.
pub fn field_offset_identifier_matches_type(display: &str, type_path: &str) -> Option<bool> {
    let parsed = field_offset_display(display)?;
    let type_path = type_path
        .trim()
        .strip_prefix("__C.")
        .unwrap_or(type_path.trim());
    if type_path.is_empty() || type_path.len() > MAX_TEXT_BYTES {
        return Some(false);
    }
    Some(parsed.owner_run == type_path.replace('.', "_"))
}

/// A declared type as Swift symbols spell it elsewhere: `__C.` removed and
/// the parameter labels of function and tuple types dropped. Text that is
/// not a well-formed type gives `None`.
fn normalized_type(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return None;
    }
    let text = strip_objc_module(text);
    if !balanced_brackets(&text) {
        return None;
    }
    // Rewrite labels inside every parenthesised group, innermost brackets
    // kept as written otherwise.
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '(' {
            // Find the matching close.
            let mut depth = 0usize;
            let mut close = None;
            for (offset, &c) in chars[index..].iter().enumerate() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(index + offset);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let close = close?;
            let inner: String = chars[index + 1..close].iter().collect();
            if inner.trim().is_empty() {
                out.push_str("()");
            } else {
                let items = split_arguments(&inner, ',')?;
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    let (_, ty) = split_parameter_label(item.trim());
                    parts.push(normalized_type(ty)?);
                }
                out.push('(');
                out.push_str(&parts.join(", "));
                out.push(')');
            }
            index = close + 1;
            continue;
        }
        out.push(ch);
        index += 1;
    }
    (!out.is_empty()).then_some(out)
}

fn balanced_brackets(text: &str) -> bool {
    let mut stack: Vec<char> = Vec::new();
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        match ch {
            '<' => stack.push('>'),
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            '>' if previous == Some('-') => {}
            '>' | ')' | ']' => {
                if stack.pop() != Some(ch) {
                    return false;
                }
            }
            _ => {}
        }
        previous = Some(ch);
    }
    stack.is_empty()
}

fn parse_field_offset(text: &str) -> Option<SwiftSymbol> {
    let (entity, field_type) = text.split_once(" : ")?;
    let field_type = strip_objc_module(field_type.trim());
    if field_type.is_empty() || field_type.len() > MAX_TEXT_BYTES {
        return None;
    }
    let parts = split_qualified(entity.trim())?;
    if parts.len() < 2 || !is_module_name(&parts[0]) {
        return None;
    }
    let module = parts[0].clone();
    let mut cleaned = Vec::new();
    for part in &parts[1..] {
        cleaned.push(clean_component(part)?);
    }
    let name = cleaned.pop()?;
    let context = cleaned;
    let path = if context.is_empty() {
        name.clone()
    } else {
        format!("{}.{name}", context.join("."))
    };
    let c_name = sanitized_name(&path);
    Some(SwiftSymbol {
        kind: SwiftNameKind::FieldOffset,
        module,
        context,
        name,
        path: path.clone(),
        display: path,
        c_name,
        parameters: Vec::new(),
        result: Some(field_type.clone()),
        is_static: false,
        signature: format!(" : {field_type}"),
    })
}

fn class_symbol(meta: SwiftMetadata) -> SwiftSymbol {
    let (module, context) = split_type_path(&meta.type_path);
    let name = meta.short_name.clone();
    let path = if context.is_empty() {
        name.clone()
    } else {
        context.join(".")
    };
    let c_name = sanitized_name(&path);
    SwiftSymbol {
        kind: SwiftNameKind::Class,
        module,
        context,
        name,
        path,
        display: meta.type_path.clone(),
        c_name,
        parameters: Vec::new(),
        result: None,
        is_static: false,
        signature: String::new(),
    }
}

/// Parse a length-prefixed Swift entity path (`8Module5Class6member`),
/// including a private discriminator (`33_<hash>LL`), from a symbol that
/// decodes as an entity without its type, such as one-time initialization
/// functions (`...shared_WZ`).
fn swift_path_symbol(tail: &str, tag: &str, kind: SwiftNameKind) -> Option<SwiftSymbol> {
    let bytes = tail.as_bytes();
    let mut index = 0usize;
    let mut words = Vec::new();
    let mut names = Vec::new();
    while index < bytes.len() {
        // A private discriminator `33_<hash>LL` is skipped.
        if bytes[index..].starts_with(b"33_") {
            if let Some(end) = tail[index..].find("LL") {
                index += end + 2;
                continue;
            }
        }
        // A nominal kind marker (`C` class, `V` structure, `O` enum,
        // `P` protocol, `A` type alias) sits between context components.
        if matches!(bytes[index], b'C' | b'V' | b'O' | b'P' | b'A') {
            let next = bytes.get(index + 1).copied();
            // A decimal length (`6shared`, `13Panel`) follows a marker; a
            // short identifier (`9ciContext`) is only taken when two digits
            // start the remaining names (`<len><len><name>`).
            let follows_digits = next.is_some_and(|b| b.is_ascii_digit());
            let follows_short_len = next.is_some_and(|b| b.is_ascii_alphabetic())
                && bytes.get(index + 2).is_some_and(|b| b.is_ascii_digit());
            if follows_digits || (follows_short_len && next != Some(b'c')) || next.is_none() {
                index += 1;
                continue;
            }
        }
        let piece = parse_swift_identifier(tail, &mut index, &mut words)?;
        if !piece.is_empty() && !piece.contains(char::is_control) {
            names.push(piece);
        }
    }
    if names.len() < 2 {
        return None;
    }
    let module = names.remove(0);
    if !is_module_name(&module) {
        return None;
    }
    let name = names.pop()?;
    let context = names;
    let path = if context.is_empty() {
        format!("{name}.{tag}")
    } else {
        format!("{}.{name}.{tag}", context.join("."))
    };
    let entity = if context.is_empty() {
        format!("{module}.{name}")
    } else {
        format!("{module}.{}.{name}", context.join("."))
    };
    let display = format!("{entity}.{tag}");
    let c_name = tag_c_name(&c_identifier(&entity), tag);
    Some(SwiftSymbol {
        kind,
        module,
        context,
        name: format!("{name}.{tag}"),
        path,
        display,
        c_name,
        parameters: Vec::new(),
        result: None,
        is_static: false,
        signature: String::new(),
    })
}

/// A protocol witness thunk (`...TW`) whose requirement or conformance
/// contains a type the demangler cannot print (a bound generic conformance,
/// a specialized conformance) stays `Demangled::Partial`. Its raw mangling
/// still names the witnessed member and the conforming type.
///
/// The requirement part of a witness thunk (`...FTW`, `...gTW`, `...vMTW`)
/// is the entity mangling before the conformance suffix; it demangles alone
/// to `Module.Protocol.member(...)`. The conforming type is the type that
/// stands right before the conformance's protocol (`...AAMc`, `...Hc`), so
/// the longest prefix of the tail after the requirement that demangles to
/// one nominal type is taken. Both must decode: a symbol whose requirement
/// or conformance type does not decode returns `None` rather than guessing.
fn structured_witness_symbol(raw: &str) -> Option<SwiftSymbol> {
    let core = raw.strip_suffix("TW")?;
    if core.len() < 8 || core.len() > MAX_SYMBOL_BYTES {
        return None;
    }
    if !matches!(demangle_swift::demangle(raw), Demangled::Partial { .. }) {
        return None;
    }
    // The requirement ends at the last entity marker (`F`, `g`, `s`, `r`,
    // `M`, `V`) whose prefix demangles completely; the tail after it is
    // the conformance (`<Type> <Protocol> <Module>`).
    let bytes = core.as_bytes();
    let mut found = None;
    for end in (1..bytes.len()).rev() {
        if !matches!(bytes[end - 1], b'F' | b'g' | b's' | b'r' | b'M' | b'V') {
            continue;
        }
        let prefix = &core[..end];
        let tail = &core[end..];
        if tail.is_empty() {
            continue;
        }
        let Demangled::Full(text) = demangle_swift::demangle(prefix) else {
            continue;
        };
        if let Some(conforming) = witness_conforming_type(tail) {
            found = Some((strip_unmangled_suffix(&text).to_owned(), conforming));
            break;
        }
    }
    let (text, conforming) = found?;
    let (entity, _signature, _) = split_signature(&text)?;
    let parts = split_qualified(entity)?;
    if parts.len() < 2 {
        return None;
    }
    let mut cleaned = Vec::with_capacity(parts.len());
    for part in &parts {
        cleaned.push(clean_component(part)?);
    }
    let member = normalize_member_name(cleaned.last()?)?;
    let requirement_module = cleaned.first()?.clone();
    let requirement_owner = cleaned[1..cleaned.len() - 1].join(".");
    let (module, context) = conforming.unwrap_or((
        requirement_module,
        requirement_owner.split('.').map(str::to_owned).collect(),
    ));
    let path = if context.is_empty() {
        member.clone()
    } else {
        format!("{}.{}", context.join("."), member)
    };
    let c_name = c_identifier(&path);
    Some(SwiftSymbol {
        kind: SwiftNameKind::Metadata,
        module,
        context,
        name: member.clone(),
        path: path.clone(),
        display: path,
        c_name,
        parameters: Vec::new(),
        result: None,
        is_static: text.starts_with("static "),
        signature: "witness".to_owned(),
    })
}

/// The conforming type named by the conformance part of a witness thunk
/// (`<Type> <Protocol> <Module>`, raw). The longest leading type run that
/// demangles to one nominal type is taken; the protocol and module that
/// follow are not part of the type. Returns the module and context columns
/// (module column dropped) or `None` when no leading run is a concrete
/// nominal type (then the requirement's path is used).
fn witness_conforming_type(tail: &str) -> Option<Option<(String, Vec<String>)>> {
    let bytes = tail.as_bytes();
    for end in (1..=bytes.len()).rev() {
        let candidate = &tail[..end];
        let Demangled::Full(text) = demangle_swift::demangle(&format!("$s{candidate}")) else {
            continue;
        };
        let text = strip_unmangled_suffix(&text).trim();
        if text.is_empty() || text.len() > MAX_TEXT_BYTES {
            continue;
        }
        let Some(full) = demangled_type_text(text) else {
            continue;
        };
        let Some(parts) = split_qualified(&full) else {
            continue;
        };
        let mut cleaned = Vec::with_capacity(parts.len());
        let mut ok = true;
        for part in &parts {
            match clean_component(part) {
                Some(cleaned_part) => cleaned.push(cleaned_part),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || cleaned.is_empty() {
            continue;
        }
        if type_text_has_generic_placeholder(&full) {
            return Some(None);
        }
        if cleaned.len() == 1 {
            return Some(Some((String::new(), cleaned)));
        }
        return Some(Some((cleaned[0].clone(), cleaned[1..].to_vec())));
    }
    None
}

/// Readable fallback for partially demangled symbols whose base demangles
/// completely: thunk suffixes (`Tf4d_n`, `Tv_`, `Tu`, ...) and the
/// metadata records the demangler stops at (`MF`, `MR`, `Md`, `MXM`,
/// `MB`, `MXX`, `MK`, `WZ`, `Wz`). Returns `None` when no prefix decodes
/// fully to a name.
fn partial_symbol(raw: &str) -> Option<SwiftSymbol> {
    if let Some(symbol) = structured_witness_symbol(raw) {
        return Some(symbol);
    }
    // Thunk suffixes: demangle `raw[..position]`.
    for (marker, tag) in [
        ("Tf4", "specialized"),
        ("Tf", "specialized"),
        ("Tv", "outlined"),
        ("Tu", "asyncFunctionPointer"),
    ] {
        let mut search_end = raw.len();
        while let Some(position) = raw[..search_end].rfind(marker) {
            let suffix = &raw[position + marker.len()..];
            if is_suffix_tag(suffix) {
                let prefix = &raw[..position];
                if let Demangled::Full(text) = demangle_swift::demangle(prefix)
                    && let Some(mut symbol) = parse_function_text(strip_unmangled_suffix(&text))
                {
                    symbol.kind = SwiftNameKind::Thunk;
                    symbol.name = format!("{}.{tag}", symbol.name);
                    symbol.path = format!("{}.{tag}", symbol.path);
                    symbol.display = format!("{}.{tag}", symbol.display);
                    symbol.c_name = tag_c_name(&symbol.c_name, tag);
                    return Some(symbol);
                }
            }
            if position == 0 {
                break;
            }
            search_end = position;
        }
    }
    // Outlined type operations (`...WOc`, `...VWOhTm`): the demangler
    // stops at `WO`; the type prefix before it demangles completely.
    const OUTLINED: &[(&str, &str)] = &[
        ("WOc", "outlinedInitWithCopy"),
        ("WOb", "outlinedInitWithTake"),
        ("WOd", "outlinedAssignWithTake"),
        ("WOe", "outlinedConsume"),
        ("WOf", "outlinedAssignWithCopy"),
        ("WOh", "outlinedDestroy"),
        ("WOy", "outlinedCopy"),
    ];
    for &(marker, tag) in OUTLINED {
        if let Some(position) = raw.rfind(marker) {
            let suffix = &raw[position + marker.len()..];
            if suffix.is_empty() || suffix == "Tm" {
                let prefix = &raw[..position];
                if let Demangled::Full(text) = demangle_swift::demangle(prefix) {
                    let text = strip_unmangled_suffix(&text);
                    let Some(readable) = readable_outlined_type(text) else {
                        continue;
                    };
                    if readable.is_empty()
                        || readable.len() > MAX_TEXT_BYTES
                        || readable.contains(char::is_control)
                    {
                        continue;
                    }
                    let module = mangled_module(raw)
                        .or_else(|| leading_type_module(text))
                        .unwrap_or_default();
                    let path = format!("{readable}.{tag}");
                    let mut c_name = c_identifier(&path);
                    if suffix == "Tm" {
                        c_name = tag_c_name(&c_name, "merged");
                    }
                    return Some(SwiftSymbol {
                        kind: SwiftNameKind::Metadata,
                        module,
                        context: vec![readable],
                        name: tag.to_owned(),
                        path: path.clone(),
                        display: path,
                        c_name,
                        parameters: Vec::new(),
                        result: None,
                        is_static: false,
                        signature: String::new(),
                    });
                }
            }
        }
    }
    // Metadata suffixes the demangler does not decode. Only the final
    // suffix is removed; the prefix must demangle to a complete name.
    const METADATA: &[(&str, &str, SwiftNameKind)] = &[
        ("MF", "typeDescriptor", SwiftNameKind::TypeDescriptor),
        ("MR", "mangledTypeMetadata", SwiftNameKind::Metadata),
        ("Md", "typeMetadataCache", SwiftNameKind::Metadata),
        ("MXM", "moduleDescriptor", SwiftNameKind::Metadata),
        ("MB", "builtinDescriptor", SwiftNameKind::Metadata),
        ("MXX", "anonymousDescriptor", SwiftNameKind::Metadata),
        ("MK", "protocolConformanceCache", SwiftNameKind::Metadata),
        ("MA", "associatedTypeDescriptor", SwiftNameKind::Metadata),
        ("WZ", "onceInitializer", SwiftNameKind::Metadata),
        ("Wz", "onceToken", SwiftNameKind::Metadata),
        ("WO", "outlined", SwiftNameKind::Metadata),
        ("Wb", "baseWitnessTable", SwiftNameKind::Metadata),
        ("WT", "associatedTypeWitness", SwiftNameKind::Metadata),
    ];
    for (suffix, tag, kind) in METADATA {
        // One-time initialization symbols carry a bare member path
        // (`...shared_WZ`, `...otherFolderNames33_...LL_WZ`) that demangles
        // only when given a type. Scan the path directly.
        if matches!(*suffix, "WZ" | "Wz") {
            let marker = if *suffix == "WZ" { "_WZ" } else { "_Wz" };
            let mut bare = raw.strip_suffix(marker);
            if bare.is_none() {
                // A thunk over the initializer (`..._WZTv_`).
                let with_thunk = format!("{marker}Tv_");
                bare = raw.strip_suffix(&with_thunk);
            }
            if let Some(bare) = bare {
                let tail = bare
                    .strip_prefix("_$s")
                    .or_else(|| bare.strip_prefix("$s"))
                    .or_else(|| bare.strip_prefix("$S"))
                    .unwrap_or(bare);
                if let Some(mut symbol) = swift_path_symbol(tail, tag, *kind) {
                    if raw.ends_with("Tv_") {
                        symbol.kind = SwiftNameKind::Thunk;
                        symbol.name.push_str(".outlined");
                        symbol.path.push_str(".outlined");
                        symbol.display.push_str(".outlined");
                        symbol.c_name = tag_c_name(&symbol.c_name, "outlined");
                    }
                    return Some(symbol);
                }
            }
            continue;
        }
        let Some(prefix) = raw.strip_suffix(suffix) else {
            continue;
        };
        if prefix.is_empty() {
            continue;
        }
        let Demangled::Full(text) = demangle_swift::demangle(prefix) else {
            continue;
        };
        let text = strip_unmangled_suffix(&text);
        if let Some(mut symbol) = parse_function_text(text) {
            if !text.contains("()") && !symbol.path.contains('.') {
                // A bare type name (`FixtureApp.AppDelegate.MF`) is not a
                // callable: fall through to the type path branch below.
            } else {
                symbol.kind = *kind;
                symbol.name = format!("{}.{tag}", symbol.name);
                symbol.path = format!("{}.{tag}", symbol.path);
                symbol.display = format!("{}.{tag}", symbol.display);
                symbol.c_name = tag_c_name(&symbol.c_name, tag);
                return Some(symbol);
            }
        }
        if let Some(mut symbol) = parse_entity_text(text) {
            symbol.kind = *kind;
            symbol.name = format!("{}.{tag}", symbol.name);
            symbol.path = format!("{}.{tag}", symbol.path);
            symbol.display = format!("{}.{tag}", symbol.display);
            symbol.c_name = tag_c_name(&symbol.c_name, tag);
            return Some(symbol);
        }
        // A bare type path (`Module.Type`) or module name.
        let cleaned = strip_objc_module(text);
        let parts = split_qualified(&cleaned)?;
        if parts.is_empty() {
            continue;
        }
        let mut names = Vec::new();
        for part in &parts {
            names.push(clean_component(part)?);
        }
        if names.is_empty() {
            continue;
        }
        let module = names[0].clone();
        let context: Vec<String> = names[1..].to_vec();
        let path = if context.is_empty() {
            tag.to_string()
        } else {
            format!("{}.{tag}", context.join("."))
        };
        let symbol = SwiftSymbol {
            kind: *kind,
            module,
            context,
            name: (*tag).to_owned(),
            path: path.clone(),
            display: format!("{cleaned}.{tag}"),
            c_name: sanitized_name(&path),
            parameters: Vec::new(),
            result: Some(cleaned),
            is_static: false,
            signature: String::new(),
        };
        return Some(symbol);
    }
    None
}

fn is_suffix_tag(suffix: &str) -> bool {
    suffix.len() <= 64
        && suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && suffix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, '_' | 'n' | 'T'))
}

fn tag_c_name(base: &str, tag: &str) -> String {
    let room = MAX_NAME_BYTES.saturating_sub(tag.len() + 1);
    let mut stem = base.to_owned();
    if stem.len() > room {
        stem.truncate(room);
        while stem.ends_with('_') {
            stem.pop();
        }
    }
    c_identifier(&format!("{stem}_{tag}"))
}

/// Parse a Swift identifier at `index` (byte offset) supporting the
/// length-prefixed form and `0` word substitutions. Words come from every
/// identifier parsed before it.
fn parse_swift_identifier(
    text: &str,
    index: &mut usize,
    words: &mut Vec<String>,
) -> Option<String> {
    let mut out = Vec::new();
    parse_swift_identifier_raw(text, index, words, &mut out)?;
    String::from_utf8(out).ok()
}

fn parse_swift_identifier_raw(
    text: &str,
    index: &mut usize,
    words: &mut Vec<String>,
    out: &mut Vec<u8>,
) -> Option<()> {
    let bytes = text.as_bytes();
    let mut with_words = false;
    if bytes.get(*index) == Some(&b'0') {
        *index += 1;
        if bytes.get(*index) == Some(&b'0') {
            return None;
        }
        with_words = true;
    }
    loop {
        while with_words {
            let byte = *bytes.get(*index)?;
            if !byte.is_ascii_alphabetic() {
                break;
            }
            *index += 1;
            let word_index = if byte.is_ascii_lowercase() {
                (byte - b'a') as usize
            } else {
                with_words = false;
                (byte - b'A') as usize
            };
            let word = words.get(word_index)?;
            out.extend_from_slice(word.as_bytes());
        }
        if bytes.get(*index) == Some(&b'0') {
            *index += 1;
            break;
        }
        let start = *index;
        while bytes.get(*index).is_some_and(u8::is_ascii_digit) {
            *index += 1;
        }
        if *index == start {
            return None;
        }
        let count = text[start..*index].parse::<usize>().ok()?;
        if count == 0 || count > 256 || *index + count > bytes.len() {
            return None;
        }
        let slice = &bytes[*index..*index + count];
        let piece = std::str::from_utf8(slice).ok()?;
        out.extend_from_slice(slice);
        add_words(piece, words);
        *index += count;
        if !with_words {
            break;
        }
    }
    (!out.is_empty()).then_some(())
}

fn add_words(identifier: &str, words: &mut Vec<String>) {
    let bytes = identifier.as_bytes();
    let mut start: Option<usize> = None;
    for index in 0..=bytes.len() {
        let c = bytes.get(index).copied().unwrap_or(0);
        if let Some(begin) = start {
            let previous = bytes[index - 1];
            let end =
                c == b'_' || c == 0 || (!previous.is_ascii_uppercase() && c.is_ascii_uppercase());
            if end {
                if index - begin >= 2 && words.len() < 26 {
                    if let Ok(word) = std::str::from_utf8(&bytes[begin..index]) {
                        words.push(word.to_owned());
                    }
                }
                start = None;
            }
        }
        if start.is_none() && !c.is_ascii_digit() && c != b'_' && c != 0 {
            start = Some(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global_of(raw: &str) -> SwiftGlobal {
        global(raw).unwrap_or_else(|| panic!("{raw} should parse as a Swift global"))
    }

    fn metadata_of(raw: &str) -> SwiftMetadata {
        metadata_accessor(raw)
            .unwrap_or_else(|| panic!("{raw} should parse as a metadata accessor"))
    }

    #[test]
    fn objc_class_global_strips_module_and_type_from_c_name() {
        for raw in [
            "_$s10FixtureApp3appSo13NSApplicationCvp",
            "$s10FixtureApp3appSo13NSApplicationCvp",
            "_$S10FixtureApp3appSo13NSApplicationCvp",
            "$S10FixtureApp3appSo13NSApplicationCvp",
        ] {
            let global = global_of(raw);
            assert_eq!(global.module, "FixtureApp");
            assert_eq!(global.member, "app");
            assert_eq!(global.display_type, "NSApplication");
            assert_eq!(global.c_name, "FixtureApp_app");
            assert!(!global.c_name.contains("___"));
        }
    }

    #[test]
    fn swift_class_global_keeps_qualified_type() {
        let global = global_of("_$s10FixtureApp8delegateAA11AppDelegateCvp");
        assert_eq!(global.module, "FixtureApp");
        assert_eq!(global.member, "delegate");
        assert_eq!(global.display_type, "FixtureApp.AppDelegate");
        assert_eq!(global.c_name, "FixtureApp_delegate");
        // A Swift module named `__C` inside a generic type is not touched
        // unless it is the demangler's module marker.
        let optional = global_of("$s4main1xSiSgvp");
        assert_eq!(optional.module, "main");
        assert_eq!(optional.member, "x");
        assert_eq!(optional.display_type, "Swift.Optional<Swift.Int>");
        assert_eq!(optional.c_name, "main_x");
    }

    #[test]
    fn nested_static_and_accessor_globals_keep_member_path() {
        let nested = global_of("$s4main3FooV3barSivpZ");
        assert_eq!(nested.module, "main");
        assert_eq!(nested.member, "Foo.bar");
        assert_eq!(nested.display_type, "Swift.Int");
        assert_eq!(nested.c_name, "main_Foo_bar");

        let instance = global_of("$s4main3FooC4nameSSvp");
        assert_eq!(instance.member, "Foo.name");
        assert_eq!(instance.display_type, "Swift.String");
        assert_eq!(instance.c_name, "main_Foo_name");

        let getter = global_of("$s4main3FooC4nameSSvg");
        assert_eq!(getter.module, "main");
        assert_eq!(getter.member, "Foo.name.getter");
        assert_eq!(getter.display_type, "Swift.String");
        assert_eq!(getter.c_name, "main_Foo_name_getter");

        let optional_class = global_of("$s4main1xSiSgvp");
        assert_eq!(optional_class.member, "x");
    }

    #[test]
    fn global_types_keep_inner_colons_and_strip_objective_c_everywhere() {
        // `[Swift.Int : Swift.String]` has a second ` : ` inside the type.
        let dictionary = global_of("$s4main1xSDySiSSGvp");
        assert_eq!(dictionary.module, "main");
        assert_eq!(dictionary.member, "x");
        assert_eq!(
            dictionary.display_type,
            "Swift.Dictionary<Swift.Int, Swift.String>"
        );
        assert_eq!(dictionary.c_name, "main_x");
        // A type containing ` : ` keeps everything after the first
        // separator (exercised directly, since the demangler prints
        // dictionary sugar as a generic type above).
        let tuple = parse_global_text("main.x : [Swift.Int : Swift.String]").unwrap();
        assert_eq!(tuple.display_type, "[Swift.Int : Swift.String]");

        // The demangler's trailing note about bytes after the mangled name
        // is not part of the declared type.
        let suffix = global_of("$s4main1xSivp.1");
        assert_eq!(suffix.module, "main");
        assert_eq!(suffix.member, "x");
        assert_eq!(suffix.display_type, "Swift.Int");
        assert_eq!(suffix.c_name, "main_x");
        let suffix_metadata = metadata_of("$s4main3BoxCySiGMa.1");
        assert_eq!(suffix_metadata.type_path, "main.Box<Swift.Int>");

        let optional_class = global_of("$s10FixtureApp3appSo13NSApplicationCSgvp");
        assert_eq!(optional_class.display_type, "Swift.Optional<NSApplication>");
        assert_eq!(optional_class.c_name, "FixtureApp_app");

        let array = global_of("$s4main1xSaySo8NSObjectCGvp");
        assert_eq!(array.display_type, "Swift.Array<NSObject>");
        assert_eq!(array.c_name, "main_x");

        assert_eq!(
            strip_objc_module("__C.NSObject & __C.NSCopying"),
            "NSObject & NSCopying"
        );
        assert_eq!(strip_objc_module("My__C.Foo"), "My__C.Foo");
    }

    #[test]
    fn non_variables_and_non_swift_names_are_rejected() {
        for raw in [
            "",
            "_objc_msgSend",
            "_ZN3foo3barEv",
            // Function, not a variable.
            "$s4main5helloyyF",
            // Field offset descriptor contains ` : ` but is not a global.
            "$s4main3FooC3barSivpWvd",
            // Protocol conformance descriptor.
            "$s4main3FooVAA1PAAMc",
            // Module without an entity component.
            "$s4main",
            // Truncated mangling: partial, not full.
            "_$s10FixtureApp",
            "_$s10FixtureApp3appSo13NSApplicationC",
        ] {
            assert!(global(raw).is_none(), "{raw} must not parse as a global");
        }
        assert!(parse_global_text("FixtureApp.app").is_none());
        assert!(parse_global_text(" : Swift.Int").is_none());
        assert!(parse_global_text("FixtureApp.app : ").is_none());
        assert!(parse_global_text("FixtureApp.app : __C.").is_none());
    }

    #[test]
    fn metadata_accessor_parses_plain_nested_generic_and_objc_types() {
        let app = metadata_of("_$s10FixtureApp11AppDelegateCMa");
        assert_eq!(app.type_path, "FixtureApp.AppDelegate");
        assert_eq!(app.short_name, "AppDelegate");

        for raw in [
            "$s4main3FooCMa",
            "_$s4main3FooCMa",
            "$S4main3FooCMa",
            "_$S4main3FooCMa",
            "_T04main3FooCMa",
        ] {
            let meta = metadata_of(raw);
            assert_eq!(meta.type_path, "main.Foo");
            assert_eq!(meta.short_name, "Foo");
        }

        let nested = metadata_of("$s4main5OuterV5InnerVMa");
        assert_eq!(nested.type_path, "main.Outer.Inner");
        assert_eq!(nested.short_name, "Inner");

        let generic = metadata_of("$s4main3BoxCySiGMa");
        assert_eq!(generic.type_path, "main.Box<Swift.Int>");
        assert_eq!(generic.short_name, "Box<Swift.Int>");

        // A function type inside generic brackets has an `->` arrow: its
        // `>` is not the closing bracket of the argument list, so the
        // following `>` still closes the list.
        let function_arg = metadata_of("$s4main6HolderVyS2icGMa");
        assert_eq!(
            function_arg.type_path,
            "main.Holder<(Swift.Int) -> Swift.Int>"
        );
        assert_eq!(function_arg.short_name, "Holder<(Swift.Int) -> Swift.Int>");
        let nested_function_arg = metadata_of("$s4main6HolderVyS2icSgGMa");
        assert_eq!(
            nested_function_arg.type_path,
            "main.Holder<Swift.Optional<(Swift.Int) -> Swift.Int>>"
        );

        let objc = metadata_of("$sSo8NSObjectCMa");
        assert_eq!(objc.type_path, "NSObject");
        assert_eq!(objc.short_name, "NSObject");
    }

    #[test]
    fn non_accessor_metadata_and_malformed_symbols_are_rejected() {
        for raw in [
            "",
            "_objc_msgSend",
            "$s4main3FooCMn", // nominal type descriptor
            "$s4main3FooCMm", // metaclass
            "$s4main3FooVWV", // value witness table
            "$s4main3FooC3baryyF",
            "$s4main1xSiSgvp",
            "type_metadata_accessor_for_FixtureApp_AppDelegate",
            "_$s10FixtureApp",
            "Ma",
        ] {
            assert!(
                metadata_accessor(raw).is_none(),
                "{raw} must not parse as a metadata accessor"
            );
        }
    }

    #[test]
    fn display_names_parse_with_documented_heuristic() {
        assert_eq!(
            metadata_accessor_display("type_metadata_accessor_for_FixtureApp_AppDelegate"),
            Some(SwiftMetadata {
                type_path: "FixtureApp.AppDelegate".to_owned(),
                short_name: "AppDelegate".to_owned(),
            })
        );
        assert_eq!(
            metadata_accessor_display("type_metadata_accessor_for_AppDelegate"),
            Some(SwiftMetadata {
                type_path: "AppDelegate".to_owned(),
                short_name: "AppDelegate".to_owned(),
            })
        );
        assert_eq!(
            metadata_accessor_display("_type_metadata_accessor_for_FixtureApp_AppDelegate"),
            metadata_accessor_display("type_metadata_accessor_for_FixtureApp_AppDelegate")
        );
        assert_eq!(
            metadata_accessor_display("__type_metadata_accessor_for_AppDelegate"),
            metadata_accessor_display("type_metadata_accessor_for_AppDelegate")
        );
        assert_eq!(
            metadata_accessor_display("type_metadata_accessor_for_FixtureApp_Outer_Inner"),
            Some(SwiftMetadata {
                type_path: "FixtureApp.Outer.Inner".to_owned(),
                short_name: "Inner".to_owned(),
            })
        );
        // Dotted and demangled spellings are accepted unchanged.
        assert_eq!(
            metadata_accessor_display("type_metadata_accessor_for_FixtureApp.AppDelegate"),
            Some(SwiftMetadata {
                type_path: "FixtureApp.AppDelegate".to_owned(),
                short_name: "AppDelegate".to_owned(),
            })
        );
        assert_eq!(
            metadata_accessor_display("type metadata accessor for FixtureApp.AppDelegate"),
            Some(SwiftMetadata {
                type_path: "FixtureApp.AppDelegate".to_owned(),
                short_name: "AppDelegate".to_owned(),
            })
        );
    }

    #[test]
    fn display_names_handle_objc_and_generic_punctuation_honestly() {
        // The printed form of `type metadata accessor for __C.NSObject`.
        assert_eq!(
            metadata_accessor_display("type_metadata_accessor_for___C_NSObject"),
            Some(SwiftMetadata {
                type_path: "NSObject".to_owned(),
                short_name: "NSObject".to_owned(),
            })
        );
        // Generic brackets kept in the printed suffix: the module boundary
        // is still recovered and arguments are not split on their dots.
        assert_eq!(
            metadata_accessor_display(
                "type_metadata_accessor_for_FixtureApp.Holder<FixtureApp.Thing>"
            ),
            Some(SwiftMetadata {
                type_path: "FixtureApp.Holder<FixtureApp.Thing>".to_owned(),
                short_name: "Holder<FixtureApp.Thing>".to_owned(),
            })
        );
        assert_eq!(
            metadata_accessor_display(
                "type_metadata_accessor_for_FixtureApp_Holder<FixtureApp.Thing>"
            ),
            Some(SwiftMetadata {
                type_path: "FixtureApp.Holder<FixtureApp.Thing>".to_owned(),
                short_name: "Holder<FixtureApp.Thing>".to_owned(),
            })
        );
        // A generic display name sanitized without brackets is lossy; the
        // heuristic treats each segment as a nested component. Documented
        // limit of the printed form, not an error.
        assert_eq!(
            metadata_accessor_display(
                "type_metadata_accessor_for_FixtureApp_Holder_FixtureApp_Thing"
            ),
            Some(SwiftMetadata {
                type_path: "FixtureApp.Holder.FixtureApp.Thing".to_owned(),
                short_name: "Thing".to_owned(),
            })
        );
        // Lossy generic spelling inside brackets still keeps separators
        // inside the brackets intact.
        assert_eq!(
            metadata_accessor_display(
                "type_metadata_accessor_for_FixtureApp_Holder<My_Module.Thing>"
            ),
            Some(SwiftMetadata {
                type_path: "FixtureApp.Holder<My_Module.Thing>".to_owned(),
                short_name: "Holder<My_Module.Thing>".to_owned(),
            })
        );
    }

    #[test]
    fn display_names_reject_malformed_and_overlong_input() {
        for name in [
            "",
            "type_metadata_accessor_for_",
            "type_metadata_accessor_for_FixtureApp_Holder<",
            "type_metadata_accessor_for_FixtureApp_Holder>",
            "type_metadata_accessor_for_FixtureApp..X",
            "type_metadata_accessor_for_FixtureApp.",
            "type_metadata_accessor_for_FixtureApp Holder",
            "type_metadata_accessor_for_FixtureApp/App",
            "type_metadata_accessor_for___C_",
            "type_metadata_accessor_for_FixtureApp\0App",
            "_$s10FixtureApp11AppDelegateCMa",
            "other_prefix_FixtureApp_AppDelegate",
        ] {
            assert!(
                metadata_accessor_display(name).is_none(),
                "{name:?} must be rejected"
            );
        }
        assert!(metadata_accessor_display(&"A".repeat(1_025)).is_none());
        let overlong = format!(
            "type_metadata_accessor_for_{}",
            "A".repeat(MAX_DISPLAY_BYTES + 10)
        );
        assert!(metadata_accessor_display(&overlong).is_none());
        let overlong_type = format!("type metadata accessor for {}", "A".repeat(1_100));
        assert!(metadata_accessor_display(&overlong_type).is_none());
        let overlong_global = format!("$s4main1x{}vp", "S".repeat(5_000));
        assert!(global(&overlong_global).is_none());
        // Arbitrary bytes never panic.
        for junk in [
            "\u{feff}",
            "type_metadata_accessor_for_é<",
            ":::",
            "....",
            "<<<",
        ] {
            let _ = metadata_accessor_display(junk);
            let _ = global(junk);
            let _ = metadata_accessor(junk);
        }
    }

    #[test]
    fn display_round_trips_for_non_objc_paths() {
        for (raw, display) in [
            (
                "_$s10FixtureApp11AppDelegateCMa",
                "type_metadata_accessor_for_FixtureApp_AppDelegate",
            ),
            ("$s4main3FooCMa", "type_metadata_accessor_for_main_Foo"),
            (
                "$s4main5OuterV5InnerVMa",
                "type_metadata_accessor_for_main_Outer_Inner",
            ),
        ] {
            let meta = metadata_of(raw);
            assert_eq!(metadata_accessor_display_name(&meta), display);
            assert_eq!(metadata_accessor_display(display), Some(meta));
        }
        // For an imported Objective-C class the normalized path drops
        // `__C.`, and the helper names that normalized path.
        let objc = metadata_of("$sSo8NSObjectCMa");
        assert_eq!(
            metadata_accessor_display_name(&objc),
            "type_metadata_accessor_for_NSObject"
        );
    }

    fn symbol_of(raw: &str) -> SwiftSymbol {
        symbol(raw).unwrap_or_else(|| panic!("{raw} should parse as a Swift symbol"))
    }

    fn function_of(raw: &str) -> SwiftSymbol {
        function(raw).unwrap_or_else(|| panic!("{raw} should parse as a callable"))
    }

    #[test]
    fn functions_get_readable_names_without_module_or_private_hash() {
        let show = function_of("$s10FixtureApp0B8DelegateC9showPanelyyF");
        assert_eq!(show.kind, SwiftNameKind::Function);
        assert_eq!(show.module, "FixtureApp");
        assert_eq!(show.context, ["AppDelegate"]);
        assert_eq!(show.name, "showPanel");
        assert_eq!(show.path, "AppDelegate.showPanel");
        assert_eq!(show.display, "AppDelegate.showPanel()");
        assert_eq!(show.c_name, "AppDelegate_showPanel");

        let did_finish = function_of(
            "$s10FixtureApp0B8DelegateC29applicationDidFinishLaunchingyy10Foundation12NotificationVF",
        );
        assert_eq!(did_finish.path, "AppDelegate.applicationDidFinishLaunching");
        assert_eq!(
            did_finish.display,
            "AppDelegate.applicationDidFinishLaunching(_:)"
        );
        assert_eq!(
            did_finish.c_name,
            "AppDelegate_applicationDidFinishLaunching"
        );
        assert_eq!(did_finish.parameters.len(), 1);
        assert_eq!(did_finish.parameters[0].label_text(), "_");
        assert_eq!(did_finish.parameters[0].ty, "Foundation.Notification");
        assert_eq!(did_finish.result.as_deref(), Some("()"));

        let private =
            function_of("_$s10FixtureKit5PanelC5setup33_88D7C8DAE8F55D5612DFE01EBE762127LLyyF");
        assert_eq!(private.kind, SwiftNameKind::Function);
        assert_eq!(private.path, "Panel.setup");
        assert_eq!(private.display, "Panel.setup()");
        assert_eq!(private.c_name, "Panel_setup");
        assert!(!private.c_name.contains("88D7"));

        let top = function_of("$s10FixtureKit8topLevelyS2iF");
        assert_eq!(top.module, "FixtureKit");
        assert_eq!(top.context, Vec::<String>::new());
        assert_eq!(top.path, "topLevel");
        assert_eq!(top.display, "topLevel(_:)");
        assert_eq!(top.c_name, "topLevel");
        assert_eq!(top.parameters[0].ty, "Swift.Int");
        assert_eq!(top.result.as_deref(), Some("Swift.Int"));
    }

    #[test]
    fn labeled_parameters_and_nested_types_are_readable() {
        let compute = function_of("$s10FixtureKit5PanelC7compute1x1ySbSi_SitYaKF");
        assert_eq!(compute.path, "Panel.compute");
        assert_eq!(compute.display, "Panel.compute(x:y:)");
        assert_eq!(compute.c_name, "Panel_compute");
        assert_eq!(
            compute
                .parameters
                .iter()
                .map(|p| p.label_text())
                .collect::<Vec<_>>(),
            ["x", "y"]
        );
        assert_eq!(compute.result.as_deref(), Some("Swift.Bool"));
        assert!(compute.signature.contains("async throws -> Swift.Bool"));

        let nested = function_of("$s10FixtureKit5OuterC5InnerC4pingyyF");
        assert_eq!(nested.module, "FixtureKit");
        assert_eq!(nested.context, ["Outer", "Inner"]);
        assert_eq!(nested.path, "Outer.Inner.ping");
        assert_eq!(nested.display, "Outer.Inner.ping()");
        assert_eq!(nested.c_name, "Outer_Inner_ping");

        let generic = function_of("$s10FixtureKit11genericFuncyxxlF");
        assert_eq!(generic.path, "genericFunc");
        assert_eq!(generic.display, "genericFunc(_:)");
        assert_eq!(generic.c_name, "genericFunc");

        let make = function_of("$s10FixtureKit5PanelC4makeACyFZ");
        assert!(make.is_static);
        assert_eq!(make.display, "Panel.make()");
        assert_eq!(make.c_name, "Panel_make");
        assert_eq!(make.result.as_deref(), Some("FixtureKit.Panel"));

        // A rethrown or argument-less deinitializer has no parameter list.
        let deinit = function_of("$s10FixtureApp11AppDelegateCfD");
        assert_eq!(deinit.kind, SwiftNameKind::Deinitializer);
        assert_eq!(deinit.path, "AppDelegate.__deallocating_deinit");
        assert_eq!(deinit.c_name, "AppDelegate___deallocating_deinit");
    }

    #[test]
    fn initializers_and_accessors_are_readable() {
        for (raw, kind, path, display, c_name) in [
            (
                "$s10FixtureApp11AppDelegateCACycfc",
                SwiftNameKind::Initializer,
                "AppDelegate.init",
                "AppDelegate.init()",
                "AppDelegate_init",
            ),
            (
                "$s10FixtureApp11AppDelegateCACycfC",
                SwiftNameKind::Initializer,
                "AppDelegate.__allocating_init",
                "AppDelegate.__allocating_init()",
                "AppDelegate___allocating_init",
            ),
            (
                "$s10FixtureApp13PanelSettingsC5titleSSvg",
                SwiftNameKind::Accessor,
                "PanelSettings.title.getter",
                "FixtureApp.PanelSettings.title.getter",
                "FixtureApp_PanelSettings_title_getter",
            ),
            (
                "$s10FixtureApp13PanelSettingsC5titleSSvs",
                SwiftNameKind::Accessor,
                "PanelSettings.title.setter",
                "FixtureApp.PanelSettings.title.setter",
                "FixtureApp_PanelSettings_title_setter",
            ),
        ] {
            let symbol = symbol_of(raw);
            assert_eq!(symbol.kind, kind, "{raw}");
            assert_eq!(symbol.path, path, "{raw}");
            assert_eq!(symbol.display, display, "{raw}");
            assert_eq!(symbol.c_name, c_name, "{raw}");
        }
        let private =
            symbol_of("$s10FixtureKit5PanelC6hidden33_88D7C8DAE8F55D5612DFE01EBE762127LLSbvg");
        assert_eq!(private.kind, SwiftNameKind::Accessor);
        assert_eq!(private.path, "Panel.hidden.getter");
        assert_eq!(private.c_name, "FixtureKit_Panel_hidden_getter");
        assert_eq!(private.result.as_deref(), Some("Swift.Bool"));
    }

    #[test]
    fn objc_thunks_and_closures_keep_readable_names() {
        let thunk = function_of(
            "$s10FixtureApp0B8DelegateC29applicationDidFinishLaunchingyy10Foundation12NotificationVFTo",
        );
        assert_eq!(thunk.kind, SwiftNameKind::Thunk);
        assert_eq!(thunk.path, "AppDelegate.applicationDidFinishLaunching");
        assert_eq!(
            thunk.display,
            "AppDelegate.applicationDidFinishLaunching(_:)"
        );
        assert_eq!(thunk.c_name, "AppDelegate_applicationDidFinishLaunching");

        let dispatch = function_of("$s10FixtureApp0B8DelegateC9showPanelyyFTj");
        assert_eq!(dispatch.kind, SwiftNameKind::Thunk);
        assert_eq!(dispatch.path, "AppDelegate.showPanel");
        assert_eq!(dispatch.c_name, "AppDelegate_showPanel");

        let descriptor = function_of("$s10FixtureApp0B8DelegateC9showPanelyyFTq");
        assert_eq!(descriptor.kind, SwiftNameKind::Thunk);
        assert_eq!(descriptor.path, "AppDelegate.showPanel.methodDescriptor");
        assert_eq!(descriptor.c_name, "AppDelegate_showPanel_methodDescriptor");

        let closure = function_of("$s10FixtureKit5PanelC11withClosureyyFS2icfU_");
        assert_eq!(closure.kind, SwiftNameKind::Closure);
        assert_eq!(closure.path, "Panel.withClosure.closure1");
        assert_eq!(closure.display, "Panel.withClosure.closure1(_:)");
        assert_eq!(closure.c_name, "Panel_withClosure_closure1");
        assert_eq!(closure.parameters[0].ty, "Swift.Int");
        assert_eq!(closure.result.as_deref(), Some("Swift.Int"));

        let forwarder = function_of("$s10FixtureApp0B8DelegateC9showPanelyyFyycfU_TA");
        assert_eq!(forwarder.kind, SwiftNameKind::Thunk);
        assert_eq!(forwarder.path, "AppDelegate.showPanel.closure1.forwarder");
        assert_eq!(forwarder.c_name, "AppDelegate_showPanel_closure1_forwarder");

        let private_closure = function_of(
            "$s10FixtureKit5PanelC5setup33_88D7C8DAE8F55D5612DFE01EBE762127LLyyFyycfU_",
        );
        assert_eq!(private_closure.path, "Panel.setup.closure1");
        assert_eq!(private_closure.c_name, "Panel_setup_closure1");
        assert!(!private_closure.c_name.contains("88D7"));
    }

    #[test]
    fn metadata_descriptors_and_field_offsets_are_readable() {
        let accessor = symbol_of("_$s10FixtureApp11AppDelegateCMa");
        assert_eq!(accessor.kind, SwiftNameKind::TypeMetadataAccessor);
        assert_eq!(accessor.path, "AppDelegate.typeMetadata");
        assert_eq!(accessor.display, "FixtureApp.AppDelegate.typeMetadata");
        assert_eq!(accessor.c_name, "AppDelegate_typeMetadata");

        let descriptor = symbol_of("$s10FixtureApp11AppDelegateCMn");
        assert_eq!(descriptor.kind, SwiftNameKind::TypeDescriptor);
        assert_eq!(descriptor.path, "AppDelegate.typeDescriptor");
        assert_eq!(descriptor.c_name, "AppDelegate_typeDescriptor");

        let full = symbol_of("$s10FixtureApp11AppDelegateCMf");
        assert_eq!(full.path, "AppDelegate.fullTypeMetadata");
        assert_eq!(full.c_name, "AppDelegate_fullTypeMetadata");

        let field = symbol_of("$s10FixtureApp13PanelSettingsC5titleSSvpWvd");
        assert_eq!(field.kind, SwiftNameKind::FieldOffset);
        assert_eq!(field.path, "PanelSettings.title");
        assert_eq!(field.c_name, "PanelSettings_title");
        assert_eq!(field.result.as_deref(), Some("Swift.String"));

        let private_field =
            symbol_of("$s10FixtureKit5PanelC6hidden33_88D7C8DAE8F55D5612DFE01EBE762127LLSbvpWvd");
        assert_eq!(private_field.kind, SwiftNameKind::FieldOffset);
        assert_eq!(private_field.path, "Panel.hidden");
        assert_eq!(private_field.c_name, "Panel_hidden");

        let witness = symbol_of("$s10FixtureKit5PanelCAA5ThingA2aDP02doD0yyFTW");
        assert_eq!(witness.kind, SwiftNameKind::Metadata);
        assert_eq!(witness.path, "Panel.doThing");
        assert_eq!(witness.c_name, "Panel_doThing");
        assert_eq!(witness.signature, "witness");

        let conformance = symbol_of("$s10FixtureKit5PanelCAA5ThingAAMc");
        assert_eq!(conformance.kind, SwiftNameKind::Metadata);
        assert_eq!(conformance.path, "Panel.protocolConformance");
    }

    #[test]
    fn objc_methods_and_runtime_classes_are_readable() {
        let method = symbol_of("-[NSApplication setDelegate:]");
        assert_eq!(method.kind, SwiftNameKind::ObjCMethod);
        assert_eq!(method.module, "");
        assert_eq!(method.context, ["NSApplication"]);
        assert_eq!(method.path, "NSApplication.setDelegate");
        assert_eq!(method.display, "NSApplication.setDelegate(_:)");
        assert_eq!(method.c_name, "NSApplication_setDelegate");

        let multi = symbol_of("-[NSApplication application:openFile:]");
        assert_eq!(multi.path, "NSApplication.application");
        assert_eq!(multi.display, "NSApplication.application(_:openFile:)");
        assert_eq!(multi.c_name, "NSApplication_application");

        let swift_class_method = symbol_of("-[_TtC10FixtureKit5Panel show:]");
        assert_eq!(swift_class_method.module, "FixtureKit");
        assert_eq!(swift_class_method.context, ["Panel"]);
        assert_eq!(swift_class_method.c_name, "Panel_show");

        let plain = symbol_of("-[FixtureKit.Panel show:]");
        assert_eq!(plain.c_name, "Panel_show");

        let class_meta = runtime_class("_TtC10FixtureKit5Panel").unwrap();
        assert_eq!(class_meta.type_path, "FixtureKit.Panel");
        assert_eq!(class_meta.short_name, "Panel");

        let nested = runtime_class("_TtCC10FixtureKit5Outer5Inner").unwrap();
        assert_eq!(nested.type_path, "FixtureKit.Outer.Inner");
        assert_eq!(nested.short_name, "Inner");

        let nested_struct = runtime_class("_TtCV10FixtureKit4Host6Nested").unwrap();
        assert_eq!(nested_struct.type_path, "FixtureKit.Host.Nested");

        let swift_object = runtime_class("_TtCs12_SwiftObject").unwrap();
        assert_eq!(swift_object.type_path, "Swift._SwiftObject");

        let word_sub = runtime_class("_TtC10FixtureApp0A8Delegate").unwrap();
        assert_eq!(word_sub.type_path, "FixtureApp.FixtureDelegate");

        let class_symbol = symbol_of("_TtC10FixtureKit5Panel");
        assert_eq!(class_symbol.kind, SwiftNameKind::Class);
        assert_eq!(class_symbol.c_name, "Panel");
        assert_eq!(class_symbol.display, "FixtureKit.Panel");

        for bad in [
            "",
            "_TtC",
            "_TtC10FixtureKit",
            "_TtC10FixtureKit5PanelExtra",
            "_TtC999999999999999999999x",
            "_TtC10FixtureKit0",
            "_TtC10FixtureKit0AA",
            "not a class",
        ] {
            assert!(runtime_class(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn partially_demangled_thunks_and_metadata_fall_back_readably() {
        let specialized = function_of("$s10FixtureApp5PanelC6actionyyFTf4d_n");
        assert_eq!(specialized.kind, SwiftNameKind::Thunk);
        assert_eq!(specialized.path, "Panel.action.specialized");
        assert_eq!(specialized.c_name, "Panel_action_specialized");

        let outlined = function_of("$s10FixtureApp5PanelC6actionyyFTv_");
        assert_eq!(outlined.kind, SwiftNameKind::Thunk);
        assert_eq!(outlined.path, "Panel.action.outlined");

        let once = symbol_of("$s10FixtureApp5PanelC6shared_WZ");
        assert_eq!(once.kind, SwiftNameKind::Metadata);
        assert_eq!(once.path, "Panel.shared.onceInitializer");

        // A partial symbol with no complete base yields no readable name.
        assert!(symbol("$s10FixtureApp5PanelC6actionyyFTfxyz").is_none());
    }

    #[test]
    fn callable_display_names_leave_globals_and_metadata_to_their_owners() {
        assert_eq!(
            function_display_name("_$s10FixtureApp11AppDelegateC9showPanelyyF").as_deref(),
            Some("AppDelegate_showPanel")
        );
        assert_eq!(
            function_display_name("_$s10FixtureApp11AppDelegateC9showPanelyyFTo").as_deref(),
            Some("AppDelegate_showPanel")
        );
        assert_eq!(
            function_display_name(
                "_$s10FixtureApp11AppDelegateC29applicationDidFinishLaunchingyy10Foundation12NotificationVF"
            )
            .as_deref(),
            Some("AppDelegate_applicationDidFinishLaunching")
        );
        assert_eq!(
            function_display_name(
                "_$s10FixtureApp11AppDelegateC10setupPanel33_8F894069762BC6FBD1D30195D5A57553LLyyF"
            )
            .as_deref(),
            Some("AppDelegate_setupPanel")
        );
        assert_eq!(
            function_display_name(
                "_$s10FixtureApp11AppDelegateC10setupPanel33_8F894069762BC6FBD1D30195D5A57553LLyyFyycfU_"
            )
            .as_deref(),
            Some("AppDelegate_setupPanel_closure1")
        );
        assert_eq!(
            function_display_name("_$s10FixtureApp11AppDelegateCACycfc").as_deref(),
            Some("AppDelegate_init")
        );
        assert_eq!(
            function_display_name("_$s10FixtureApp11AppDelegateCfD").as_deref(),
            Some("AppDelegate___deallocating_deinit")
        );
        // Globals, metadata, field offsets and Objective-C method names
        // are not callable display names.
        for raw in [
            "_$s10FixtureApp3appSo13NSApplicationCvp",
            "_$s10FixtureApp11AppDelegateCMa",
            "_$s10FixtureApp11AppDelegateCMn",
            "_$s10FixtureApp11AppDelegateC5panel33_8F894069762BC6FBD1D30195D5A57553LLAA0A5PanelCvpWvd",
            "-[NSApplication setDelegate:]",
            "_TtC10FixtureApp11AppDelegate",
            "_objc_msgSend",
            "",
        ] {
            assert!(function_display_name(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn printed_function_names_and_forwarders_parse() {
        assert!(is_swift_symbol("_$s10FixtureApp11AppDelegateCMa"));
        assert!(is_swift_symbol("$S10FixtureApp11AppDelegateCMa"));
        assert!(!is_swift_symbol("_ZN3foo3barEv"));
        assert!(!is_swift_symbol("_sSlsE9dropFirsty11SubSequenceQzSiF"));

        let printed = parse_function_name("FixtureApp.AppDelegate.showPanel() -> ()")
            .expect("printed function");
        assert_eq!(printed.path, "AppDelegate.showPanel");
        assert_eq!(printed.c_name, "AppDelegate_showPanel");
        let accessor = parse_function_name("FixtureApp.PanelSettings.title.getter : Swift.String")
            .expect("printed accessor");
        assert_eq!(accessor.kind, SwiftNameKind::Accessor);
        assert_eq!(accessor.path, "PanelSettings.title.getter");
        let objc = parse_function_name("-[NSApplication setDelegate:]").expect("objc method");
        assert_eq!(objc.c_name, "NSApplication_setDelegate");
        assert!(parse_function_name("not a function").is_none());
        assert!(parse_function_name("").is_none());
        assert!(parse_function_name("FixtureApp.app : __C.NSApplication").is_none());

        let forwarder = forwarder_display(
            "partial apply forwarder for closure #1 () -> () in              FixtureApp.AppDelegate.(setupPanel in _HASH)() -> ()",
        )
        .expect("forwarder display");
        assert_eq!(forwarder, "AppDelegate_setupPanel_closure1_forwarder");
        let parsed_forwarder = forwarder_display("AppDelegate.setupPanel.closure1.forwarder()")
            .expect("parsed forwarder");
        assert_eq!(
            parsed_forwarder,
            "AppDelegate_setupPanel_closure1_forwarder"
        );
        assert!(forwarder_display("FixtureApp.AppDelegate.showPanel() -> ()").is_none());
    }

    #[test]
    fn record_display_names_and_field_offset_displays_are_readable() {
        assert_eq!(
            record_display_name("_$s10FixtureApp11AppDelegateCMa").as_deref(),
            Some("FixtureApp_AppDelegate_typeMetadata")
        );
        assert_eq!(
            record_display_name(
                "_$s10FixtureApp11AppDelegateC10setupPanel33_8F894069762BC6FBD1D30195D5A57553LLyyFyycfU_TA"
            )
            .as_deref(),
            Some("AppDelegate_setupPanel_closure1_forwarder")
        );
        assert_eq!(
            record_display_name("_$s10FixtureApp11AppDelegateC9showPanelyyF"),
            None
        );

        let field =
            field_offset("_$s4Zeta6WidgetC5panelAA13PanelSettingsCvpWvd").expect("field offset");
        assert_eq!(field.module, "Zeta");
        assert_eq!(field.type_path, "Zeta.Widget");
        assert_eq!(field.owner, "Widget");
        assert_eq!(field.short_name, "Widget");
        assert!(!field.generic);
        assert_eq!(field.field, "panel");
        assert_eq!(field.field_type, "Zeta.PanelSettings");
        assert_eq!(field.c_name, "Widget_panel");

        let private = field_offset(
            "_$s4Zeta6WidgetC5panel33_0123456789ABCDEF0123456789ABCDEFLLAA13PanelSettingsCvpWvd",
        )
        .expect("private field offset");
        assert_eq!(private.type_path, "Zeta.Widget");
        assert_eq!(private.field, "panel");
        assert_eq!(private.c_name, "Widget_panel");

        let layers = field_offset("_$s4Zeta5View2C6layersSo7CALayerCSgvpWvd").expect("layer");
        assert_eq!(layers.field_type, "Swift.Optional<CALayer>");

        assert!(field_offset("_$s4Zeta6WidgetCMa").is_none());
        assert!(field_offset("_ZN3foo3barEv").is_none());
        assert!(field_offset("").is_none());

        let display = field_offset_display(
            "direct_field_offset_for_Zeta_Widget_panel_in__0123456789ABCDEF0123456789ABCDEF_Zeta_PanelSettings",
        )
        .expect("printed field offset");
        assert_eq!(display.owner_run, "Zeta_Widget");
        assert_eq!(display.short_name, "Widget");
        assert_eq!(display.field, "panel");
        assert_eq!(display.field_type, "Zeta_PanelSettings");
        assert_eq!(
            display.declaration(),
            ("Zeta.Widget".into(), display.c_name.clone())
        );
        assert!(
            field_offset_display("direct_field_offset_for_Zeta_Widget_panel_Zeta_PanelSettings")
                .is_none()
        );
        assert!(field_offset_display("Widget_panel").is_none());
    }

    #[test]
    fn closure_parameters_and_throwing_tails_parse() {
        // Synthetic symbols accepted by the system `swift-demangle`
        // (FixtureApp.FixtureScanner, FixtureApp.LaunchLayout).
        let scan =
            function_of("_$s10FixtureApp0A7ScannerC8scanApps10completionyySayAA0B4ItemVGXE_tF");
        assert_eq!(scan.kind, SwiftNameKind::Function);
        assert_eq!(scan.module, "FixtureApp");
        assert_eq!(scan.context, ["FixtureScanner"]);
        assert_eq!(scan.name, "scanApps");
        assert_eq!(scan.path, "FixtureScanner.scanApps");
        assert_eq!(scan.display, "FixtureScanner.scanApps(completion:)");
        assert_eq!(scan.c_name, "FixtureScanner_scanApps");
        assert_eq!(scan.parameters.len(), 1);
        assert_eq!(scan.parameters[0].label.as_deref(), Some("completion"));
        assert_eq!(
            scan.parameters[0].ty,
            "(Swift.Array<FixtureApp.AppItem>) -> ()"
        );
        assert_eq!(scan.result.as_deref(), Some("()"));
        assert_eq!(
            scan.signature,
            "((Swift.Array<FixtureApp.AppItem>) -> ()) -> ()"
        );
        assert!(!scan.is_throwing());
        assert_eq!(scan.effect_clause(), "");

        // An optional closure type and nested function types keep their
        // commas and arrows inside brackets.
        let optional =
            function_of("_$s10FixtureApp0A7ScannerC7scanOpt10completionyySayAA0B4ItemVGcSg_tF");
        assert_eq!(optional.parameters.len(), 1);
        assert_eq!(optional.parameters[0].label.as_deref(), Some("completion"));
        assert_eq!(
            optional.parameters[0].ty,
            "Swift.Optional<(Swift.Array<FixtureApp.AppItem>) -> ()>"
        );
        let opt_nested = function_of("_$s10FixtureApp0A7ScannerC9optNested10completionyySicSg_tF");
        assert_eq!(
            opt_nested.parameters[0].label.as_deref(),
            Some("completion")
        );
        assert_eq!(
            opt_nested.parameters[0].ty,
            "Swift.Optional<(Swift.Int) -> ()>"
        );
        assert!(!opt_nested.is_throwing());
        let nested = function_of("_$s10FixtureApp0A7ScannerC6nested7handleryySS_SbSiXEtXE_tF");
        assert_eq!(nested.parameters.len(), 1);
        assert_eq!(nested.parameters[0].label.as_deref(), Some("handler"));
        assert_eq!(
            nested.parameters[0].ty,
            "(Swift.String, (Swift.Int) -> Swift.Bool) -> ()"
        );
        assert_eq!(nested.result.as_deref(), Some("()"));

        // A closure result that is optional keeps its `?`, and a function
        // whose own result is optional keeps the `?` after the arrow.
        let opt_ret =
            function_of("_$s10FixtureApp0A7ScannerC6optRet10completionyAA0B4ItemVSgSayAGGXE_tF");
        assert_eq!(opt_ret.parameters[0].label.as_deref(), Some("completion"));
        assert_eq!(
            opt_ret.parameters[0].ty,
            "(Swift.Array<FixtureApp.AppItem>) -> Swift.Optional<FixtureApp.AppItem>"
        );
        let opt_ret2 =
            function_of("_$s10FixtureApp0A7ScannerC7optRet210completionyAA0B4ItemVSgSgSayAGGXE_tF");
        assert_eq!(
            opt_ret2.parameters[0].ty,
            "(Swift.Array<FixtureApp.AppItem>) -> Swift.Optional<Swift.Optional<FixtureApp.AppItem>>"
        );
        assert_eq!(opt_ret2.result.as_deref(), Some("()"));

        // A closure parameter's own `throws` stays inside the parameter
        // type; only the function's own clause makes it throwing.
        let throwing_closure =
            function_of("_$s10FixtureApp0A7ScannerC15throwingClosure10completionySbSiKXE_tKF");
        assert_eq!(throwing_closure.parameters.len(), 1);
        assert_eq!(
            throwing_closure.parameters[0].ty,
            "(Swift.Int) throws -> Swift.Bool"
        );
        assert!(throwing_closure.is_throwing());
        assert_eq!(throwing_closure.effect_clause(), "throws");
        assert_eq!(
            throwing_closure.signature,
            "((Swift.Int) throws -> Swift.Bool) throws -> ()"
        );
        let throwing = function_of("_$s10FixtureApp0A7ScannerC8throwing7handleryySiKXE_tKF");
        assert_eq!(throwing.parameters[0].label.as_deref(), Some("handler"));
        assert_eq!(throwing.parameters[0].ty, "(Swift.Int) throws -> ()");
        assert!(throwing.is_throwing());
        assert_eq!(throwing.result.as_deref(), Some("()"));
        assert_eq!(
            throwing.signature,
            "((Swift.Int) throws -> ()) throws -> ()"
        );
        // A `@Sendable` closure attribute and `async` inside a parameter.
        let with_async =
            function_of("_$s10FixtureApp0A7ScannerC9withAsync10completionyySiYaYbXE_tF");
        assert_eq!(
            with_async.parameters[0].label.as_deref(),
            Some("completion")
        );
        assert_eq!(
            with_async.parameters[0].ty,
            "@Sendable (Swift.Int) async -> ()"
        );
        assert!(!with_async.is_throwing());
        assert_eq!(with_async.effect_clause(), "");
        // Several closure parameters, inout and variadic parameters.
        let two = function_of("_$s10FixtureApp0A7ScannerC3two1a1byySiXE_ySSXEtF");
        assert_eq!(two.parameters.len(), 2);
        assert_eq!(two.parameters[0].label.as_deref(), Some("a"));
        assert_eq!(two.parameters[0].ty, "(Swift.Int) -> ()");
        assert_eq!(two.parameters[1].label.as_deref(), Some("b"));
        assert_eq!(two.parameters[1].ty, "(Swift.String) -> ()");
        let mixed = function_of("_$s10FixtureApp0A7ScannerC5plain1x1y1zSbSi_S2iXEySi_SStXEtF");
        assert_eq!(mixed.parameters.len(), 3);
        assert_eq!(mixed.parameters[0].ty, "Swift.Int");
        assert_eq!(mixed.parameters[1].label.as_deref(), Some("y"));
        assert_eq!(mixed.parameters[1].ty, "(Swift.Int) -> Swift.Int");
        assert_eq!(mixed.parameters[2].label.as_deref(), Some("z"));
        assert_eq!(mixed.parameters[2].ty, "(Swift.Int, Swift.String) -> ()");
        assert_eq!(mixed.result.as_deref(), Some("Swift.Bool"));
        let inout_arg = function_of(
            "_$s10FixtureApp0A7ScannerC8inoutArg4item10completionyAA0B4ItemVz_yAHzXEtF",
        );
        assert_eq!(inout_arg.parameters.len(), 2);
        assert_eq!(inout_arg.parameters[0].ty, "inout FixtureApp.AppItem");
        assert_eq!(
            inout_arg.parameters[1].ty,
            "(inout FixtureApp.AppItem) -> ()"
        );
        let variadic = function_of("_$s10FixtureApp0A7ScannerC8variadic5itemsyAA0B4ItemVd_tF");
        assert_eq!(variadic.parameters[0].label.as_deref(), Some("items"));
        assert_eq!(variadic.parameters[0].ty, "FixtureApp.AppItem...");

        // Throwing methods keep the owner path and the ` throws` clause.
        let encode = function_of("_$s10FixtureApp12LaunchLayoutV6encode2toys7Encoder_p_tKF");
        assert_eq!(encode.module, "FixtureApp");
        assert_eq!(encode.context, ["LaunchLayout"]);
        assert_eq!(encode.path, "LaunchLayout.encode");
        assert_eq!(encode.display, "LaunchLayout.encode(to:)");
        assert_eq!(encode.parameters.len(), 1);
        assert_eq!(encode.parameters[0].label.as_deref(), Some("to"));
        assert_eq!(encode.parameters[0].ty, "Swift.Encoder");
        assert_eq!(encode.result.as_deref(), Some("()"));
        assert!(encode.is_throwing());
        assert_eq!(encode.effect_clause(), "throws");
        assert_eq!(encode.signature, "(Swift.Encoder) throws -> ()");
        let throws_only = function_of("_$s10FixtureApp0A7ScannerC10throwsOnlySiyKF");
        assert!(throws_only.is_throwing());
        assert_eq!(throws_only.signature, "() throws -> Swift.Int");
        assert_eq!(throws_only.result.as_deref(), Some("Swift.Int"));
        let async_throws = function_of("_$s10FixtureApp0A7ScannerC11asyncThrowsSiyYaKF");
        assert!(async_throws.is_throwing());
        assert_eq!(async_throws.effect_clause(), "async throws");
        assert_eq!(async_throws.signature, "() async throws -> Swift.Int");
        // An async function pointer is not a callable.
        assert!(
            function("_$s10FixtureApp0A7ScannerC11asyncThrowsSiyYaKFTu")
                .is_none_or(|symbol| symbol.kind != SwiftNameKind::Function)
        );

        // Printed (already demangled) texts parse the same way.
        let printed = parse_function_name(
            "FixtureApp.FixtureScanner.scanApps(completion: ([FixtureApp.AppItem]) -> ()) -> ()",
        )
        .expect("printed closure parameter");
        assert_eq!(printed.path, "FixtureScanner.scanApps");
        assert_eq!(printed.parameters.len(), 1);
        assert_eq!(printed.parameters[0].label.as_deref(), Some("completion"));
        assert_eq!(printed.parameters[0].ty, "([FixtureApp.AppItem]) -> ()");
        assert!(!printed.is_throwing());
        let printed_throwing =
            parse_function_name("FixtureApp.LaunchLayout.encode(to: Swift.Encoder) throws -> ()")
                .expect("printed throwing method");
        assert_eq!(printed_throwing.path, "LaunchLayout.encode");
        assert!(printed_throwing.is_throwing());
        assert_eq!(printed_throwing.signature, "(Swift.Encoder) throws -> ()");
        let printed_async = parse_function_name(
            "FixtureApp.FixtureScanner.asyncThrows() async throws -> Swift.Int",
        )
        .expect("printed async throwing method");
        assert!(printed_async.is_throwing());
        assert_eq!(printed_async.effect_clause(), "async throws");
        assert_eq!(printed_async.signature, "() async throws -> Swift.Int");

        // The `throws` check reads only the top-level clause: a word inside
        // a closure's own signature is not the function's effect.
        assert!(signature_throws("() throws -> ()"));
        assert!(signature_throws("(Swift.Int) async throws -> Swift.Int"));
        assert!(signature_throws("() rethrows -> ()"));
        assert!(!signature_throws("((Swift.Int) throws -> ()) -> ()"));
        assert!(!signature_throws("() -> ((Swift.Int) throws -> ())?"));
        assert!(!signature_throws("() -> NoThrows"));
        assert!(!signature_throws("throws"));
        assert!(!signature_throws(""));
        assert!(!signature_throws(" : Swift.Int"));
        // A misplaced clause is kept verbatim and still counts.
        let (effect, result, throws) = parse_tail_clauses("throws async -> Swift.Int");
        assert_eq!(effect, " throws async");
        assert_eq!(result.as_deref(), Some("Swift.Int"));
        assert!(throws);

        // Malformed inputs stay rejected: unbalanced brackets, a closure
        // parameter without its arrow, empty parameter text.
        for bad in [
            "FixtureApp.FixtureScanner.scanApps(completion: ([FixtureApp.AppItem]) -> ()",
            "FixtureApp.FixtureScanner.scanApps(completion: ) -> ()",
            "FixtureApp.FixtureScanner.scanApps(completion: ([FixtureApp.AppItem]) -> (<) -> ()",
        ] {
            assert!(parse_function_name(bad).is_none(), "{bad}");
        }
        // A balanced parenthesised type without an arrow is a type, not a
        // malformed signature: the parser keeps it as one parameter.
        assert!(
            parse_function_name(
                "FixtureApp.FixtureScanner.scanApps(completion: ([FixtureApp.AppItem])) -> ()"
            )
            .is_some()
        );
        // A labelled closure type has a colon outside the brackets; the
        // label splitter keeps it inside the type, never as a label.
        let labelled = parse_function_name(
            "FixtureApp.FixtureScanner.run(item: (FixtureApp.AppItem, (Swift.Int) -> ())?: Swift.Bool) -> ()",
        )
        .expect("labelled tuple closure type");
        assert_eq!(labelled.parameters.len(), 1);
        assert_eq!(labelled.parameters[0].label.as_deref(), Some("item"));
        // The top-level `: Swift.Bool` is the return type, not part of
        // the parameter type.
        assert_eq!(
            labelled.parameters[0].ty,
            "(FixtureApp.AppItem, (Swift.Int) -> ())?: Swift.Bool"
        );
        for bad_raw in ["", "_objc_msgSend", "$s10FixtureApp0A7ScannerC8scanApps"] {
            assert!(function(bad_raw).is_none(), "{bad_raw}");
        }
    }

    #[test]
    fn witnesses_value_witnesses_closures_and_display_names_are_readable() {
        // Synthetic symbols compiled with the system Swift toolchain
        // (FixtureApp) and checked with `swift-demangle`.

        // Protocol witness of an initializer: the conforming type, not the
        // protocol requirement, and `init`, not `__allocating_init`.
        let init_witness = symbol_of("$s10FixtureApp0A4HashVSHAASH9hashValueSivgTW");
        assert_eq!(init_witness.kind, SwiftNameKind::Metadata);
        assert_eq!(init_witness.module, "FixtureApp");
        assert_eq!(init_witness.context, ["FixtureHash"]);
        assert_eq!(init_witness.name, "hashValue");
        assert_eq!(init_witness.path, "FixtureHash.hashValue");
        assert_eq!(init_witness.c_name, "FixtureHash_hashValue");
        assert!(!init_witness.is_static);
        assert_eq!(
            display_name("$s10FixtureApp0A4HashVSHAASH9hashValueSivgTW").as_deref(),
            Some("FixtureHash.hashValue")
        );

        // `protocol witness for Swift.RawRepresentable.__allocating_init(...)
        // in conformance __C.CIContextOption : ...` (synthetic text, the
        // Clang-imported type is named by `__C.`).
        let init_text = "protocol witness for Swift.RawRepresentable.__allocating_init(rawValue: A.RawValue) -> A? in conformance __C.CIContextOption : Swift.RawRepresentable in __C_Synthesized";
        let init = parse_function_name(init_text);
        // `protocol witness for` is a metadata record, not a callable.
        assert!(init.is_none());
        let init = parse_symbol_text(init_text).expect("protocol witness init");
        assert_eq!(init.kind, SwiftNameKind::Metadata);
        assert_eq!(init.path, "CIContextOption.init");
        assert_eq!(init.display, "CIContextOption.init");
        assert_eq!(init.c_name, "CIContextOption_init");
        assert!(!init.display.contains("__allocating_init"));
        assert!(!init.display.contains("RawValue"));

        // `protocol witness for Swift.Hashable.hash(into: ...) in conformance
        // __C.NSURLResourceKey : ...` (synthetic Clang-imported type).
        let hash_text = "protocol witness for Swift.Hashable.hash(into: inout Swift.Hasher) -> () in conformance __C.NSURLResourceKey : Swift.Hashable in __C_Synthesized";
        let hash = parse_symbol_text(hash_text).expect("protocol witness hash");
        assert_eq!(hash.path, "NSURLResourceKey.hash");
        assert_eq!(hash.c_name, "NSURLResourceKey_hash");
        // A getter witness: no `.getter`, no `.witness`.
        let getter_text = "protocol witness for Swift.Hashable.hashValue.getter : Swift.Int in conformance __C.NSURLResourceKey : Swift.Hashable in __C_Synthesized";
        let getter = parse_symbol_text(getter_text).expect("protocol witness getter");
        assert_eq!(getter.path, "NSURLResourceKey.hashValue");
        assert_eq!(getter.c_name, "NSURLResourceKey_hashValue");
        assert!(!getter.path.contains("getter"));
        assert!(!getter.path.contains("witness"));
        // A static operator witness keeps `static` and the member.
        let eq_text = "protocol witness for static Swift.Equatable.== infix(A, A) -> Swift.Bool in conformance FixtureApp.FixtureHash : Swift.Equatable in FixtureApp";
        let eq = parse_symbol_text(eq_text).expect("protocol witness ==");
        assert_eq!(eq.path, "FixtureHash.==");
        assert!(eq.is_static);
        assert_eq!(eq.display, "FixtureHash.==");
        // A file-private nested conforming type.
        let hash = "95627A31878B922D2620B3600AE7BB34";
        let nested_text = format!(
            "protocol witness for Swift.Hashable.hash(into: inout Swift.Hasher) -> () in conformance FixtureApp.LaunchLayout.(CodingKeys in {hash}) : Swift.Hashable in FixtureApp"
        );
        let nested = parse_symbol_text(&nested_text).expect("nested protocol witness");
        assert_eq!(nested.module, "FixtureApp");
        assert_eq!(nested.context, ["LaunchLayout", "CodingKeys"]);
        assert_eq!(nested.path, "LaunchLayout.CodingKeys.hash");
        assert_eq!(nested.c_name, "LaunchLayout_CodingKeys_hash");
        assert!(!nested.display.contains(hash));
        // A generic placeholder conformance type is not a conforming type:
        // the protocol requirement's path is used instead.
        let generic_text = "protocol witness for Swift.Hashable.hash(into: inout Swift.Hasher) -> () in conformance Swift.Array<A> : Swift.Hashable in Swift";
        let generic = parse_symbol_text(generic_text).expect("generic placeholder witness");
        assert_eq!(generic.path, "Hashable.hash");
        // A protocol witness with no conformance clause is rejected.
        assert!(
            parse_symbol_text(
                "protocol witness for Swift.Hashable.hash(into: inout Swift.Hasher) -> ()"
            )
            .is_none()
        );
        // The raw witness-thunk mangling (`...TW`) names the conforming type
        // (`FixtureHash`) and its member.
        let raw = symbol_of("$s10FixtureApp0A4HashVSHAASH4hash4intoys6HasherVz_tFTW");
        assert_eq!(raw.kind, SwiftNameKind::Metadata);
        assert_eq!(raw.path, "FixtureHash.hash");
        assert_eq!(raw.c_name, "FixtureHash_hash");
        assert_eq!(raw.signature, "witness");
        let static_raw = symbol_of("$s10FixtureApp0A4HashVSQAASQ2eeoiySbx_xtFZTW");
        assert_eq!(static_raw.path, "FixtureHash.==");
        assert!(static_raw.is_static);

        // Value witnesses: lowercase operation, no `ValueWitness` suffix,
        // module and `__C.` dropped, private context dropped.
        let value = symbol_of("$s10FixtureApp0A3BoxVwet");
        assert_eq!(value.kind, SwiftNameKind::Metadata);
        assert_eq!(value.module, "FixtureApp");
        assert_eq!(value.context, ["FixtureBox"]);
        assert_eq!(value.name, "getEnumTagSinglePayload");
        assert_eq!(value.path, "FixtureBox.getEnumTagSinglePayload");
        assert_eq!(value.c_name, "FixtureBox_getEnumTagSinglePayload");
        assert_eq!(
            display_name("$s10FixtureApp0A3BoxVwet").as_deref(),
            Some("FixtureBox.getEnumTagSinglePayload")
        );
        let store = symbol_of("$s10FixtureApp0A3BoxVwst");
        assert_eq!(store.path, "FixtureBox.storeEnumTagSinglePayload");
        assert_eq!(
            display_name("$s10FixtureApp0A3BoxVwst").as_deref(),
            Some("FixtureBox.storeEnumTagSinglePayload")
        );
        let cg = parse_symbol_text("getEnumTagSinglePayload value witness for __C.CGPoint")
            .expect("Clang value witness");
        assert_eq!(cg.module, "");
        assert_eq!(cg.path, "CGPoint.getEnumTagSinglePayload");
        assert_eq!(cg.c_name, "CGPoint_getEnumTagSinglePayload");
        let private_value = parse_symbol_text(&format!(
            "getEnumTagSinglePayload value witness for FixtureApp.LaunchLayout.(CodingKeys in {hash})"
        ))
        .expect("private value witness");
        assert_eq!(private_value.context, ["LaunchLayout", "CodingKeys"]);
        assert_eq!(
            private_value.path,
            "LaunchLayout.CodingKeys.getEnumTagSinglePayload"
        );
        assert_eq!(
            private_value.c_name,
            "LaunchLayout_CodingKeys_getEnumTagSinglePayload"
        );
        assert!(!private_value.display.contains(hash));
        // An unknown value-witness kind keeps its old tag rather than
        // inventing an operation name.
        let unknown = parse_symbol_text("frobnicate value witness for FixtureApp.FixtureBox")
            .expect("unknown value witness");
        assert_eq!(unknown.name, "FrobnicateValueWitness");

        // File-private contexts in function paths and display are removed;
        // the discriminator never appears in the readable name.
        let private_fn = parse_symbol_text(&format!(
            "FixtureApp.LaunchContainerView.(setupViews in {hash})() -> ()"
        ))
        .expect("private method");
        assert_eq!(private_fn.module, "FixtureApp");
        assert_eq!(private_fn.context, ["LaunchContainerView"]);
        assert_eq!(private_fn.name, "setupViews");
        assert_eq!(private_fn.path, "LaunchContainerView.setupViews");
        assert_eq!(private_fn.display, "LaunchContainerView.setupViews()");
        assert_eq!(private_fn.c_name, "LaunchContainerView_setupViews");
        assert!(!private_fn.c_name.contains(hash));
        assert!(!private_fn.display.contains(hash));
        let private_objc = parse_symbol_text(&format!(
            "@objc FixtureApp.LaunchContainerView.(handleDotClick in {hash}) (__C.NSButton) -> ()"
        ))
        .expect("private @objc method");
        assert_eq!(private_objc.path, "LaunchContainerView.handleDotClick");
        assert_eq!(private_objc.c_name, "LaunchContainerView_handleDotClick");
        assert_eq!(private_objc.parameters[0].ty, "NSButton");

        // Closures and partial apply forwarders: the parent keeps its
        // readable path; nested closures chain `closure1.closure2`.
        let closure_text = format!(
            "closure #1 () -> () in FixtureApp.LaunchContainerView.(setupViews in {hash})() -> ()"
        );
        let closure = parse_symbol_text(&closure_text).expect("closure");
        assert_eq!(closure.kind, SwiftNameKind::Closure);
        assert_eq!(closure.module, "FixtureApp");
        assert_eq!(closure.context, ["LaunchContainerView", "setupViews"]);
        assert_eq!(closure.name, "closure1");
        assert_eq!(closure.path, "LaunchContainerView.setupViews.closure1");
        assert_eq!(closure.display, "LaunchContainerView.setupViews.closure1()");
        assert_eq!(closure.c_name, "LaunchContainerView_setupViews_closure1");
        assert!(!closure.c_name.contains(hash));
        assert_eq!(
            display_name(&format!(
                "partial apply forwarder for closure #1 () -> () in FixtureApp.LaunchContainerView.(setupViews in {hash})() -> ()"
            ))
            .as_deref(),
            Some("LaunchContainerView.setupViews.closure1.forwarder()")
        );
        let nested = format!(
            "closure #2 (__C.NSAnimationContext) -> () in closure #1 () -> () in FixtureApp.LaunchContainerView.(setupViews in {hash})() -> ()"
        );
        let nested_closure = parse_symbol_text(&nested).expect("nested closure");
        assert_eq!(nested_closure.kind, SwiftNameKind::Closure);
        assert_eq!(
            nested_closure.path,
            "LaunchContainerView.setupViews.closure1.closure2"
        );
        assert_eq!(
            nested_closure.c_name,
            "LaunchContainerView_setupViews_closure1_closure2"
        );
        assert_eq!(nested_closure.parameters[0].ty, "NSAnimationContext");
        assert_eq!(
            display_name(&nested).as_deref(),
            Some("LaunchContainerView.setupViews.closure1.closure2(_:)")
        );

        // Function specialization and outlined helpers: no angle-bracket
        // specialization text, readable operation suffix.
        let specialized = parse_symbol_text(
            "function signature specialization <Arg[0] = Dead> of FixtureApp.FixtureBox.init(k: FixtureApp.FixtureKind) -> FixtureApp.FixtureBox",
        )
        .expect("specialized function");
        assert_eq!(specialized.kind, SwiftNameKind::Thunk);
        assert_eq!(specialized.path, "FixtureBox.init.specialized");
        assert_eq!(specialized.c_name, "FixtureBox_init_specialized");
        assert!(!specialized.display.contains('<'));
        assert!(!specialized.display.contains("specialization"));
        let outlined = parse_symbol_text("outlined init with take of Foundation.URL?")
            .expect("outlined init with take");
        assert_eq!(outlined.kind, SwiftNameKind::Thunk);
        assert_eq!(outlined.name, "outlinedInitWithTake");
        assert_eq!(outlined.module, "Foundation");
        assert_eq!(outlined.context, ["URL?"]);
        assert_eq!(outlined.path, "URL?.outlinedInitWithTake");
        assert_eq!(outlined.display, "URL?.outlinedInitWithTake");
        assert_eq!(outlined.c_name, "URL_outlinedInitWithTake");
        assert_eq!(outlined.result, None);
        // The demangler's own spelling `Swift.Optional<Foundation.URL>` and
        // the printed `Foundation.URL?` both read `URL?`.
        for text in [
            "outlined init with copy of Swift.Optional<Foundation.URL>",
            "outlined init with copy of Foundation.URL?",
        ] {
            let copy = parse_symbol_text(text).expect(text);
            assert_eq!(copy.path, "URL?.outlinedInitWithCopy", "{text}");
        }
        let consume = parse_symbol_text("outlined consume of Foundation.Data._Representation")
            .expect("outlined consume");
        assert_eq!(consume.path, "Data._Representation.outlinedConsume");
        assert_eq!(consume.module, "Foundation");
        assert_eq!(consume.context, ["Data._Representation"]);
        let merged_destroy = parse_symbol_text("merged outlined destroy of Foundation.URL?")
            .expect("merged outlined destroy");
        assert_eq!(merged_destroy.path, "URL?.outlinedDestroy");
        let tuple =
            parse_symbol_text("outlined init with copy of (Swift.String, FixtureApp.AppItem)")
                .expect("outlined tuple");
        assert_eq!(tuple.path, "(String, AppItem).outlinedInitWithCopy");
        assert_eq!(tuple.context, ["(String, AppItem)"]);
        let outlined_destroy = parse_symbol_text("outlined destroy of FixtureApp.FixtureBox")
            .expect("outlined destroy");
        assert_eq!(outlined_destroy.path, "FixtureBox.outlinedDestroy");
        assert_eq!(outlined_destroy.c_name, "FixtureBox_outlinedDestroy");
        // Raw outlined symbols (`...WOc`, `...WOe`): the type prefix is
        // shortened the same way.
        let raw_copy = symbol_of("_$s10Foundation3URLVSgWOc");
        assert_eq!(raw_copy.kind, SwiftNameKind::Metadata);
        assert_eq!(raw_copy.module, "Foundation");
        assert_eq!(raw_copy.context, ["URL?"]);
        assert_eq!(raw_copy.path, "URL?.outlinedInitWithCopy");
        assert_eq!(
            display_name("_$s10Foundation3URLVSgWOc").as_deref(),
            Some("URL?.outlinedInitWithCopy")
        );
        let raw_consume = symbol_of("_$s10Foundation4DataV15_RepresentationOWOe");
        assert_eq!(raw_consume.path, "Data._Representation.outlinedConsume");
        let raw_panel = symbol_of("_$s10FixtureApp5PanelVWOc");
        assert_eq!(raw_panel.path, "Panel.outlinedInitWithCopy");
        let raw_dictionary = symbol_of("_$sSDySSSiGWOc");
        // Dictionary<String, Int> is a standard-library container; the
        // sugar keeps the generic arguments readable.
        assert_eq!(raw_dictionary.path, "[String: Int].outlinedInitWithCopy");
        // A non-Swift type named Optional is not the Optional sugar.
        let custom_optional =
            parse_symbol_text("outlined destroy of FixtureApp.Optional<FixtureApp.Item>")
                .expect("custom Optional");
        assert_eq!(custom_optional.path, "Optional<Item>.outlinedDestroy");
        // Nested owner keeps its inner components.
        let nested_outlined =
            parse_symbol_text("outlined destroy of FixtureApp.LaunchLayout.CodingKeys")
                .expect("nested outlined");
        assert_eq!(
            nested_outlined.path,
            "LaunchLayout.CodingKeys.outlinedDestroy"
        );
        // An attribute and a function type keep their spelling with the
        // module columns dropped.
        let function =
            parse_symbol_text("outlined destroy of @Sendable (Swift.Int) -> Swift.String")
                .expect("outlined function type");
        assert_eq!(function.path, "@Sendable (Int) -> String.outlinedDestroy");
        // A malformed specialization prefix or unknown outlined operation is
        // rejected rather than guessed.
        assert!(
            parse_symbol_text(
                "function signature specialization <Arg[0] = Dead FixtureApp.FixtureBox.init()"
            )
            .is_none()
        );
        assert!(parse_symbol_text("outlined frobnicate of FixtureApp.FixtureBox").is_none());

        // Metadata accessor and descriptors: `<Type>.self` display.
        let accessor = symbol_of("$s10FixtureApp12LaunchLayoutVMa");
        assert_eq!(accessor.path, "LaunchLayout.typeMetadata");
        assert_eq!(
            display_name("$s10FixtureApp12LaunchLayoutVMa").as_deref(),
            Some("LaunchLayout.self")
        );
        let private_accessor = parse_symbol_text(&format!(
            "type metadata accessor for FixtureApp.LaunchLayout.(CodingKeys in {hash})"
        ))
        .expect("private metadata accessor");
        assert_eq!(private_accessor.context, ["LaunchLayout", "CodingKeys"]);
        assert_eq!(
            private_accessor.path,
            "LaunchLayout.CodingKeys.typeMetadata"
        );
        assert_eq!(
            private_accessor.c_name,
            "LaunchLayout_CodingKeys_typeMetadata"
        );
        // Witness table accessor and conformance descriptor.
        let table = symbol_of("$s10FixtureApp0A4HashVACSHAAWl");
        assert_eq!(table.kind, SwiftNameKind::Metadata);
        assert_eq!(table.path, "FixtureHash.protocolWitnessTableAccessor");
        assert_eq!(
            display_name("$s10FixtureApp0A4HashVACSHAAWl").as_deref(),
            Some("FixtureHash.witnessTable")
        );
        let conformance = symbol_of("$s10FixtureApp0A4HashVSHAAMc");
        assert_eq!(conformance.path, "FixtureHash.protocolConformance");
        assert_eq!(
            display_name("$s10FixtureApp0A4HashVSHAAMc").as_deref(),
            Some("FixtureHash.Hashable.conformance")
        );

        // An enum case constructor displays as `Enum.case`.
        assert_eq!(
            display_name("_$s10FixtureApp0A3QoSV0C6SClassO13userInitiatedyA2EmFWC").as_deref(),
            Some("FixtureQoS.QoSClass.userInitiated(_:)")
        );

        // Display names of ordinary callables, globals and ObjC methods.
        assert_eq!(
            display_name("_$s10FixtureApp11AppDelegateC9showPanelyyF").as_deref(),
            Some("AppDelegate.showPanel()")
        );
        assert_eq!(
            display_name(
                "_$s10FixtureApp11AppDelegateC29applicationDidFinishLaunchingyy10Foundation12NotificationVF"
            )
            .as_deref(),
            Some("AppDelegate.applicationDidFinishLaunching(_:)")
        );
        assert_eq!(
            display_name("$s10FixtureApp0A5OwnerC16throwsAndClosureyyySiXEKF").as_deref(),
            Some("FixtureOwner.throwsAndClosure(_:)")
        );
        assert_eq!(
            display_name("$s10FixtureApp4free1xS2i_tF").as_deref(),
            Some("free(x:)")
        );
        assert_eq!(
            display_name("_$s10FixtureApp3appSo13NSApplicationCvp").as_deref(),
            Some("FixtureApp.app")
        );
        assert_eq!(
            display_name("$s10FixtureApp13PanelSettingsC5titleSSvpWvd").as_deref(),
            Some("PanelSettings.title")
        );
        assert_eq!(
            display_name("-[NSApplication setDelegate:]").as_deref(),
            Some("NSApplication.setDelegate(_:)")
        );
        assert_eq!(display_name("_objc_msgSend"), None);
        assert_eq!(display_name(""), None);
        assert_eq!(display_name("not a swift symbol"), None);
        // Overlong input never produces an overlong display.
        let long = format!("$s10FixtureApp4free1xS2i_tF{}", "A".repeat(5_000));
        assert!(display_name(&long).is_none());
    }

    #[test]
    fn conformance_descriptors_and_thunk_entity_names_are_readable() {
        // (a) Protocol conformance descriptors, including generic
        // conformances with a `where` clause.
        let array_enc = "protocol conformance descriptor for <A where A: Swift.Encodable> Swift.Array<A> : Swift.Encodable in Swift";
        let array = parse_symbol_text(array_enc).expect("generic Array conformance");
        assert_eq!(array.kind, SwiftNameKind::Metadata);
        assert_eq!(array.module, "Swift");
        assert_eq!(array.path, "Array.protocolConformance");
        assert_eq!(array.signature, "conformance Swift.Encodable");
        assert_eq!(
            display_name(array_enc).as_deref(),
            Some("Array.Encodable.conformance")
        );
        let dict_enc = "protocol conformance descriptor for < where A: Swift.Encodable, B: Swift.Encodable> Swift.Dictionary<A, B> : Swift.Encodable in Swift";
        let dictionary = parse_symbol_text(dict_enc).expect("generic Dictionary conformance");
        assert_eq!(dictionary.kind, SwiftNameKind::Metadata);
        assert_eq!(dictionary.path, "Dictionary.protocolConformance");
        assert_eq!(
            display_name(dict_enc).as_deref(),
            Some("Dictionary.Encodable.conformance")
        );
        // Raw generic conformance descriptor symbols (`...Mc`).
        let raw_array = symbol_of("_$sSayxGSEsSERzlMc");
        assert_eq!(raw_array.path, "Array.protocolConformance");
        assert_eq!(
            display_name("_$sSayxGSEsSERzlMc").as_deref(),
            Some("Array.Encodable.conformance")
        );
        let raw_dictionary = symbol_of("_$sSDyxq_GSEsSERzSER_rlMc");
        assert_eq!(raw_dictionary.path, "Dictionary.protocolConformance");
        assert_eq!(
            display_name("_$sSDyxq_GSEsSERzSER_rlMc").as_deref(),
            Some("Dictionary.Encodable.conformance")
        );
        // `merged` keeps the record.
        let merged = parse_symbol_text(
            "merged protocol conformance descriptor for <A where A: Swift.Encodable> Swift.Array<A> : Swift.Encodable in Swift",
        )
        .expect("merged generic conformance");
        assert_eq!(merged.path, "Array.protocolConformance");
        // A non-generic conformance descriptor and its runtime record.
        let plain = "protocol conformance descriptor for FixtureApp.FixtureHash : Swift.Hashable in FixtureApp";
        assert_eq!(
            display_name(plain).as_deref(),
            Some("FixtureHash.Hashable.conformance")
        );
        let runtime_record = "protocol conformance descriptor runtime record for FixtureApp.FixtureHash : Swift.Hashable in FixtureApp";
        assert_eq!(
            display_name(runtime_record).as_deref(),
            Some("FixtureHash.Hashable.conformance")
        );
        assert_eq!(
            display_name("$s10FixtureApp0A4HashVSHAAHc").as_deref(),
            Some("FixtureHash.Hashable.conformance")
        );
        // Malformed conformance text stays rejected.
        assert!(parse_symbol_text("protocol conformance descriptor for ").is_none());
        assert!(
            parse_symbol_text("protocol conformance descriptor for <A where A: Swift.Encodable Swift.Array<A> : Swift.Encodable in Swift")
                .is_none()
        );

        // (b) Method descriptors: functions keep `.methodDescriptor` without
        // the call parentheses; accessor descriptors keep the accessor tag.
        let descriptor = function_of("_$s10FixtureApp5PanelC9showPanelyyFTq");
        assert_eq!(descriptor.kind, SwiftNameKind::Thunk);
        assert_eq!(descriptor.path, "Panel.showPanel.methodDescriptor");
        assert_eq!(
            display_name("_$s10FixtureApp5PanelC9showPanelyyFTq").as_deref(),
            Some("Panel.showPanel.methodDescriptor")
        );
        let getter_descriptor = symbol_of("_$s10FixtureApp5PanelC12canBecomeKeySbvgTq");
        assert_eq!(getter_descriptor.kind, SwiftNameKind::Thunk);
        assert_eq!(
            getter_descriptor.path,
            "Panel.canBecomeKey.getter.methodDescriptor"
        );
        assert_eq!(
            getter_descriptor.display,
            "Panel.canBecomeKey.getter.methodDescriptor"
        );
        assert_eq!(
            display_name("_$s10FixtureApp5PanelC12canBecomeKeySbvgTq").as_deref(),
            Some("Panel.canBecomeKey.getter.methodDescriptor")
        );
        let hash_descriptor = symbol_of("_$sSH9hashValueSivgTq");
        assert_eq!(hash_descriptor.kind, SwiftNameKind::Thunk);
        assert_eq!(hash_descriptor.module, "Swift");
        assert_eq!(
            hash_descriptor.path,
            "Hashable.hashValue.getter.methodDescriptor"
        );
        assert_eq!(
            display_name("_$sSH9hashValueSivgTq").as_deref(),
            Some("Hashable.hashValue.getter.methodDescriptor")
        );

        // (c) Dispatch thunks of property accessors and methods.
        let setter = symbol_of("_$s10Foundation11JSONEncoderC16outputFormattingAC06OutputD0VvsTj");
        assert_eq!(setter.kind, SwiftNameKind::Thunk);
        assert_eq!(setter.module, "Foundation");
        assert_eq!(setter.context, ["JSONEncoder"]);
        assert_eq!(setter.name, "outputFormatting.setter");
        assert_eq!(setter.path, "JSONEncoder.outputFormatting.setter");
        assert_eq!(setter.display, "JSONEncoder.outputFormatting.setter");
        assert_eq!(
            setter.result.as_deref(),
            Some("Foundation.JSONEncoder.OutputFormatting")
        );
        assert_eq!(
            display_name("_$s10Foundation11JSONEncoderC16outputFormattingAC06OutputD0VvsTj")
                .as_deref(),
            Some("JSONEncoder.outputFormatting.setter")
        );
        let dispatch_text = "dispatch thunk of Foundation.JSONEncoder.outputFormatting.setter : Foundation.JSONEncoder.OutputFormatting";
        assert_eq!(
            display_name(dispatch_text).as_deref(),
            Some("JSONEncoder.outputFormatting.setter")
        );
        assert_eq!(
            symbol_of("_$s10FixtureApp5PanelC9showPanelyyFTj").path,
            "Panel.showPanel"
        );
        assert_eq!(
            display_name("_$s10FixtureApp5PanelC9showPanelyyFTj").as_deref(),
            Some("Panel.showPanel()")
        );
        // A plain accessor displays module-less.
        assert_eq!(
            display_name("$s10FixtureApp13PanelSettingsC5titleSSvs").as_deref(),
            Some("PanelSettings.title.setter")
        );
        assert_eq!(
            display_name("$s10Foundation11JSONEncoderC16outputFormattingAC06OutputD0Vvs")
                .as_deref(),
            Some("JSONEncoder.outputFormatting.setter")
        );
        // A thunk prefix on a global is not an accessor or a function.
        assert!(parse_symbol_text("dispatch thunk of FixtureApp.app : FixtureApp.Item").is_none());
        assert!(
            parse_symbol_text("method descriptor for FixtureApp.app : FixtureApp.Item").is_none()
        );

        // (d) `@objc` thunks of property accessors and methods.
        let objc = symbol_of("_$s10FixtureApp5PanelC12canBecomeKeySbvgTo");
        assert_eq!(objc.kind, SwiftNameKind::Thunk);
        assert_eq!(objc.module, "FixtureApp");
        assert_eq!(objc.context, ["Panel"]);
        assert_eq!(objc.name, "canBecomeKey.getter");
        assert_eq!(objc.path, "Panel.canBecomeKey.getter");
        assert_eq!(objc.display, "Panel.canBecomeKey.getter");
        assert_eq!(
            display_name("_$s10FixtureApp5PanelC12canBecomeKeySbvgTo").as_deref(),
            Some("Panel.canBecomeKey.getter")
        );
        let objc_text = "@objc FixtureApp.Panel.canBecomeKey.getter : Swift.Bool";
        assert_eq!(
            display_name(objc_text).as_deref(),
            Some("Panel.canBecomeKey.getter")
        );
        assert_eq!(
            display_name("_$s10FixtureApp5PanelC9showPanelyyFTo").as_deref(),
            Some("Panel.showPanel()")
        );
        // The printed callable path parses accessor thunks too.
        assert_eq!(
            parse_function_name(dispatch_text).map(|symbol| symbol.path),
            Some("JSONEncoder.outputFormatting.setter".to_owned())
        );
        assert_eq!(
            parse_function_name(objc_text).map(|symbol| symbol.path),
            Some("Panel.canBecomeKey.getter".to_owned())
        );
        assert_eq!(
            parse_function_name(
                "method descriptor for Swift.Hashable.hashValue.getter : Swift.Int"
            )
            .map(|symbol| symbol.path),
            Some("Hashable.hashValue.getter.methodDescriptor".to_owned())
        );
    }

    #[test]
    fn printed_type_paths_drop_file_private_context() {
        let meta = |path: &str, short: &str| SwiftMetadata {
            type_path: path.to_owned(),
            short_name: short.to_owned(),
        };
        // A file-private nested type prints `(CodingKeys in HASH)` in
        // demangled text; after `c_identifier` the hash is an `in` component
        // followed by a 16+ hex-digit hash (one or two `_` apart).
        let hash = "95627A31878B922D2620B3600AE7BB34";
        for display in [
            format!("type_metadata_accessor_for_FixtureApp_FixtureLayout_CodingKeys_in__{hash}"),
            format!("type_metadata_accessor_for_FixtureApp_FixtureLayout_CodingKeys_in_{hash}"),
            format!(
                "merged_type_metadata_accessor_for_FixtureApp_FixtureLayout_CodingKeys_in__{hash}"
            ),
            format!(
                "lazy_cache_variable_for_type_metadata_for_FixtureApp_FixtureLayout_CodingKeys_in__{hash}"
            ),
            format!("type metadata accessor for FixtureApp.FixtureLayout.(CodingKeys in {hash})"),
            format!(
                "merged type metadata accessor for FixtureApp.FixtureLayout.(CodingKeys in {hash})"
            ),
        ] {
            let meta_parsed = type_metadata_display(&display).expect(&display);
            assert_eq!(
                meta_parsed.metadata,
                meta("FixtureApp.FixtureLayout.CodingKeys", "CodingKeys"),
                "{display}"
            );
        }
        for display in [
            format!("type_metadata_accessor_for_FixtureApp_FixtureLayout_CodingKeys_in__{hash}"),
            format!(
                "merged_type_metadata_accessor_for_FixtureApp_FixtureLayout_CodingKeys_in__{hash}"
            ),
            format!("type metadata accessor for FixtureApp.FixtureLayout.(CodingKeys in {hash})"),
        ] {
            assert_eq!(
                metadata_accessor_display(&display),
                Some(meta("FixtureApp.FixtureLayout.CodingKeys", "CodingKeys")),
                "{display}"
            );
        }
        // The demangled metadata symbol parser (`parse_metadata_text`)
        // drops the parenthesized context too.
        let demangled =
            format!("type metadata accessor for FixtureApp.FixtureLayout.(CodingKeys in {hash})");
        assert_eq!(
            parse_symbol_text(&demangled).map(|symbol| (symbol.path, symbol.result)),
            Some((
                "FixtureLayout.CodingKeys.typeMetadata".to_owned(),
                Some("FixtureApp.FixtureLayout.CodingKeys".to_owned())
            ))
        );
        // A context at the end of a private top-level type keeps the module.
        assert_eq!(
            metadata_accessor_display(&format!(
                "type_metadata_accessor_for_FixtureApp_(FixtureLayout in {hash})"
            )),
            Some(meta("FixtureApp.FixtureLayout", "FixtureLayout"))
        );
        // Lower-case hex and a hash at the 16-digit bound are still hashes.
        assert_eq!(
            metadata_accessor_display(&format!(
                "type_metadata_accessor_for_FixtureApp_Outer_Inner_in_{}",
                "0123456789abcdef"
            )),
            Some(meta("FixtureApp.Outer.Inner", "Inner"))
        );
        // `_in__<32 hex>` private-context column: the type run parsed for a
        // witness-table column (`..._for_type_<type>_and_conformance_...`)
        // drops `in` and the hash at the end.
        assert_eq!(
            metadata_accessor_display(
                "type_metadata_accessor_for_FixtureApp_Outer_Inner_in__0123456789ABCDEF0123456789ABCDEF"
            ),
            Some(meta("FixtureApp.Outer.Inner", "Inner"))
        );
        assert_eq!(
            type_metadata_display(
                "lazy_cache_variable_for_type_metadata_for_FixtureApp_Outer_Inner_in__0123456789ABCDEF0123456789ABCDEF"
            )
            .map(|parsed| parsed.metadata),
            Some(meta("FixtureApp.Outer.Inner", "Inner"))
        );
        // A real component named `in` after a short hex-looking name is kept:
        // the discriminator hash must have at least 16 hex digits.
        assert_eq!(
            metadata_accessor_display("type_metadata_accessor_for_FixtureApp_in_ABCDEF"),
            Some(meta("FixtureApp.in.ABCDEF", "ABCDEF"))
        );
        // `in` followed by a non-hex name is a real component too.
        assert_eq!(
            metadata_accessor_display(&format!(
                "type_metadata_accessor_for_FixtureApp_in_Other_{hash}"
            )),
            Some(meta(&format!("FixtureApp.in.Other.{hash}"), hash))
        );
        // Generic arguments in a demangled private context stay attached.
        assert_eq!(
            demangled_type_text(&format!(
                "FixtureApp.FixtureLayout.(Box in {hash})<Swift.Int>"
            )),
            Some("FixtureApp.FixtureLayout.Box<Swift.Int>".to_owned())
        );
        // Non-private parentheses are kept as written.
        assert_eq!(
            demangled_type_text("FixtureApp.Holder<(Swift.Int) -> Swift.Int>"),
            Some("FixtureApp.Holder<(Swift.Int) -> Swift.Int>".to_owned())
        );
        // A private context without a name is malformed.
        assert_eq!(
            demangled_type_text(&format!("FixtureApp.( in {hash})")),
            None
        );
        // An all-hash path is not a type.
        assert!(
            metadata_accessor_display(
                "type_metadata_accessor_for__in__95627A31878B922D2620B3600AE7BB34"
            )
            .is_none()
        );
    }

    #[test]
    fn printed_merged_accessors_and_lazy_type_metadata_parse() {
        let meta = |path: &str, short: &str| SwiftMetadata {
            type_path: path.to_owned(),
            short_name: short.to_owned(),
        };
        // Merged type metadata accessors (demangled `merged type metadata
        // accessor for X`) parse as accessors in both printed and demangled
        // form, including the Clang-imported `__C.` marker.
        for display in [
            "merged_type_metadata_accessor_for___C_NSView",
            "merged_type_metadata_accessor_for_NSView",
            "_merged_type_metadata_accessor_for_NSView",
            "merged type metadata accessor for __C.NSView",
            "merged type metadata accessor for NSView",
        ] {
            assert_eq!(
                metadata_accessor_display(display),
                Some(meta("NSView", "NSView")),
                "{display}"
            );
            let parsed = type_metadata_display(display).expect(display);
            assert_eq!(parsed.metadata.type_path, "NSView", "{display}");
            assert!(parsed.accessor, "{display}");
            assert_eq!(parsed.tag, "typeMetadata", "{display}");
        }
        assert_eq!(
            metadata_accessor_display("merged_type_metadata_accessor_for_FixtureApp_SomeType"),
            Some(meta("FixtureApp.SomeType", "SomeType"))
        );
        let merged = type_metadata_display("merged_type_metadata_accessor_for_FixtureApp_SomeType")
            .expect("merged module type");
        assert_eq!(merged.metadata, meta("FixtureApp.SomeType", "SomeType"));
        assert!(merged.accessor);

        // A lazy cache variable is type metadata, not an accessor: the
        // accessor-only parsers reject it, the metadata display parser reads it.
        for display in [
            "lazy_cache_variable_for_type_metadata_for___C_NSView",
            "lazy_cache_variable_for_type_metadata_for_FixtureApp_SomeType",
            "lazy_cache_variable_for_type_metadata_accessor_for_FixtureApp_SomeType",
            "merged_lazy_cache_variable_for_type_metadata_for_FixtureApp_SomeType",
            "lazy cache variable for type metadata for __C.NSView",
            "lazy cache variable for type metadata for FixtureApp.SomeType",
        ] {
            assert!(metadata_accessor_display(display).is_none(), "{display}");
            let parsed = type_metadata_display(display).expect(display);
            let expected = if display.contains("NSView") {
                meta("NSView", "NSView")
            } else {
                meta("FixtureApp.SomeType", "SomeType")
            };
            assert_eq!(parsed.metadata, expected, "{display}");
            assert!(!parsed.accessor, "{display}");
            assert_eq!(parsed.tag, "lazyTypeMetadata", "{display}");
        }

        // The plain accessor keeps its kind through the new helper too.
        let plain = type_metadata_display("type_metadata_accessor_for_FixtureApp_SomeType")
            .expect("plain accessor");
        assert!(plain.accessor);
        assert_eq!(plain.tag, "typeMetadata");
        assert_eq!(plain.metadata, meta("FixtureApp.SomeType", "SomeType"));

        // The demangled texts the decompiler prints for these records are
        // metadata symbols, not callables, with their own recorded tags.
        for (text, tag, display) in [
            (
                "merged type metadata accessor for FixtureApp.SomeType",
                "SomeType.typeMetadata",
                "FixtureApp.SomeType.typeMetadata",
            ),
            (
                "merged type metadata accessor for __C.NSView",
                "NSView.typeMetadata",
                "NSView.typeMetadata",
            ),
            (
                "lazy cache variable for type metadata for FixtureApp.SomeType",
                "SomeType.lazyTypeMetadata",
                "FixtureApp.SomeType.lazyTypeMetadata",
            ),
        ] {
            let parsed = parse_symbol_text(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(parsed.path, tag, "{text}");
            assert_eq!(parsed.display, display, "{text}");
            assert!(function_display_name(text).is_none(), "{text}");
        }

        // Negative and malformed inputs stay rejected.
        for bad in [
            "",
            "FixtureApp.SomeType",
            "_objc_msgSend",
            "-[NSView drawRect:]",
            "merged_type_metadata_accessor_for_",
            "merged_type_metadata_accessor_for_NSView Extra",
            "merged_type_metadata_accessor_for_FixtureApp_SomeType<",
            "merged_type_metadata_accessor_for_FixtureApp_SomeType>",
            "lazy_cache_variable_for_type_metadata_for_",
            "lazy_cache_variable_for_type_metadata_for_   ",
            "lazy cache variable for type metadata for ",
            "merged type metadata accessor for ",
            "merged_type_metadata_accessor_for_unterminated\u{7}",
        ] {
            assert!(type_metadata_display(bad).is_none(), "{bad:?}");
            assert!(metadata_accessor_display(bad).is_none(), "{bad:?}");
            assert!(
                parse_symbol_text(bad)
                    .is_none_or(|symbol| symbol.kind != SwiftNameKind::TypeDescriptor),
                "{bad:?}"
            );
        }
        // Trailing whitespace of a printed column is trimmed before parsing;
        // an embedded control byte is rejected.
        assert_eq!(
            type_metadata_display("merged_lazy_cache_variable_for_type_metadata_for_NSView\n")
                .map(|parsed| parsed.metadata.type_path),
            Some("NSView".to_owned())
        );
        for trimmed_only in [
            "merged_type_metadata_accessor_for_   ",
            "lazy_cache_variable_for_type_metadata_for_",
            "merged type metadata accessor for ",
            "merged_lazy_cache_variable_for_type_metadata_for_   ",
        ] {
            assert!(
                type_metadata_display(trimmed_only).is_none(),
                "{trimmed_only:?}"
            );
        }
        let overlong = format!(
            "merged_type_metadata_accessor_for_FixtureApp_{}",
            "A".repeat(MAX_DISPLAY_BYTES)
        );
        assert!(type_metadata_display(&overlong).is_none());
        assert!(metadata_accessor_display(&overlong).is_none());
        for bad_kind in [
            "nominal_type_descriptor_for_FixtureApp_SomeType",
            "protocol_descriptor_for_FixtureApp",
        ] {
            assert!(type_metadata_display(bad_kind).is_none(), "{bad_kind}");
        }
        // A plain accessor still rejects malformed suffixes.
        assert!(metadata_accessor_display("type_metadata_accessor_for_").is_none());
        assert!(
            metadata_accessor_display("type_metadata_accessor_for_FixtureApp_SomeType>").is_none()
        );
        // A `lazy cache variable for type metadata for X` text is not an accessor.
        assert!(
            metadata_accessor("lazy cache variable for type metadata for FixtureApp.SomeType")
                .is_none()
        );
    }

    #[test]
    fn arbitrary_and_truncated_inputs_never_panic() {
        let alphabet: Vec<char> = "abcXYZ0123_.<>(),:;[]{} \t\n\0/$sS+-~'\"\\\u{e9}\u{1f389}"
            .chars()
            .collect();
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        for round in 0..2_000 {
            let len = (next() >> 33) as usize % 160;
            let mut input = String::with_capacity(len);
            for _ in 0..len {
                input.push(alphabet[(next() >> 33) as usize % alphabet.len()]);
            }
            let _ = global(&input);
            let _ = metadata_accessor(&input);
            let _ = metadata_accessor_display(&input);
            let _ = type_metadata_display(&input);
            if round % 3 == 0 {
                let _ = global(&format!("_$s{input}"));
                let _ = metadata_accessor(&format!("_$s{input}"));
                let _ = metadata_accessor_display(&format!("type_metadata_accessor_for_{input}"));
                for prefix in [
                    "merged_type_metadata_accessor_for_",
                    "lazy_cache_variable_for_type_metadata_for_",
                    "merged_lazy_cache_variable_for_type_metadata_for_",
                ] {
                    let _ = type_metadata_display(&format!("{prefix}{input}"));
                    let _ = metadata_accessor_display(&format!("{prefix}{input}"));
                }
            }
        }
    }

    #[test]
    fn c_identifier_matches_decompiler_rules_and_never_has_triple_underscore() {
        assert_eq!(c_identifier("FixtureApp.app"), "FixtureApp_app");
        assert_eq!(c_identifier("main.Foo.bar"), "main_Foo_bar");
        assert_eq!(c_identifier("a*/b\n\"c"), "a_b_c");
        assert_eq!(c_identifier("9lives"), "_9lives");
        assert_eq!(c_identifier(""), "_");
        assert_eq!(c_identifier("__libc_start_main"), "__libc_start_main");
        assert_eq!(c_identifier("x_"), "x_");
        // Printed metadata accessor names are c_identifier of the demangled
        // text; the display parser recovers the same metadata as the raw
        // symbol parser for the unambiguous shapes.
        assert_eq!(
            c_identifier("type metadata accessor for FixtureApp.AppDelegate"),
            "type_metadata_accessor_for_FixtureApp_AppDelegate"
        );
        assert_eq!(
            c_identifier("type metadata accessor for FixtureApp.Outer.Inner"),
            "type_metadata_accessor_for_FixtureApp_Outer_Inner"
        );
        assert_eq!(
            c_identifier("type metadata accessor for __C.NSObject"),
            "type_metadata_accessor_for___C_NSObject"
        );
        for (raw, printed) in [
            (
                "_$s10FixtureApp11AppDelegateCMa",
                "type_metadata_accessor_for_FixtureApp_AppDelegate",
            ),
            (
                "$s4main5OuterV5InnerVMa",
                "type_metadata_accessor_for_main_Outer_Inner",
            ),
        ] {
            let meta = metadata_of(raw);
            assert_eq!(
                c_identifier(&format!("type metadata accessor for {}", meta.type_path)),
                printed
            );
            assert_eq!(metadata_accessor_display(printed), Some(meta));
        }
        assert!(c_identifier(&"y".repeat(4_000)).len() <= MAX_NAME_BYTES);
        // The type never participates in the identifier spelling.
        let global = global_of("_$s10FixtureApp3appSo13NSApplicationCvp");
        assert!(!global.c_name.contains("___"));
        assert!(global.c_name.len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn printed_field_offsets_recover_owner_and_property_for_their_module() {
        let printed = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        let field = field_offset_identifier(printed, Some("FixtureApp")).unwrap();
        assert_eq!(field.module, "FixtureApp");
        assert_eq!(field.owner, "AppDelegate");
        assert_eq!(field.type_path, "FixtureApp.AppDelegate");
        assert_eq!(field.short_name, "AppDelegate");
        assert_eq!(field.field, "layout");
        assert_eq!(field.field_type, "FixtureApp.LaunchLayout");
        assert!(!field.generic);
        assert_eq!(field.c_name, "FixtureApp_AppDelegate_layout");

        // A nested owner keeps the run's underscore spelling, lossily.
        let nested = "direct_field_offset_for_FixtureApp_Outer_Inner_value_in__FEDCBA9876543210FEDCBA9876543210_Swift_Int";
        let field = field_offset_identifier(nested, Some("FixtureApp")).unwrap();
        assert_eq!(field.owner, "Outer_Inner");
        assert_eq!(field.short_name, "Inner");
        assert_eq!(field.field, "value");
        assert_eq!(field.field_type, "Swift.Int");
        // Without a module the first run component is taken as the module.
        let guessed = field_offset_identifier(nested, None).unwrap();
        assert_eq!(guessed.module, "FixtureApp");
        assert_eq!(guessed.owner, "Outer_Inner");
        // A module that is not the run's prefix gives nothing.
        assert!(field_offset_identifier(printed, Some("Other")).is_none());
        // Not a field offset identifier at all.
        assert!(field_offset_identifier("Widget_panel", Some("Widget")).is_none());
        assert!(field_offset_identifier(printed, Some("")).is_none());
    }

    #[test]
    fn printed_field_offsets_match_only_their_owner_type_path() {
        let printed = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        assert_eq!(
            field_offset_identifier_matches_type(printed, "FixtureApp.AppDelegate"),
            Some(true)
        );
        assert_eq!(
            field_offset_identifier_matches_type(printed, "FixtureApp.Other"),
            Some(false)
        );
        let nested = "direct_field_offset_for_FixtureApp_Outer_Inner_value_in__FEDCBA9876543210FEDCBA9876543210_Swift_Int";
        assert_eq!(
            field_offset_identifier_matches_type(nested, "FixtureApp.Outer.Inner"),
            Some(true)
        );
        // A generic owner's path keeps its arguments and never matches a
        // non-generic run.
        assert_eq!(
            field_offset_identifier_matches_type(printed, "FixtureApp.Box<Swift.Int>"),
            Some(false)
        );
        assert_eq!(
            field_offset_identifier_matches_type("Widget_panel", "Widget"),
            None
        );
    }
}
