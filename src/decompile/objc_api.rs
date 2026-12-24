//! Built-in Objective-C SDK API declarations: superclasses, methods,
//! properties and the startup C functions of the Apple SDK subset the
//! source renderer and receiver analysis use for app code.
//!
//! The table is [`types/objc-api.tsv`](../../types/objc-api.tsv), compiled into
//! the binary with `include_str!`. It is a curated subset copied from the
//! local Apple SDK headers (macOS 26.5 SDK: AppKit, UIKit, Foundation,
//! QuartzCore, CoreImage and `objc/NSObject.h`); every row carries the
//! SDK-relative header path and the 1-based line number of the declaration
//! it came from (`origin`). Nothing is read from the filesystem or the
//! environment at run time, so the same binary answers the same declarations
//! on any host.
//!
//! Normalization: nullability, availability, ARC and Swift-name attributes
//! are dropped from the header declarations. `__kindof NSApplication *` is
//! recorded as `NSApplication *`, a one-way void return as `void`, and
//! `instancetype` is kept as the receiver class. A readwrite `@property`
//! contributes both its getter and its compiler-synthesized setter row; both
//! name the property in `property`, so `-[NSApplication setDelegate:]` and
//! `-[NSApplication delegate]` both report `Some("delegate")`. A property
//! whose getter is spelled `is...` keeps that getter selector (for example
//! `active` is read with `-[NSApplication isActive]`). Delegate protocols
//! (`NSApplicationDelegate`, `UIApplicationDelegate`, `NSWindowDelegate`,
//! ...) are looked up under their protocol name and inherit the protocol
//! they extend in the same walk as classes.
//!
//! Lookups walk the superclass chain of the table only: `class_method` and
//! `instance_method` return the declaring row (so `+[NSApplication alloc]`
//! resolves to the `NSObject` row), and a class absent from the table is
//! simply unknown. No declaration is invented for a missing selector.
//!
//! Globals (`g` rows) are the SDK's exported object pointer variables, for
//! example `APPKIT_EXTERN __kindof NSApplication * NSApp` (normalized to
//! `NSApplication *`, nullability and annotations dropped). [`global`] answers
//! the declared pointer type by the import's name; a value loaded from such
//! an import is an instance of that class. The table holds only the
//! declarations found in the SDK headers it names; there is no entry for a
//! global the headers do not declare (UIKit's shared application, for
//! example, is a class property, not a global variable).
//!
//! Ownership semantics visible in the `NSObject` rows: `+alloc`,
//! `+allocWithZone:`, `+new` and `-init` return a retained instance
//! (`instancetype`); `-retain` and `-autorelease` return the receiver;
//! `-release` and `-dealloc` return `void`. Class factories declared with an
//! explicit class pointer (`+labelColor`, `+systemStatusBar`, ...) name the
//! class their result belongs to.

use std::collections::BTreeSet;
use std::sync::OnceLock;

/// Deepest superclass chain followed before giving up; the table's chains are
/// at most four types long and the parser rejects cycles.
const MAX_HIERARCHY: usize = 64;

const API_SOURCE: &str = include_str!("../../types/objc-api.tsv");

/// One Objective-C method or property accessor from the built-in table.
///
/// `class` is the declaring class or delegate protocol, not the class the
/// lookup started from. `returns` and `arguments` are normalized header type
/// names (`"void"`, `"instancetype"`, `"BOOL"`, `"NSApplication *"`,
/// `"id<NSApplicationDelegate>"`, ...). `arguments` holds one entry per
/// selector colon. `property` names the Cocoa property when the row is a
/// property getter or setter. `origin` is the SDK-relative header path and
/// 1-based declaration line, e.g.
/// `MacOSX.sdk/System/Library/Frameworks/AppKit.framework/Versions/C/Headers/NSApplication.h:193`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Method {
    pub class: &'static str,
    pub class_method: bool,
    pub selector: &'static str,
    pub returns: &'static str,
    pub arguments: &'static [&'static str],
    pub property: Option<&'static str>,
    pub origin: &'static str,
}

/// One C function from the built-in table: the AppKit/UIKit launch entry
/// points and the Foundation class-name helpers used to build their
/// arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    pub name: &'static str,
    pub returns: &'static str,
    pub arguments: &'static [&'static str],
    pub origin: &'static str,
}

/// One exported global object pointer variable from the built-in table
/// (`NSApp` is `NSApplication *`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Global {
    pub name: &'static str,
    /// Normalized declared pointer type (`NSApplication *`).
    pub returns: &'static str,
    pub origin: &'static str,
}

/// One class or delegate protocol declaration, as parsed from the data file.
#[derive(Debug, Clone, Copy)]
struct TypeDecl {
    superclass: Option<&'static str>,
    origin: &'static str,
}

pub(crate) struct Api {
    /// Type declarations sorted by name (`type_origin`, `is_known_type`).
    types: Vec<(&'static str, TypeDecl)>,
    /// Methods sorted by `(class, class_method, selector)`, unique per key.
    methods: Vec<Method>,
    /// Property names sorted by `(class, class_method, property)` with their
    /// getter and setter rows (each index into `methods`).
    properties: Vec<PropertyEntry>,
    functions: Vec<Function>,
    /// Global object pointer variables sorted by name, unique per name.
    pub(crate) globals: Vec<Global>,
}

/// One Cocoa property: its name and the accessor rows that carry it.
struct PropertyEntry {
    class: &'static str,
    class_method: bool,
    name: &'static str,
    getter: Option<usize>,
    setter: Option<usize>,
}

fn table() -> &'static Api {
    static TABLE: OnceLock<Api> = OnceLock::new();
    TABLE.get_or_init(|| {
        parse(API_SOURCE).unwrap_or_else(|error| {
            panic!("built-in types/objc-api.tsv is malformed: {error}")
        })
    })
}

/// Look up a class method, walking the superclass chain of the table.
///
/// `+[NSApplication alloc]` resolves to the `NSObject` row, whose `returns`
/// is `"instancetype"` (the receiver's class).
pub fn class_method(class: &str, selector: &str) -> Option<&'static Method> {
    method(class, true, selector)
}

/// Look up an instance method or property accessor, walking the superclass
/// chain of the table.
pub fn instance_method(class: &str, selector: &str) -> Option<&'static Method> {
    method(class, false, selector)
}

/// Look up a class or instance method of `class` or its nearest declared
/// ancestor.
pub fn method(class: &str, class_method: bool, selector: &str) -> Option<&'static Method> {
    let api = table();
    walk(api, class, |current| {
        api.methods
            .binary_search_by_key(&(current, class_method, selector), |candidate| {
                (candidate.class, candidate.class_method, candidate.selector)
            })
            .ok()
            .map(|index| &api.methods[index])
    })
}

/// Look up the property named `name` on `class` or its nearest declared
/// ancestor.
///
/// Returns the property's getter when the table has one, otherwise its
/// setter (a write-only property). The returned row's `property` is
/// `Some(name)`; a getter's `returns` is the property's type. For example,
/// `property("NSApplication", "delegate")` returns the `delegate` getter and
/// `property("NSApplication", "active")` returns the `isActive` getter
/// declared with `getter=isActive`.
pub fn property(class: &str, name: &str) -> Option<&'static Method> {
    let api = table();
    walk(api, class, |current| {
        let index = api
            .properties
            .binary_search_by_key(&(current, false, name), |candidate| {
                (candidate.class, candidate.class_method, candidate.name)
            })
            .ok()
            .or_else(|| {
                api.properties
                    .binary_search_by_key(&(current, true, name), |candidate| {
                        (candidate.class, candidate.class_method, candidate.name)
                    })
                    .ok()
            })?;
        let entry = &api.properties[index];
        entry.getter.or(entry.setter).map(|row| &api.methods[row])
    })
}

/// The getter row of the property named `name` on `class` or an ancestor
/// (instance properties are searched before class properties on the same
/// class).
pub fn property_getter(class: &str, name: &str) -> Option<&'static Method> {
    property_accessor(class, name, true)
}

/// The setter row of the property named `name` on `class` or an ancestor.
pub fn property_setter(class: &str, name: &str) -> Option<&'static Method> {
    property_accessor(class, name, false)
}

fn property_accessor(class: &str, name: &str, getter: bool) -> Option<&'static Method> {
    let api = table();
    walk(api, class, |current| {
        for class_method in [false, true] {
            let index = api
                .properties
                .binary_search_by_key(&(current, class_method, name), |candidate| {
                    (candidate.class, candidate.class_method, candidate.name)
                })
                .ok();
            let Some(entry) = index.map(|index| &api.properties[index]) else {
                continue;
            };
            let row = if getter { entry.getter } else { entry.setter };
            if let Some(row) = row {
                return Some(&api.methods[row]);
            }
        }
        None
    })
}

/// The property a selector is a getter of, on `class` or an ancestor: the
/// row's `property` name. `selector` must either be the named property or an
/// `is...` getter of it; a setter selector is not a getter (use
/// [`property_setter`] or the row's `property` for that).
pub fn getter_property(class: &str, selector: &str) -> Option<&'static str> {
    let method = instance_method(class, selector).or_else(|| class_method(class, selector))?;
    let property = method.property?;
    if !method.arguments.is_empty() {
        return None;
    }
    if selector == property || selector.strip_prefix("is").is_some_and(|rest| rest.eq_ignore_ascii_case(property)) {
        Some(property)
    } else {
        None
    }
}

/// Walk the superclass chain from `class`, returning the first `Some` the
/// probe produces for a declared type.
fn walk<'a, T>(api: &'a Api, class: &str, probe: impl Fn(&str) -> Option<T>) -> Option<T>
where
    T: 'a,
{
    let mut current = Some(class);
    let mut steps = 0;
    while let Some(name) = current {
        if steps >= MAX_HIERARCHY {
            break;
        }
        steps += 1;
        if let Some(found) = probe(name) {
            return Some(found);
        }
        current = api.superclass(name);
    }
    None
}

impl Api {
    fn superclass(&self, class: &str) -> Option<&'static str> {
        self.types
            .binary_search_by_key(&class, |(name, _)| *name)
            .ok()
            .and_then(|index| self.types[index].1.superclass)
    }
}

/// Look up a C function from the built-in table (`NSApplicationMain`,
/// `UIApplicationMain`, `NSStringFromClass`, `NSClassFromString`).
pub fn function(name: &str) -> Option<&'static Function> {
    table().functions.iter().find(|entry| entry.name == name)
}

/// Look up an exported global object pointer variable by its name (`NSApp`).
/// Its `returns` is the declared pointer type (`NSApplication *`).
pub fn global(name: &str) -> Option<&'static Global> {
    let api = table();
    api.globals
        .binary_search_by_key(&name, |entry| entry.name)
        .ok()
        .map(|index| &api.globals[index])
}

/// Every global row, in name order.
pub fn all_globals() -> &'static [Global] {
    &table().globals
}

/// The declared superclass of `class`, or `None` for a root class or a class
/// the table does not declare.
pub fn superclass(class: &str) -> Option<&'static str> {
    table().superclass(class)
}

/// SDK-relative header path and line of the `@interface` or `@protocol`
/// declaration for `class`.
pub fn type_origin(class: &str) -> Option<&'static str> {
    let api = table();
    api.types
        .binary_search_by_key(&class, |(name, _)| *name)
        .ok()
        .map(|index| api.types[index].1.origin)
}

/// Whether `class` is a class or delegate protocol declared by the table.
pub fn is_known_type(class: &str) -> bool {
    let api = table();
    api.types
        .binary_search_by_key(&class, |(name, _)| *name)
        .is_ok()
}

/// Every type the table declares (classes and delegate protocols), sorted by
/// name.
pub fn all_types() -> impl Iterator<Item = &'static str> {
    table().types.iter().map(|(name, _)| *name)
}

/// Every method and property accessor row, in data-file order.
pub fn all_methods() -> &'static [Method] {
    &table().methods
}

/// Every C function row, in data-file order.
pub fn all_functions() -> &'static [Function] {
    &table().functions
}

fn leak_str(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

fn leak_types(values: Vec<String>) -> &'static [&'static str] {
    let leaked: Vec<&'static str> = values.into_iter().map(leak_str).collect();
    Box::leak(leaked.into_boxed_slice())
}

struct RawType {
    name: String,
    superclass: Option<String>,
    origin: String,
}

struct RawMethod {
    class: String,
    class_method: bool,
    selector: String,
    returns: String,
    arguments: Vec<String>,
    property: Option<String>,
    origin: String,
}

struct RawFunction {
    name: String,
    returns: String,
    arguments: Vec<String>,
    origin: String,
}

struct RawGlobal {
    name: String,
    returns: String,
    origin: String,
}

/// Parse and validate a table in the `types/objc-api.tsv` format.
///
/// The parser rejects malformed rows before any string is leaked, so tests
/// can call it on unsound input safely. The built-in table is parsed once
/// behind [`table`].
pub(crate) fn parse(source: &str) -> Result<Api, String> {
    let mut types: Vec<RawType> = Vec::new();
    let mut methods: Vec<RawMethod> = Vec::new();
    let mut functions: Vec<RawFunction> = Vec::new();
    let mut globals: Vec<RawGlobal> = Vec::new();

    for (index, raw_line) in source.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let columns: Vec<&str> = line.split('\t').collect();
        if columns.len() != 7 {
            return Err(format!(
                "line {line_number}: expected 7 tab-separated columns, found {}",
                columns.len()
            ));
        }
        let class = columns[0].trim();
        let kind = columns[1].trim();
        let selector = columns[2].trim();
        let returns = columns[3].trim();
        let args = columns[4].trim();
        let property = columns[5].trim();
        let origin = columns[6].trim();

        if !valid_origin(origin) {
            return Err(format!(
                "line {line_number}: origin {origin:?} is not an SDK header path and line"
            ));
        }

        match kind {
            "@" => {
                if !valid_identifier(class) {
                    return Err(format!("line {line_number}: invalid class name {class:?}"));
                }
                if returns != "-" || args != "-" || property != "-" {
                    return Err(format!(
                        "line {line_number}: superclass row must use \"-\" for returns, args and property"
                    ));
                }
                let superclass = if selector == "-" {
                    None
                } else if valid_identifier(selector) {
                    Some(selector.to_owned())
                } else {
                    return Err(format!(
                        "line {line_number}: invalid superclass name {selector:?}"
                    ));
                };
                types.push(RawType {
                    name: class.to_owned(),
                    superclass,
                    origin: origin.to_owned(),
                });
            }
            "+" | "-" => {
                let class_method = kind == "+";
                if !valid_identifier(class) {
                    return Err(format!("line {line_number}: invalid class name {class:?}"));
                }
                if !valid_selector(selector) {
                    return Err(format!("line {line_number}: invalid selector {selector:?}"));
                }
                if !valid_type(returns) {
                    return Err(format!(
                        "line {line_number}: invalid return type {returns:?}"
                    ));
                }
                let arguments = parse_arguments(args, line_number)?;
                let colons = selector.matches(':').count();
                if colons != arguments.len() {
                    return Err(format!(
                        "line {line_number}: selector {selector:?} has {colons} colon(s) but {} argument type(s)",
                        arguments.len()
                    ));
                }
                let property = if property == "-" {
                    None
                } else if valid_identifier(property) {
                    Some(property.to_owned())
                } else {
                    return Err(format!(
                        "line {line_number}: invalid property name {property:?}"
                    ));
                };
                methods.push(RawMethod {
                    class: class.to_owned(),
                    class_method,
                    selector: selector.to_owned(),
                    returns: returns.to_owned(),
                    arguments,
                    property,
                    origin: origin.to_owned(),
                });
            }
            "f" => {
                if class != "-" {
                    return Err(format!(
                        "line {line_number}: function rows use \"-\" for class, found {class:?}"
                    ));
                }
                if !valid_identifier(selector) {
                    return Err(format!(
                        "line {line_number}: invalid function name {selector:?}"
                    ));
                }
                if !valid_type(returns) {
                    return Err(format!(
                        "line {line_number}: invalid return type {returns:?}"
                    ));
                }
                if property != "-" {
                    return Err(format!(
                        "line {line_number}: function rows use \"-\" for property"
                    ));
                }
                let arguments = parse_arguments(args, line_number)?;
                functions.push(RawFunction {
                    name: selector.to_owned(),
                    returns: returns.to_owned(),
                    arguments,
                    origin: origin.to_owned(),
                });
            }
            "g" => {
                if class != "-" {
                    return Err(format!(
                        "line {line_number}: global rows use \"-\" for class, found {class:?}"
                    ));
                }
                if !valid_identifier(selector) {
                    return Err(format!(
                        "line {line_number}: invalid global name {selector:?}"
                    ));
                }
                if !valid_type(returns) || !returns.ends_with('*') {
                    return Err(format!(
                        "line {line_number}: global {selector:?} needs a pointer type, found {returns:?}"
                    ));
                }
                if args != "-" || property != "-" {
                    return Err(format!(
                        "line {line_number}: global rows use \"-\" for args and property"
                    ));
                }
                globals.push(RawGlobal {
                    name: selector.to_owned(),
                    returns: returns.to_owned(),
                    origin: origin.to_owned(),
                });
            }
            other => {
                return Err(format!("line {line_number}: unknown kind {other:?}"));
            }
        }
    }

    validate(&types, &methods, &functions, &globals)?;
    Ok(build(types, methods, functions, globals))
}

fn validate(
    types: &[RawType],
    methods: &[RawMethod],
    functions: &[RawFunction],
    globals: &[RawGlobal],
) -> Result<(), String> {
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for declared in types {
        if !names.insert(declared.name.as_str()) {
            return Err(format!("duplicate type declaration {:?}", declared.name));
        }
    }
    for declared in types {
        if let Some(parent) = declared.superclass.as_deref() {
            if !names.contains(parent) {
                return Err(format!(
                    "{:?} declares superclass {parent:?}, which has no @ row",
                    declared.name
                ));
            }
        }
    }
    for declared in types {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut current = Some(declared.name.as_str());
        while let Some(name) = current {
            if !seen.insert(name) {
                return Err(format!("superclass cycle involving {name:?}"));
            }
            current = types
                .iter()
                .find(|candidate| candidate.name == name)
                .and_then(|candidate| candidate.superclass.as_deref());
        }
    }

    let mut seen_methods: BTreeSet<(&str, bool, &str)> = BTreeSet::new();
    let mut property_getters: BTreeSet<(&str, bool, &str)> = BTreeSet::new();
    let mut property_setters: BTreeSet<(&str, bool, &str)> = BTreeSet::new();
    for entry in methods {
        if !names.contains(entry.class.as_str()) {
            return Err(format!(
                "{:?} {} {:?} has no @ row, which declares the class or protocol",
                entry.class,
                if entry.class_method { "+" } else { "-" },
                entry.selector
            ));
        }
        if !seen_methods.insert((entry.class.as_str(), entry.class_method, entry.selector.as_str()))
        {
            return Err(format!(
                "duplicate method {} {:?} {:?}",
                if entry.class_method { "+" } else { "-" },
                entry.class,
                entry.selector
            ));
        }
        if let Some(prop) = entry.property.as_deref() {
            if entry.arguments.len() > 1 {
                return Err(format!(
                    "property {:?} row {:?} has {} arguments; a property accessor takes at most one",
                    prop,
                    entry.selector,
                    entry.arguments.len()
                ));
            }
            let key = (entry.class.as_str(), entry.class_method, prop);
            let seen = if entry.arguments.is_empty() {
                &mut property_getters
            } else {
                &mut property_setters
            };
            if !seen.insert(key) {
                return Err(format!(
                    "duplicate {} accessor for property {:?} on {:?}",
                    if entry.arguments.is_empty() { "getter" } else { "setter" },
                    prop,
                    entry.class
                ));
            }
        }
    }

    let mut seen_functions: BTreeSet<&str> = BTreeSet::new();
    for entry in functions {
        if !seen_functions.insert(entry.name.as_str()) {
            return Err(format!("duplicate function {:?}", entry.name));
        }
    }
    let mut global_names: BTreeSet<&str> = BTreeSet::new();
    for entry in globals {
        if !global_names.insert(entry.name.as_str()) {
            return Err(format!("duplicate global {:?}", entry.name));
        }
    }
    Ok(())
}

fn build(
    types: Vec<RawType>,
    methods: Vec<RawMethod>,
    functions: Vec<RawFunction>,
    globals: Vec<RawGlobal>,
) -> Api {
    let mut type_rows: Vec<(&'static str, TypeDecl)> = types
        .into_iter()
        .map(|declared| {
            (
                leak_str(declared.name),
                TypeDecl {
                    superclass: declared.superclass.map(leak_str),
                    origin: leak_str(declared.origin),
                },
            )
        })
        .collect();
    type_rows.sort_unstable_by_key(|(name, _)| *name);

    let mut method_rows: Vec<Method> = methods
        .into_iter()
        .map(|entry| Method {
            class: leak_str(entry.class),
            class_method: entry.class_method,
            selector: leak_str(entry.selector),
            returns: leak_str(entry.returns),
            arguments: leak_types(entry.arguments),
            property: entry.property.map(leak_str),
            origin: leak_str(entry.origin),
        })
        .collect();
    method_rows.sort_unstable_by_key(|row| (row.class, row.class_method, row.selector));

    // Property index: one entry per (class, class_method, property name), with
    // the getter row (zero arguments) and the setter row (one argument).
    let mut properties: Vec<PropertyEntry> = Vec::new();
    for (index, row) in method_rows.iter().enumerate() {
        let Some(name) = row.property else {
            continue;
        };
        if row.arguments.len() > 1 {
            continue;
        }
        let key = (row.class, row.class_method, name);
        let slot = match properties.binary_search_by_key(&key, |entry| {
            (entry.class, entry.class_method, entry.name)
        }) {
            Ok(index) => index,
            Err(index) => {
                properties.insert(
                    index,
                    PropertyEntry {
                        class: row.class,
                        class_method: row.class_method,
                        name,
                        getter: None,
                        setter: None,
                    },
                );
                index
            }
        };
        if row.arguments.is_empty() {
            properties[slot].getter = Some(index);
        } else {
            properties[slot].setter = Some(index);
        }
    }

    let functions = functions
        .into_iter()
        .map(|entry| Function {
            name: leak_str(entry.name),
            returns: leak_str(entry.returns),
            arguments: leak_types(entry.arguments),
            origin: leak_str(entry.origin),
        })
        .collect();
    let mut global_rows: Vec<Global> = globals
        .into_iter()
        .map(|entry| Global {
            name: leak_str(entry.name),
            returns: leak_str(entry.returns),
            origin: leak_str(entry.origin),
        })
        .collect();
    global_rows.sort_unstable_by_key(|row| row.name);
    Api {
        types: type_rows,
        methods: method_rows,
        properties,
        functions,
        globals: global_rows,
    }
}

fn parse_arguments(text: &str, line_number: usize) -> Result<Vec<String>, String> {
    if text == "-" {
        return Ok(Vec::new());
    }
    if text.is_empty() {
        return Err(format!(
            "line {line_number}: arguments must be \"-\" or semicolon-separated types"
        ));
    }
    let mut arguments = Vec::new();
    for part in text.split(';') {
        let part = part.trim();
        if !valid_type(part) {
            return Err(format!(
                "line {line_number}: malformed argument type {part:?}"
            ));
        }
        arguments.push(part.to_owned());
    }
    Ok(arguments)
}

fn valid_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn valid_selector(selector: &str) -> bool {
    let body = selector.strip_suffix(':').unwrap_or(selector);
    !body.is_empty() && body.split(':').all(valid_identifier)
}

fn valid_type(text: &str) -> bool {
    if text.is_empty()
        || text != text.trim()
        || text.contains(';')
        || !text
            .chars()
            .all(|character| character.is_ascii_graphic() || character == ' ')
    {
        return false;
    }
    // Balanced parentheses and angle brackets: block types and lightweight
    // generics carry them (`void (^)(NSAnimationContext *)`, `NSArray<T>`).
    let mut parentheses = 0i32;
    let mut angles = 0i32;
    for character in text.chars() {
        match character {
            '(' => parentheses += 1,
            ')' => {
                parentheses -= 1;
                if parentheses < 0 {
                    return false;
                }
            }
            '<' => angles += 1,
            '>' => {
                angles -= 1;
                if angles < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    parentheses == 0 && angles == 0
}

fn valid_origin(origin: &str) -> bool {
    let Some((path, line)) = origin.rsplit_once(':') else {
        return false;
    };
    path.starts_with("MacOSX.sdk/")
        && path.ends_with(".h")
        && !path.contains(' ')
        && line.parse::<u32>().is_ok_and(|number| number > 0)
}
