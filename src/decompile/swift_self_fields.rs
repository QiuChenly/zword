//! Swift `self.<field>` accesses recovered from an application's own
//! evidence (Objective-C source layer).
//!
//! A Swift class method reaches its stored properties through the Swift
//! calling convention's self register (`r13` on x86-64, `x20` on AArch64)
//! plus the value a `direct field offset` symbol points at:
//!
//! ```text
//! extern uint64_t direct_field_offset_for_Module_Owner_layout_in__HASH_Module_Layout;
//! uint64_t v7 = direct_field_offset_for_Module_Owner_layout_in__HASH_Module_Layout + r13;
//! uint64_t v13 = *(uint64_t*)&direct_field_offset_for_Module_Owner_members_in__HASH_Module_Members + *(uint64_t*)(rsp - 0x68);
//! ```
//!
//! This module proves, from the function's HIR and the name tables, which
//! offset symbols are stored properties of the function's own class, which
//! value is the method's `self`, and which frame slots or locals hold a
//! copy of it. It then rewrites the emitted lines:
//!
//! * **Owner.** The function's own Swift symbol names a class (`Module.Owner`
//!   from `Module.Owner.method(...)`, a nested type `Outer.Inner`, never a
//!   free function, closure or merged function). The field offset at the
//!   constant address is answered by `CalleeSource::data_swift_field` from
//!   the symbol's own `vpWvd` mangling; its module and owner path must equal
//!   the function's, it must not be generic (`Box<Item>`), and the copy
//!   the emitter printed (`direct_field_offset_for_..._in__HASH_...`) must
//!   carry the same owner run and property.
//! * **Self base.** The register at entry (`r13` / `x20`) is `self`; a
//!   frame slot (`rsp - 0x68`, `sp - 0x8`) the function stores `self` into
//!   and never writes otherwise is a copy of it; a local assigned only
//!   from such a load (`v70 = *(uint64_t*)(rsp - 0x68)`) is a copy too.
//!   Anything the function may have overwritten is not a copy.
//! * **Access.** An addition of an owned offset (`sym`, `&sym`,
//!   `*(uint64_t*)&sym`) and a self base, in either order, becomes
//!   `self.<field>`. The surrounding dereference or cast keeps its width:
//!   `*(uint8_t*)(x20 + *(uint64_t*)&sym)` becomes
//!   `*(uint8_t*)(self.visible)`; the field access is the same address
//!   computation with the symbol's own property name.
//!
//! Rewritten tokens keep the provenance of the C tokens they replace: the
//! replacement carries the origin of each covered token (extra origins as
//! zero-length tokens at the same position), so every instruction the
//! emitted C cited stays cited. Anything not proved (another class's
//! offset, a static method, a register overwritten before the access, an
//! offset slot the function writes) is left byte for byte as printed.
//!
//! The pass is pure and total: no input panics, overlong or malformed text
//! is returned unchanged. It is gated by the caller (the Objective-C source
//! layer); no old profile calls it.

use super::SourceLine;
use super::calls::CalleeSource;
use super::hir::{Function as HirFunction, Op, ValueId, VarId};
use super::origin::{Basis, OriginId};
use super::tokens::{EntityRef, Token, TokenKind};
use crate::ir::BinaryOp;
use crate::ssa::Variable;
use crate::swift_names::{self, SwiftFieldOffset, SwiftNameKind, SwiftSymbol};
use std::collections::{BTreeMap, BTreeSet};

/// Longest identifier a property name may have to be printed after `self.`.
const MAX_MEMBER: usize = 160;

/// The class a Swift function belongs to, read from its own symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftFunctionOwner {
    /// The Swift module of the symbol (`Module`).
    pub module: String,
    /// The owner path without the module (`Owner`, `Outer.Inner`), as the
    /// class's stored property symbols spell it.
    pub owner: String,
    /// Whether the function is a method of that class (`Module.Owner.method`).
    /// A free function or a closure has no class of its own.
    pub method: bool,
    /// Whether the function is static (`static Module.Owner.method`).
    pub is_static: bool,
    /// The function's own path without the module (`Owner.method`).
    pub path: String,
}

impl SwiftFunctionOwner {
    /// Whether `field` is a stored property of this function's class. A
    /// generic owner is never matched by its short name, and a static
    /// method's `self` is the type, not an instance.
    pub fn owns(&self, field: &SwiftFieldOffset) -> bool {
        self.owns_any()
            && !field.generic
            && field.module == self.module
            && field.owner == self.owner
    }

    /// Whether the function may own stored properties of its class at all.
    fn owns_any(&self) -> bool {
        self.method && !self.is_static && !self.owner.is_empty() && !self.module.is_empty()
    }

    /// The owner run the class's own offset symbols print after the
    /// `direct_field_offset_for_` prefix: module and owner path joined by
    /// `_` (`Module_Owner`, `Module_Outer_Inner`).
    pub fn owner_run(&self) -> String {
        format!("{}_{}", self.module, self.owner.replace('.', "_"))
    }
}

/// The owner a parsed Swift function symbol names; `method` tells whether
/// the symbol's context is the class of a method.
fn symbol_owner(symbol: &SwiftSymbol, method: bool) -> Option<SwiftFunctionOwner> {
    if symbol.module.is_empty() {
        return None;
    }
    if method && symbol.context.is_empty() {
        return None;
    }
    Some(SwiftFunctionOwner {
        module: symbol.module.clone(),
        owner: symbol.context.join("."),
        method,
        is_static: symbol.is_static,
        path: symbol.path.clone(),
    })
}

/// The class a Swift function belongs to, from its raw symbol (`_$s...`) or
/// a printed demangled name (`Module.Owner.method(...) -> ...`).
///
/// The owner is the whole context of the demangled entity: for a method of
/// `Module.Owner` it is `Owner`, for one of a nested type `Outer.Inner`,
/// and for a type method (`static Module.Owner.method`) the same with
/// `is_static` set. A free function is not a method; a closure's context is
/// the function that contains it, not the class its captured `self` came
/// from, so [`SwiftFunctionOwner::owns`] answers no for closures and
/// merged functions. `init` and `deinit` are methods of their class.
pub fn function_owner(text: &str) -> Option<SwiftFunctionOwner> {
    let text = text.trim();
    if text.is_empty() || text.len() > swift_names::MAX_SYMBOL_BYTES {
        return None;
    }
    let symbol = if swift_names::is_swift_symbol(text) {
        swift_names::function(text)?
    } else {
        swift_names::parse_function_name(text)?
    };
    match symbol.kind {
        SwiftNameKind::Function
        | SwiftNameKind::Initializer
        | SwiftNameKind::Deinitializer
        | SwiftNameKind::Accessor => symbol_owner(&symbol, true),
        SwiftNameKind::Thunk | SwiftNameKind::Closure => {
            // A thunk (`@objc`, dispatch, partial apply forwarder) keeps the
            // symbol's own path and context: a forwarder of a method still
            // names the method, whose context is the class. A closure's
            // context is its parent function, not its class.
            let base = symbol
                .name
                .strip_suffix(".forwarder")
                .unwrap_or(&symbol.name);
            if base.starts_with("closure") || symbol.name.ends_with(".merged") {
                return None;
            }
            symbol_owner(&symbol, !symbol.context.is_empty())
        }
        _ => None,
    }
}

/// The stored property a field offset symbol names, from a raw Swift symbol
/// (`_$s...vpWvd`) or the demangled `direct field offset for ...` text.
pub fn field_offset_of(text: &str) -> Option<SwiftFieldOffset> {
    swift_names::field_offset(text)
}

/// The stored property an identifier printed for a field offset symbol
/// names: `direct_field_offset_for_Owner_property_in__HASH_Type`.
///
/// The printed identifier is lossy (see [`swift_names::SwiftFieldOffsetDisplay`]):
/// the owner comes back as an `_`-joined run. `module`, when given, is the
/// module the run must begin with. The returned owner is the rest of the
/// run (`Owner`, `Outer_Inner`), `type_path` the module-qualified spelling,
/// and `field_type` the printed type after the discriminator with `.` for
/// `_`. `generic` is false and `short_name` is the run's last component:
/// the identifier cannot tell a generic owner or a dotted nested path from
/// one type name.
pub fn field_offset_of_identifier(text: &str, module: Option<&str>) -> Option<SwiftFieldOffset> {
    swift_names::field_offset_identifier(text, module)
}

/// A Swift property name usable after `self.`: ASCII identifier characters,
/// not starting with a digit, and not a keyword that could change the
/// meaning of the access.
fn member_identifier(field: &str) -> Option<&str> {
    const KEYWORDS: [&str; 29] = [
        "associatedtype",
        "class",
        "deinit",
        "enum",
        "extension",
        "fileprivate",
        "func",
        "import",
        "init",
        "inout",
        "internal",
        "let",
        "open",
        "operator",
        "private",
        "protocol",
        "public",
        "static",
        "struct",
        "subscript",
        "typealias",
        "var",
        "break",
        "case",
        "continue",
        "default",
        "defer",
        "do",
        "else",
    ];
    if field.is_empty() || field.len() > MAX_MEMBER || field.starts_with("__") {
        return None;
    }
    let mut chars = field.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    if KEYWORDS.contains(&field) {
        return None;
    }
    Some(field)
}

/// The register that carries a Swift method's `self` for a graph
/// architecture (`x86_64` → `r13`, `aarch64`/`arm64e` → `x20`). `None` for
/// any other architecture.
pub fn self_register(architecture: &str) -> Option<&'static str> {
    match architecture {
        "x86_64" => Some("r13"),
        "aarch64" | "arm64" | "arm64e" => Some("x20"),
        _ => None,
    }
}

/// The stack pointer register name for an architecture.
fn stack_pointer(architecture: &str) -> Option<&'static str> {
    match architecture {
        "x86_64" => Some("rsp"),
        "aarch64" | "arm64" | "arm64e" => Some("sp"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Evidence: self register, copied slots/locals, and owned field offsets
// ---------------------------------------------------------------------------

/// One stored property of the function's own class, at the data address of
/// its field offset symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftFieldInfo {
    /// The data address of the `vpWvd` symbol (the slot holding the offset).
    pub address: u64,
    /// The identifier the emitter prints for the address
    /// (`direct_field_offset_for_Owner_field_in__HASH_Type`).
    pub printed: String,
    /// The property name from the symbol's own mangling.
    pub field: String,
    /// The declared type with the `__C.` module prefix removed.
    pub field_type: String,
}

/// What a Swift method's `self` is, proved from its HIR and name tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftSelfEvidence {
    /// The class of the function's own Swift symbol.
    pub owner: SwiftFunctionOwner,
    /// The register that holds `self` at entry (`r13` / `x20`).
    pub register: &'static str,
    /// Byte offsets from the stack pointer at entry of frame slots the
    /// function stores `self` into and never writes otherwise.
    pub spill_offsets: Vec<i64>,
    /// Local variables assigned only from loading one of those slots (or
    /// the self register itself): printed names that are copies of `self`.
    pub self_copies: BTreeSet<String>,
    /// Stored properties of the function's class, by data address.
    pub fields: BTreeMap<u64, SwiftFieldInfo>,
    /// The printed identifier of each field's offset symbol, to the field.
    pub printed: BTreeMap<String, String>,
}

impl SwiftSelfEvidence {
    /// The field name when `identifier` is the printed field offset symbol
    /// of a stored property of this function's class.
    pub fn owns_identifier(&self, identifier: &str) -> Option<&str> {
        self.printed.get(identifier).map(String::as_str)
    }

    /// Whether `base` is a printed expression that is the method's `self`:
    /// its entry register, a reload of a frame slot that holds `self`
    /// (`*(uint64_t*)(rsp - 0x68)`), or a local that only holds such a
    /// value.
    pub fn is_self_base(&self, base: &str) -> bool {
        let base = base.trim();
        if base == self.register {
            return true;
        }
        if let Some(inner) = base
            .strip_prefix("*(uint64_t*)(")
            .and_then(|rest| rest.strip_suffix(')'))
            && let Some(offset) = frame_offset(inner)
        {
            return self.spill_offsets.contains(&offset);
        }
        self.self_copies.contains(base)
    }
}

/// `rsp - 0x68` / `sp + 0x8` / `sp` → the byte offset from the stack
/// pointer at entry, when it is the stack pointer plus or minus a constant.
fn frame_offset(inner: &str) -> Option<i64> {
    let inner = inner.trim();
    let (base, rest) = match inner.split_once(char::is_whitespace) {
        Some((base, rest)) => (base, Some(rest.trim())),
        None => (inner, None),
    };
    if base != "rsp" && base != "sp" {
        return None;
    }
    let Some(rest) = rest else {
        return Some(0);
    };
    let (sign, number) = match rest.split_once(char::is_whitespace) {
        Some((sign, number)) => (sign, number.trim()),
        None => {
            // `sp-0x8` without spaces.
            if let Some(number) = rest.strip_prefix('-') {
                ("-", number.trim())
            } else if let Some(number) = rest.strip_prefix('+') {
                ("+", number.trim())
            } else {
                return None;
            }
        }
    };
    let value = parse_number(number)?;
    match sign {
        "-" => Some(-value),
        "+" => Some(value),
        _ => None,
    }
}

fn parse_number(text: &str) -> Option<i64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(hex) = text.strip_prefix("-0x") {
        i64::from_str_radix(hex, 16).ok().map(|v| -v)
    } else {
        text.parse::<i64>().ok()
    }
}

/// Read the value a variable holds at entry (`LiveIn`) or a single
/// extension of it.
fn entry_var(function: &HirFunction, id: ValueId, depth: u8) -> Option<VarId> {
    if depth == 0 {
        return None;
    }
    match &function.values.get(id as usize)?.op {
        Op::LiveIn(var) => Some(*var),
        Op::Ext { v, .. } => entry_var(function, *v, depth - 1),
        _ => None,
    }
}

/// The integer constant a value holds, through extensions and phi inputs
/// that agree.
fn const_value(function: &HirFunction, id: ValueId, depth: u8) -> Option<i128> {
    if depth == 0 {
        return None;
    }
    let value = function.values.get(id as usize)?;
    let truncate = |v: i128| -> i128 {
        if value.bits >= 127 {
            v
        } else {
            let mask = (1i128 << value.bits) - 1;
            v & mask
        }
    };
    match &value.op {
        Op::Const(c) => Some(truncate(c.get() as i128)),
        Op::Ext { v, .. } => {
            let inner = const_value(function, *v, depth - 1)?;
            let inner_bits = function.values.get(*v as usize)?.bits;
            let masked = if inner_bits >= 127 {
                inner
            } else {
                inner & ((1i128 << inner_bits) - 1)
            };
            Some(truncate(masked))
        }
        Op::Phi { inputs, .. } if !inputs.is_empty() => {
            let mut found: Option<i128> = None;
            for &(_, input) in inputs.iter() {
                let k = const_value(function, input, depth - 1)?;
                if found.is_some_and(|previous| previous != k) {
                    return None;
                }
                found = Some(k);
            }
            found
        }
        _ => None,
    }
}

/// Whether `id` has the same value as `wanted`: itself, an extension, or a
/// phi whose inputs all do.
fn same_value(function: &HirFunction, id: ValueId, wanted: ValueId, depth: u8) -> bool {
    if id == wanted {
        return true;
    }
    if depth == 0 {
        return false;
    }
    match &function.values.get(id as usize).map(|v| &v.op) {
        Some(Op::Ext { v, .. }) => same_value(function, *v, wanted, depth - 1),
        Some(Op::Phi { inputs, .. }) if !inputs.is_empty() => inputs
            .iter()
            .all(|&(_, input)| same_value(function, input, wanted, depth - 1)),
        _ => false,
    }
}

/// The stack pointer offset an address value designates, when it is the
/// stack pointer at entry plus (or minus) a constant.
fn address_stack_offset(
    function: &HirFunction,
    addr: ValueId,
    stack_var: VarId,
    depth: u8,
) -> Option<i64> {
    if depth == 0 {
        return None;
    }
    let value = function.values.get(addr as usize)?;
    match &value.op {
        Op::Ext { v, .. } => address_stack_offset(function, *v, stack_var, depth - 1),
        Op::Bin(BinaryOp::Add, a, b) => {
            let (base, constant) =
                match (const_value(function, *a, 8), const_value(function, *b, 8)) {
                    (Some(k), None) => (*b, k),
                    (None, Some(k)) => (*a, k),
                    _ => return None,
                };
            (entry_var(function, base, 8) == Some(stack_var)).then_some(constant as i64)
        }
        Op::LiveIn(var) if *var == stack_var => Some(0),
        _ => None,
    }
}

/// The entry variable of the register named `root`, if the function has
/// one.
fn register_var(function: &HirFunction, root_name: &str) -> Option<VarId> {
    function
        .vars
        .iter()
        .position(|var| {
            matches!(&var.variable, Variable::Register { root } if root.as_str() == root_name)
        })
        .map(|index| index as VarId)
}

/// The value reading the register `root` at entry: its `LiveIn`, or an
/// extension of it.
fn register_entry_value(function: &HirFunction, var: VarId) -> Option<ValueId> {
    for (index, value) in function.values.iter().enumerate() {
        if matches!(&value.op, Op::LiveIn(v) if *v == var) {
            return Some(index as ValueId);
        }
    }
    for (index, value) in function.values.iter().enumerate() {
        if let Op::Ext { v, .. } = &value.op
            && matches!(
                function.values.get(*v as usize).map(|value| &value.op),
                Some(Op::LiveIn(x)) if *x == var
            )
        {
            return Some(index as ValueId);
        }
    }
    None
}

/// Build the evidence for `function`: the class from `entry_symbol`, the
/// self register of `architecture` (`""` infers it from the function's
/// register variables), the spill slots never overwritten with another
/// value, and the field offsets of the function's class.
///
/// Returns `None` when the symbol is not a Swift method of a class, the
/// architecture is not one the pass knows, the function has no self
/// register value at entry, or it has no owned field offset.
pub fn evidence(
    function: &HirFunction,
    entry_symbol: &str,
    architecture: &str,
    callees: &dyn CalleeSource,
) -> Option<SwiftSelfEvidence> {
    let owner = function_owner(entry_symbol)?;
    if !owner.owns_any() {
        return None;
    }
    let (architecture, register) = match self_register(architecture) {
        Some(register) => (architecture, register),
        None if architecture.is_empty() => {
            if register_var(function, "r13").is_some() {
                ("x86_64", "r13")
            } else if register_var(function, "x20").is_some() {
                ("aarch64", "x20")
            } else {
                return None;
            }
        }
        None => return None,
    };
    let _ = architecture;
    let self_var = register_var(function, register)?;
    let self_value = register_entry_value(function, self_var)?;
    let stack_root = stack_pointer(if register == "r13" {
        "x86_64"
    } else {
        "aarch64"
    })?;
    let stack_var = register_var(function, stack_root);

    // Frame slots whose every store writes `self`.
    let mut slots: BTreeMap<i64, bool> = BTreeMap::new();
    for value in &function.values {
        if let Op::Store { addr, v, .. } = &value.op
            && let Some(stack_var) = stack_var
            && let Some(offset) = address_stack_offset(function, *addr, stack_var, 8)
        {
            let stores_self = same_value(function, *v, self_value, 8)
                || entry_var(function, *v, 8) == Some(self_var);
            slots
                .entry(offset)
                .and_modify(|ok| *ok = *ok && stores_self)
                .or_insert(stores_self);
        }
    }
    let spill_offsets: Vec<i64> = slots
        .into_iter()
        .filter_map(|(offset, stores_self)| (stores_self && offset != 0).then_some(offset))
        .collect();

    let fields = field_constants(function, &owner, callees);
    if fields.is_empty() {
        return None;
    }
    let mut printed = BTreeMap::new();
    for info in fields.values() {
        printed.insert(info.printed.clone(), info.field.clone());
    }
    Some(SwiftSelfEvidence {
        owner,
        register,
        spill_offsets,
        self_copies: BTreeSet::new(),
        fields,
        printed,
    })
}

/// [`evidence`] with the emitted lines scanned for locals that are copies
/// of `self`: a local assigned only from the self register, a reload of a
/// self spill slot, or another such local. A local assigned anything else
/// anywhere in the function is not a copy.
pub fn evidence_with_lines(
    function: &HirFunction,
    entry_symbol: &str,
    architecture: &str,
    callees: &dyn CalleeSource,
    lines: &[SourceLine],
) -> Option<SwiftSelfEvidence> {
    let mut evidence = evidence(function, entry_symbol, architecture, callees)?;
    let mut copies: BTreeSet<String> = BTreeSet::new();
    let mut tainted: BTreeSet<String> = BTreeSet::new();
    // Two rounds: a copy may be assigned from a copy printed on an earlier
    // line. Three passes cover the emitter's local chains.
    for _ in 0..3 {
        for line in lines {
            let text = line.text.as_str();
            let Some((name, rhs)) = assignment_parts(text) else {
                continue;
            };
            let rhs = strip_trailing_comment(rhs);
            let from_self = evidence.is_self_base(&rhs) || copies.contains(rhs.trim());
            if from_self {
                copies.insert(name.to_owned());
            } else {
                tainted.insert(name.to_owned());
            }
        }
    }
    for name in &tainted {
        copies.remove(name);
    }
    evidence.self_copies = copies;
    Some(evidence)
}

/// Split a simple statement `[type ...] name = value;` into the assigned
/// local `name` and the right-hand side, when the left side is one
/// identifier (after any type or `*` prefix).
fn assignment_parts(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim();
    if trimmed.starts_with("//") || trimmed.starts_with("if ") || trimmed.starts_with("while ") {
        return None;
    }
    let body = trimmed.strip_suffix(';').unwrap_or(trimmed).trim_end();
    let (lhs, rhs) = body.split_once('=')?;
    if rhs.starts_with('=') || lhs.ends_with('!') || lhs.ends_with('<') || lhs.ends_with('>') {
        return None;
    }
    if lhs.contains('(') || lhs.contains('[') {
        return None;
    }
    let name = lhs.split_whitespace().last()?;
    let name = name.trim_start_matches('*');
    if !is_identifier(name) {
        return None;
    }
    Some((name, rhs))
}

fn strip_trailing_comment(rhs: &str) -> String {
    match rhs.split_once("/*") {
        Some((before, _)) => before.trim().to_owned(),
        None => rhs.trim().to_owned(),
    }
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The typed constants of `function` whose address the callee table names
/// as a stored-property offset of `owner`'s class, with the exact printed
/// identifier the emitter uses for the address.
fn field_constants(
    function: &HirFunction,
    owner: &SwiftFunctionOwner,
    callees: &dyn CalleeSource,
) -> BTreeMap<u64, SwiftFieldInfo> {
    let mut fields = BTreeMap::new();
    if !owner.owns_any() {
        return fields;
    }
    let run = owner.owner_run();
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for value in &function.values {
        let Op::Const(constant) = &value.op else {
            continue;
        };
        if value.bits != 64 {
            continue;
        }
        let address = constant.get() as u64;
        if !seen.insert(address) {
            continue;
        }
        let Some(field) = callees.data_swift_field(address) else {
            continue;
        };
        if !owner.owns(&field) || member_identifier(&field.field).is_none() {
            continue;
        }
        // The identifier the emitter prints for the address: the readable
        // offset identifier when the data name is that spelling, or the
        // table's printed name. The printed run must be this class's own.
        let printed = callees
            .data_name(address)
            .filter(|name| name.starts_with("direct_field_offset_for_"))
            .or_else(|| {
                swift_names::field_offset_display(&field.c_name)
                    .is_some()
                    .then(|| field.c_name.clone())
            });
        let Some(printed) = printed else {
            continue;
        };
        let Some(display) = swift_names::field_offset_display(&printed) else {
            continue;
        };
        if display.owner_run != run || display.field != field.field {
            continue;
        }
        fields.insert(
            address,
            SwiftFieldInfo {
                address,
                printed,
                field: field.field,
                field_type: field.field_type,
            },
        );
    }
    fields
}

// ---------------------------------------------------------------------------
// Access detection in emitted text
// ---------------------------------------------------------------------------

/// One `self.<field>` access found in an emitted line: byte range
/// `start..end` of the C expression to replace and the Swift replacement
/// `self.<field>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfFieldAccess {
    /// Byte offset where the offset expression starts (`&` or
    /// `*(uint64_t*)&` included when present).
    pub start: usize,
    /// Byte offset just past the expression (`base` included).
    pub end: usize,
    /// The replacement text `self.<field>`.
    pub replacement: String,
    /// The printed field offset identifier the expression read.
    pub symbol: String,
    /// The property name.
    pub field: String,
}

/// Find every proved `self.<field>` access in an emitted line.
///
/// An access is the addition (`+`, either order) of an owned field offset
/// symbol (`sym`, `&sym` or `*(uint64_t*)&sym`, with optional spaces in the
/// cast) and a self base: the self register, a reload of a self spill slot
/// (`*(uint64_t*)(rsp - 0x68)`), or a local that only holds one. A field
/// offset of another class, a base that is not proved `self`, and a symbol
/// not in the evidence give nothing.
pub fn self_field_accesses(text: &str, evidence: &SwiftSelfEvidence) -> Vec<SelfFieldAccess> {
    let mut accesses = Vec::new();
    let bytes = text.as_bytes();
    let needle = "direct_field_offset_for_";
    let mut search = 0usize;
    while let Some(found) = text[search..].find(needle) {
        let start = search + found;
        search = start + needle.len();
        if start > 0 && is_ident_byte(bytes[start - 1]) {
            continue;
        }
        let mut id_end = start;
        while id_end < bytes.len() && is_ident_byte(bytes[id_end]) {
            id_end += 1;
        }
        let identifier = &text[start..id_end];
        let Some(field) = evidence.owns_identifier(identifier) else {
            continue;
        };
        let field = field.to_owned();
        // The full offset operand: an optional address-of/load prefix.
        let off_start = offset_prefix_start(text, start);
        // Try `offset + base`.
        if let Some((_, base_end)) = base_after_plus(text, id_end, evidence) {
            accesses.push(SelfFieldAccess {
                start: off_start,
                end: base_end,
                replacement: format!("self.{field}"),
                symbol: identifier.to_owned(),
                field,
            });
            search = base_end;
            continue;
        }
        // Try `base + offset`.
        if let Some(base_start) = base_before_plus(text, off_start, evidence) {
            accesses.push(SelfFieldAccess {
                start: base_start,
                end: id_end,
                replacement: format!("self.{field}"),
                symbol: identifier.to_owned(),
                field,
            });
            search = id_end;
        }
    }
    accesses
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The start of the offset operand ending at the identifier: includes a
/// preceding `&`, `*(uint64_t*)&` (spaces inside allowed) or
/// `(uint64_t)&`.
fn offset_prefix_start(text: &str, identifier_start: usize) -> usize {
    let before = &text[..identifier_start];
    for prefix in ["*(uint64_t*)&", "(uint64_t)&", "&"] {
        if before.ends_with(prefix) {
            return identifier_start - prefix.len();
        }
    }
    // Allow spaces between the cast, `*`/`&` pieces the emitter may print
    // (`*(uint64_t *) &sym`).
    let trimmed = before.trim_end();
    if trimmed.ends_with('&') {
        let amp = trimmed.len() - 1;
        let cast = trimmed[..amp].trim_end();
        if cast.ends_with("*)") {
            if let Some(open) = cast.rfind("(uint64_t") {
                return open;
            }
        }
        if cast.ends_with("(uint64_t)") {
            return cast.len() - "(uint64_t)".len();
        }
        return amp;
    }
    identifier_start
}

/// Match a self base starting at or after `pos` (after a `+`): returns
/// `(base_start, base_end)`. The base is the self register, a reload
/// `*(uint64_t*)(...)` of a self spill slot, or a proved local copy.
fn match_base_at(text: &str, pos: usize, evidence: &SwiftSelfEvidence) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut at = pos;
    while at < bytes.len() && bytes[at] == b' ' {
        at += 1;
    }
    let start = at;
    // A reload: `*(uint64_t*)(...)`.
    if text[start..].starts_with("*(uint64_t*)(") {
        let open = start + "*(uint64_t*)".len();
        let mut depth = 0usize;
        let mut index = open;
        while index < bytes.len() {
            match bytes[index] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        let end = index + 1;
                        if evidence.is_self_base(&text[start..end]) {
                            return Some((start, end));
                        }
                        return None;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        return None;
    }
    // A register or local identifier.
    if start < bytes.len() && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
        let mut end = start;
        while end < bytes.len() && is_ident_byte(bytes[end]) {
            end += 1;
        }
        if evidence.is_self_base(&text[start..end]) {
            return Some((start, end));
        }
    }
    None
}

/// After the offset identifier (and optional spaces), a `+` followed by a
/// self base: returns `(base_start, base_end)`.
fn base_after_plus(
    text: &str,
    id_end: usize,
    evidence: &SwiftSelfEvidence,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut at = id_end;
    while at < bytes.len() && bytes[at] == b' ' {
        at += 1;
    }
    if at >= bytes.len() || bytes[at] != b'+' {
        return None;
    }
    match_base_at(text, at + 1, evidence)
}

/// Before the offset operand, a self base and `+`: returns `base_start`.
fn base_before_plus(text: &str, off_start: usize, evidence: &SwiftSelfEvidence) -> Option<usize> {
    let head = text[..off_start].trim_end();
    let head = head.strip_suffix('+')?.trim_end();
    let bytes = head.as_bytes();
    if evidence.is_self_base(head) {
        return Some(head.len() - head.trim_start().len());
    }
    // Identifier at the end.
    if !bytes.is_empty() && is_ident_byte(bytes[bytes.len() - 1]) {
        let mut start = bytes.len();
        while start > 0 && is_ident_byte(bytes[start - 1]) {
            start -= 1;
        }
        let candidate = &head[start..];
        if evidence.is_self_base(candidate) {
            return Some(start);
        }
    }
    // A reload `*(uint64_t*)(...)` ending at the end.
    if head.ends_with(')') {
        let mut depth = 0usize;
        let mut index = bytes.len();
        while index > 0 {
            index -= 1;
            match bytes[index] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        let open = index;
                        let cast_end = open;
                        let cast = head[..cast_end].trim_end();
                        if let Some(start) = cast.strip_suffix("*(uint64_t*)") {
                            let start = start.len();
                            if evidence.is_self_base(&head[start..]) {
                                return Some(start);
                            }
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Rewriting emitted lines, keeping provenance
// ---------------------------------------------------------------------------

/// What one rewritten line changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfFieldChange {
    /// Index into the rewritten lines.
    pub line: usize,
    /// The printed identifier of the offset symbol the line read.
    pub symbol: String,
    /// The property name printed after `self.`.
    pub field: String,
    /// How many `self.<field>` accesses replaced the offset expression.
    pub accesses: usize,
    /// The line text before the rewrite.
    pub before: String,
    /// The line text after the rewrite.
    pub after: String,
}

/// Rewrite one emitted line's text and tokens, replacing each proved
/// access with `self.<field>`. Returns `None` when nothing changed.
///
/// Tokens covered by a replacement are dropped from their positions; the
/// replacement's two tokens (`self` as `Keyword`, `.field` as `Field`)
/// carry the origins the covered tokens had, with any further origin as a
/// zero-length token at the same position so every cited instruction stays
/// cited. The `EntityRef::Address` of the offset symbol token stays on the
/// `.field` token. Tokens after a replacement shift by the text delta.
pub fn rewrite_line(line: &SourceLine, evidence: &SwiftSelfEvidence) -> Option<SourceLine> {
    let accesses = self_field_accesses(&line.text, evidence);
    if accesses.is_empty() {
        return None;
    }
    let original = line.text.as_str();
    let mut out = String::with_capacity(original.len());
    let mut tokens: Vec<Token> = Vec::with_capacity(line.tokens.len() + accesses.len() * 2);
    let mut cursor = 0usize;
    let mut token_cursor = 0usize;
    for access in &accesses {
        if access.start < cursor || access.end > original.len() {
            continue;
        }
        out.push_str(&original[cursor..access.start]);
        let new_start = out.len() as u32;
        let replacement = access.replacement.as_str();
        let dot = replacement.find('.').unwrap_or(0);
        let self_text = &replacement[..dot];
        let field_text = &replacement[dot..];
        // Covered tokens: those overlapping `start..end` of the original.
        let mut covered_first: Option<OriginId> = None;
        let mut covered_basis: Basis = Basis::Derived;
        let mut extra: Vec<(OriginId, Basis, bool)> = Vec::new();
        let mut field_entity: Option<EntityRef> = None;
        let mut truncated = false;
        let mut assumption = None;
        while token_cursor < line.tokens.len() {
            let token = &line.tokens[token_cursor];
            let ts = token.start as usize;
            let te = ts + token.len as usize;
            if te > access.start && ts < access.end {
                if covered_first.is_none() {
                    covered_first = Some(token.origin);
                    covered_basis = token.basis;
                } else if Some(token.origin) != covered_first {
                    if token.basis == Basis::Observed {
                        covered_basis = Basis::Observed;
                    }
                    extra.push((token.origin, token.basis, token.origin_truncated));
                }
                truncated |= token.origin_truncated;
                if token.assumption.is_some() && assumption.is_none() {
                    assumption = token.assumption;
                }
                // The offset symbol token carries the address entity (the
                // emitter may include the leading `&` in the same token).
                let token_text = original.get(ts..te).unwrap_or_default();
                if token_text.contains("direct_field_offset_for_") && token.entity.is_some() {
                    field_entity = token.entity;
                }
                if te <= access.end {
                    token_cursor += 1;
                    continue;
                }
                // A token that extends beyond the access (`)` etc.) stays
                // after it; record its origin as covered first only once.
                break;
            }
            if te <= access.start {
                // Token entirely before: copy with its shifted position.
                tokens.push(shift_token(token, new_start as i32 - access.start as i32));
                token_cursor += 1;
                continue;
            }
            break;
        }
        let first_origin = covered_first.unwrap_or(0);
        if dot > 0 {
            tokens.push(Token {
                start: new_start,
                len: self_text.len() as u16,
                kind: TokenKind::Keyword,
                origin: extra.first().map_or(first_origin, |e| e.0),
                basis: covered_basis,
                origin_truncated: truncated,
                entity: None,
                assumption: None,
            });
        }
        tokens.push(Token {
            start: new_start + self_text.len() as u32,
            len: field_text.len() as u16,
            kind: TokenKind::Field,
            origin: first_origin,
            basis: covered_basis,
            origin_truncated: truncated,
            entity: field_entity,
            assumption,
        });
        for (origin, basis, trunc) in extra {
            tokens.push(Token {
                start: new_start,
                len: 0,
                kind: TokenKind::Unknown,
                origin,
                basis,
                origin_truncated: trunc,
                entity: None,
                assumption: None,
            });
        }
        out.push_str(replacement);
        cursor = access.end;
    }
    if cursor < original.len() {
        out.push_str(&original[cursor..]);
    }
    // Tokens after the last access: shift by the total delta.
    let delta = out.len() as i32 - original.len() as i32;
    while token_cursor < line.tokens.len() {
        let token = &line.tokens[token_cursor];
        tokens.push(shift_token(token, delta));
        token_cursor += 1;
    }
    // Recompute token starts from the text for non-access tokens that were
    // shifted per-access above: a simple linear rebase by matching text.
    // (The per-access shift above positioned tokens in `out`.)
    let mut fixed = SourceLine {
        text: out,
        source: line.source.clone(),
        call_sites: line.call_sites.clone(),
        stack_accesses: line.stack_accesses.clone(),
        tokens,
    };
    rebase_tokens(&mut fixed);
    Some(fixed)
}

fn shift_token(token: &Token, delta: i32) -> Token {
    let start = (token.start as i64 + delta as i64).max(0) as u32;
    Token {
        start,
        len: token.len,
        kind: token.kind,
        origin: token.origin,
        basis: token.basis,
        origin_truncated: token.origin_truncated,
        entity: token.entity,
        assumption: token.assumption,
    }
}

/// Make every token's `start`/`len` agree with the rewritten text: a token
/// whose recorded span no longer matches the text is clamped to the line.
fn rebase_tokens(line: &mut SourceLine) {
    let len = line.text.len() as u32;
    for token in &mut line.tokens {
        if token.start > len {
            token.start = len;
        }
        let end = token.start.saturating_add(u32::from(token.len)).min(len);
        token.len = (end - token.start).min(u32::from(u16::MAX)) as u16;
    }
}

/// Rewrite every line of `lines` in place, returning what changed.
///
/// Lines without a proved access are untouched (not even rebuilt). The
/// provenance bound is preserved: the text is cited by the same origins.
pub fn rewrite_lines(
    lines: &mut Vec<SourceLine>,
    evidence: &SwiftSelfEvidence,
) -> Vec<SelfFieldChange> {
    let mut changes = Vec::new();
    for (index, line) in lines.iter_mut().enumerate() {
        let accesses = self_field_accesses(&line.text, evidence);
        if accesses.is_empty() {
            continue;
        }
        let before = line.text.clone();
        let Some(rewritten) = rewrite_line(line, evidence) else {
            continue;
        };
        // Record one change per access (the line may hold several, each
        // with its own symbol; the first is the line's summary).
        for access in &accesses {
            changes.push(SelfFieldChange {
                line: index,
                symbol: access.symbol.clone(),
                field: access.field.clone(),
                accesses: accesses.len(),
                before: before.clone(),
                after: rewritten.text.clone(),
            });
        }
        *line = rewritten;
    }
    changes
}

/// The public convenience answer: `self.<field>` for a printed field
/// offset symbol when the function's own symbol names the same class and
/// the base register is proved to be `self`.
///
/// `field_symbol_name` is the identifier the emitter printed
/// (`direct_field_offset_for_Owner_field_in__HASH_Type`) or a raw `vpWvd`
/// symbol. `function_raw_or_name` is the function's raw symbol or demangled
/// name. `base_is_self` is the caller's proof that the register the offset
/// is added to is the method's self register (evidence from the function's
/// HIR, e.g. [`evidence`]).
pub fn field_access(
    field_symbol_name: &str,
    function_raw_or_name: Option<&str>,
    base_is_self: bool,
) -> Option<String> {
    if !base_is_self {
        return None;
    }
    let function = function_raw_or_name?;
    let owner = function_owner(function)?;
    if !owner.owns_any() {
        return None;
    }
    let (owner_run, field) = match swift_names::field_offset_display(field_symbol_name) {
        Some(display) => (display.owner_run, display.field),
        None => {
            let raw = swift_names::field_offset(field_symbol_name)?;
            if raw.generic {
                return None;
            }
            (
                format!("{}_{}", raw.module, raw.owner.replace('.', "_")),
                raw.field,
            )
        }
    };
    if owner_run != owner.owner_run() {
        return None;
    }
    let field = member_identifier(&field)?;
    Some(format!("self.{field}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence_fixture() -> SwiftSelfEvidence {
        let owner = function_owner("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF").unwrap();
        let mut fields = BTreeMap::new();
        let mut printed = BTreeMap::new();
        let layout = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        fields.insert(
            0x1000,
            SwiftFieldInfo {
                address: 0x1000,
                printed: layout.to_owned(),
                field: "layout".to_owned(),
                field_type: "FixtureApp.LaunchLayout".to_owned(),
            },
        );
        fields.insert(
            0x1008,
            SwiftFieldInfo {
                address: 0x1008,
                printed: "direct_field_offset_for_FixtureApp_AppDelegate_members_in__0123456789ABCDEF0123456789ABCDEF_Swift_Dictionary".to_owned(),
                field: "members".to_owned(),
                field_type: "Swift.Dictionary".to_owned(),
            },
        );
        for info in fields.values() {
            printed.insert(info.printed.clone(), info.field.clone());
        }
        let mut self_copies = BTreeSet::new();
        self_copies.insert("v70".to_owned());
        SwiftSelfEvidence {
            owner,
            register: "r13",
            spill_offsets: vec![-0x68],
            self_copies,
            fields,
            printed,
        }
    }

    #[test]
    fn owner_comes_from_the_function_symbol() {
        let owner = function_owner("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF").unwrap();
        assert_eq!(owner.module, "FixtureApp");
        assert_eq!(owner.owner, "AppDelegate");
        assert!(owner.method);
        assert!(!owner.is_static);
        assert_eq!(owner.owner_run(), "FixtureApp_AppDelegate");

        let nested = function_owner("FixtureApp.Outer.Inner.run() -> ()").unwrap();
        assert_eq!(nested.owner, "Outer.Inner");
        assert_eq!(nested.owner_run(), "FixtureApp_Outer_Inner");

        let static_method = function_owner("_$s10FixtureApp11AppDelegateC4showyyFZ").unwrap();
        assert!(static_method.is_static);
        assert!(!static_method.owns_any());

        // Free functions and closures are not methods of a class.
        assert!(function_owner("_$s10FixtureApp8plainAddyS2i_SitF").is_none());
        let closure = function_owner("closure #1 () -> () in FixtureApp.AppDelegate.show() -> ()");
        assert!(closure.is_none());
        assert!(function_owner("main").is_none());
    }

    #[test]
    fn field_offsets_match_only_their_own_class() {
        let owner = function_owner("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF").unwrap();
        let layout = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        let display = swift_names::field_offset_display(layout).unwrap();
        assert_eq!(display.owner_run, "FixtureApp_AppDelegate");
        assert_eq!(display.field, "layout");
        assert_eq!(
            field_offset_of_identifier(layout, Some("FixtureApp"))
                .unwrap()
                .owner,
            "AppDelegate"
        );
        assert_eq!(
            field_access(
                layout,
                Some("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF"),
                true
            )
            .as_deref(),
            Some("self.layout")
        );
        let other = "direct_field_offset_for_FixtureApp_Other_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        assert!(
            field_access(
                other,
                Some("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF"),
                true
            )
            .is_none()
        );
        assert!(
            field_access(
                layout,
                Some("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF"),
                false
            )
            .is_none()
        );
        // A static method owns no instance field.
        assert!(
            field_access(layout, Some("_$s10FixtureApp11AppDelegateC4showyyFZ"), true).is_none()
        );
        // A raw vpWvd symbol parses to the same owner and property.
        assert_eq!(
            field_access(
                "$s10FixtureApp11AppDelegateC6layout10FixtureApp12LaunchLayoutVvpWvd",
                Some("_$s10FixtureApp11AppDelegateC14dissolveFolderyyF"),
                true
            )
            .as_deref(),
            Some("self.layout")
        );
        assert!(
            field_access(
                "$s10FixtureApp11AppDelegateC6layout10FixtureApp12LaunchLayoutVvpWvd",
                None,
                true
            )
            .is_none()
        );
        let raw = field_offset_of("_$s10FixtureApp11AppDelegateC6layout33_0123456789ABCDEF0123456789ABCDEFLL10FixtureApp12LaunchLayoutVvpWvd").unwrap();
        assert_eq!(raw.owner, "AppDelegate");
        assert_eq!(raw.field, "layout");
        assert!(owner.owns(&raw));
    }

    #[test]
    fn accesses_need_a_proved_self_base() {
        let evidence = evidence_fixture();
        let layout = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        let members = "direct_field_offset_for_FixtureApp_AppDelegate_members_in__0123456789ABCDEF0123456789ABCDEF_Swift_Dictionary";

        let line = format!("    uint64_t v7 = {layout} + r13;");
        let accesses = self_field_accesses(&line, &evidence);
        assert_eq!(accesses.len(), 1);
        let access = &accesses[0];
        assert_eq!(&line[access.start..access.end], format!("{layout} + r13"));
        assert_eq!(access.replacement, "self.layout");

        let line = format!("    uint64_t v13 = *(uint64_t*)&{members} + *(uint64_t*)(rsp - 0x68);");
        let accesses = self_field_accesses(&line, &evidence);
        assert_eq!(accesses.len(), 1);
        assert_eq!(
            &line[accesses[0].start..accesses[0].end],
            format!("*(uint64_t*)&{members} + *(uint64_t*)(rsp - 0x68)")
        );
        assert_eq!(accesses[0].replacement, "self.members");

        // Base first: `*(uint64_t*)(rsp - 0x68) + sym`.
        let line =
            format!("    uint128_t *v43 = (uint128_t *)(*(uint64_t*)(rsp - 0x68) + {layout});");
        let accesses = self_field_accesses(&line, &evidence);
        assert_eq!(accesses.len(), 1);
        assert_eq!(accesses[0].replacement, "self.layout");
        assert_eq!(
            &line[accesses[0].start..accesses[0].end],
            format!("*(uint64_t*)(rsp - 0x68) + {layout}")
        );

        // A local that only holds a copy of self (`v70`).
        let line = format!("    uint64_t v71 = *(uint64_t*)&{members} + v70;");
        let accesses = self_field_accesses(&line, &evidence);
        assert_eq!(accesses.len(), 1);
        assert_eq!(accesses[0].replacement, "self.members");

        // Other classes' symbols and non-self bases are left alone.
        let other = "direct_field_offset_for_FixtureApp_Other_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        let line = format!("    v = {other} + r13;");
        assert!(self_field_accesses(&line, &evidence).is_empty());
        let line = format!("    v = {layout} + rdi;");
        assert!(self_field_accesses(&line, &evidence).is_empty());
        // An offset alone (not added to any base) is not a field access.
        let line = format!("    v = {layout};");
        assert!(self_field_accesses(&line, &evidence).is_empty());
        // A frame slot that is not the self spill slot.
        let line = format!("    v = {layout} + *(uint64_t*)(rsp - 0x70);");
        assert!(self_field_accesses(&line, &evidence).is_empty());
    }

    #[test]
    fn arm64_uses_x20_and_its_spill_slot() {
        let mut evidence = evidence_fixture();
        evidence.register = "x20";
        evidence.spill_offsets = vec![-0x8];
        let layout = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        let line = format!("    uint64_t v1 = x20 + *(uint64_t*)&{layout};");
        let accesses = self_field_accesses(&line, &evidence);
        assert_eq!(accesses.len(), 1);
        assert_eq!(accesses[0].replacement, "self.layout");
        let line = format!("    v = *(uint64_t*)&{layout} + *(uint64_t*)(sp - 0x8);");
        let accesses = self_field_accesses(&line, &evidence);
        assert_eq!(accesses.len(), 1);
        let line = format!("    v = x20 + {layout};");
        assert_eq!(
            self_field_accesses(&line, &evidence)[0].replacement,
            "self.layout"
        );
        // r13 is not the arm64 self register.
        let line = format!("    v = r13 + {layout};");
        assert!(self_field_accesses(&line, &evidence).is_empty());
    }

    #[test]
    fn line_rewrite_keeps_tokens_and_provenance() {
        let evidence = evidence_fixture();
        let layout = "direct_field_offset_for_FixtureApp_AppDelegate_layout_in__0123456789ABCDEF0123456789ABCDEF_FixtureApp_LaunchLayout";
        let text = format!("    uint64_t v7 = {layout} + r13;");
        let name_start = text.find(layout).unwrap() as u32;
        let reg_start = text.rfind("r13").unwrap() as u32;
        let before = text.find("uint64_t").unwrap() as u32;
        let line = SourceLine {
            text,
            source: None,
            call_sites: Vec::new(),
            stack_accesses: Vec::new(),
            tokens: vec![
                Token {
                    start: before,
                    len: "uint64_t".len() as u16,
                    kind: TokenKind::Type,
                    origin: 1,
                    basis: Basis::Derived,
                    origin_truncated: false,
                    entity: None,
                    assumption: None,
                },
                Token {
                    start: name_start,
                    len: layout.len() as u16,
                    kind: TokenKind::Global,
                    origin: 2,
                    basis: Basis::Derived,
                    origin_truncated: false,
                    entity: Some(EntityRef::Address { address: 0x1000 }),
                    assumption: None,
                },
                Token {
                    start: reg_start,
                    len: 3,
                    kind: TokenKind::Param,
                    origin: 3,
                    basis: Basis::Observed,
                    origin_truncated: false,
                    entity: Some(EntityRef::Variable { id: 5 }),
                    assumption: None,
                },
            ],
        };
        let rewritten = rewrite_line(&line, &evidence).unwrap();
        assert_eq!(rewritten.text, "    uint64_t v7 = self.layout;");
        // Every origin of the covered symbol and register stays cited.
        let origins: BTreeSet<OriginId> = rewritten.tokens.iter().map(|t| t.origin).collect();
        assert!(origins.contains(&1));
        assert!(origins.contains(&2));
        assert!(origins.contains(&3));
        // The field token carries the symbol's address entity.
        let field = rewritten
            .tokens
            .iter()
            .find(|t| t.kind == TokenKind::Field)
            .unwrap();
        assert_eq!(field.entity, Some(EntityRef::Address { address: 0x1000 }));
        assert_eq!(
            &rewritten.text[field.start as usize..(field.start + field.len as u32) as usize],
            ".layout"
        );
        // Token spans stay within the line and match the printed text.
        for token in &rewritten.tokens {
            let end = token.start as usize + token.len as usize;
            assert!(end <= rewritten.text.len());
        }
    }

    #[test]
    fn lines_without_proved_access_are_untouched() {
        let evidence = evidence_fixture();
        let text = "    uint64_t v1 = rdi->field_0;".to_owned();
        let line = SourceLine {
            text: text.clone(),
            source: None,
            call_sites: Vec::new(),
            stack_accesses: Vec::new(),
            tokens: Vec::new(),
        };
        assert!(rewrite_line(&line, &evidence).is_none());
        let mut lines = vec![line];
        assert!(rewrite_lines(&mut lines, &evidence).is_empty());
        assert_eq!(lines[0].text, text);
    }

    #[test]
    fn frame_offsets_parse_signed_forms() {
        assert_eq!(frame_offset("rsp - 0x68"), Some(-0x68));
        assert_eq!(frame_offset("sp - 0x8"), Some(-8));
        assert_eq!(frame_offset("rsp + 0x10"), Some(0x10));
        assert_eq!(frame_offset("sp"), Some(0));
        assert_eq!(frame_offset("x29 - 0x8"), None);
        assert_eq!(frame_offset("rsp - garbage"), None);
    }

    #[test]
    fn assignment_scan_recognises_copies_and_taints() {
        let mut lines = Vec::new();
        let mk = |text: &str| SourceLine {
            text: text.to_owned(),
            source: None,
            call_sites: Vec::new(),
            stack_accesses: Vec::new(),
            tokens: Vec::new(),
        };
        lines.push(mk("    *(uint64_t*)(rsp - 0x68) = r13;"));
        lines.push(mk("    uint64_t v70 = *(uint64_t*)(rsp - 0x68);"));
        lines.push(mk("    uint64_t v12 = v70;"));
        lines.push(mk("    uint64_t v70 = rdi->field_0;"));
        let evidence = evidence_fixture();
        let copied = assignment_parts("    uint64_t v70 = *(uint64_t*)(rsp - 0x68);").unwrap();
        assert_eq!(copied.0, "v70");
        assert!(evidence.is_self_base(copied.1.trim()));
        let tainted = assignment_parts("    v70 = rdi->field_0;").unwrap();
        assert!(!evidence.is_self_base(tainted.1.trim()));
    }
}
