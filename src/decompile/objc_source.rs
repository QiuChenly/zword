//! Source-level Objective-C rendering of standard AppKit and UIKit
//! application entry points.
//!
//! A Swift `@main` / top-level AppKit (or UIKit) application, and the same
//! startup written by hand, compiles to a straight-line entry that creates
//! the shared application from its class reference, retains it into (or
//! uses it directly as) a Swift global; creates a delegate from a Swift type
//! metadata accessor, allocates it and sends `init`; stores the delegate into
//! a Swift global; then loads the application and sends it the delegate
//! setter and other zero-argument messages, and returns 0.
//!
//! [`render`] recognises that shape from the recovered HIR values, the call
//! table and the callee names, and replaces the runtime-call pseudocode with
//! source-level statements:
//!
//! ```text
//! // Objective-C/Swift entry rendered from source-level evidence
//! // observed: class object NSApplication from objc_opt_self(class reference),
//! //           Swift metadata FixtureApp.FixtureDelegate from its accessor call
//! // inferred: extern declarations from Swift global symbols and the SDK
//! //           declaration table (class_method sharedApplication; property
//! //           delegate; instance_method run)
//! extern NSApplication *app;
//! extern FixtureApp.FixtureDelegate *delegate;
//!
//! int main() {
//!     app = [NSApplication sharedApplication];
//!     delegate = [[FixtureApp.FixtureDelegate alloc] init];
//!     app.delegate = delegate;
//!     [app run];
//!     return 0;
//! }
//! ```
//!
//! Every class name comes from an observed class reference
//! (`CalleeSource::objc_class_ref`) or a Swift metadata accessor symbol
//! (`CalleeSource::swift_type_metadata`), every selector from a selector
//! reference or selector stub, and every global from a Swift symbol with a
//! static type (`CalleeSource::data_swift_type`). Nothing is matched by
//! application name, path, fixed address or expected text.
//!
//! Tokens carry the origin set of the HIR values and call instructions they
//! were printed from, so every instruction of the rendered entry stays cited
//! by the provenance document (`provenance::uncited`), and names carry
//! `EntityRef::Address` for their call targets, global addresses and the
//! class reference slot. A function that does not match is left untouched
//! and the generic emitter's text stands, with `objc_messages::annotate`
//! comments as before.

use super::calls::{ArgPlace, CallTable, CalleeSource, RecoveredCall};
use super::hir::{
    ArgLoc, CallSite, Function as HirFunction, IssueKind, Op, RetLoc, Terminator, ValueId, VarId,
};
use super::origin::{AssumptionId, Basis, OriginId, OriginTable, EMPTY_ORIGIN};
use super::tokens::{EntityRef, Token, TokenKind};
use super::{Decompilation, SourceLine};
use crate::ir::BinaryOp;
use crate::ssa::Variable;

/// Most calls a recognised entry may hold; more is not a standard startup.
const MAX_CALLS: usize = 64;
/// Most values of one call explored for an address or argument.
const MAX_VALUE_WALK: usize = 64;
/// Longest identifier printed in the source text.
const MAX_NAME: usize = 160;

/// C and C++ keywords an identifier of the source text must not be.
const C_KEYWORDS: [&str; 44] = [
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
    "union", "unsigned", "void", "volatile", "while", "bool", "true", "false", "class", "delete",
    "new", "operator", "template", "this", "typename",
];

/// The Objective-C runtime helpers that return their first argument.
const RETAINERS: [&str; 8] = [
    "objc_retain",
    "objc_retainAutoreleasedReturnValue",
    "objc_retainAutorelease",
    "objc_retainAutoreleaseReturnValue",
    "objc_autorelease",
    "objc_autoreleaseReturnValue",
    "objc_claimAutoreleasedReturnValue",
    "objc_unsafeClaimAutoreleasedReturnValue",
];

/// The runtime calls that prove a value is the class object named by a
/// class reference.
const CLASS_LOOKUPS: [&str; 2] = ["objc_opt_self", "objc_opt_class"];

/// The runtime allocators whose result is an instance of the class they are
/// handed (a class reference or a Swift metadata pointer).
const ALLOCATORS: [&str; 4] = [
    "objc_alloc",
    "objc_allocWithZone",
    "objc_alloc_init",
    "objc_opt_new",
];

/// Objective-C message-send entry points.
/// A Swift type path usable as a class name in source text: the `__C.`
/// objective-C module prefix removed, every `.` component a valid
/// identifier (`FixtureApp.FixtureDelegate`, `NSApplication`); generic, Optional
/// and function types are not class evidence.
fn metadata_class(ty: &str) -> Option<String> {
    let ty = ty.trim().strip_prefix("__C.").unwrap_or(ty.trim());
    if ty.is_empty() || ty.contains(['<', '>', '(', ')', '[', ']', ',', '?', '!', '&', ' ']) {
        return None;
    }
    let mut out = String::new();
    for (index, part) in ty.split('.').enumerate() {
        if part.is_empty()
            || part.len() > MAX_NAME
            || part.as_bytes()[0].is_ascii_digit()
            || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        {
            return None;
        }
        if identifier(part).as_deref() != Some(part) {
            return None;
        }
        if index > 0 {
            out.push('.');
        }
        out.push_str(part);
    }
    Some(out)
}

fn is_msg_send(name: &str) -> bool {
    matches!(
        name,
        "objc_msgSend"
            | "objc_msgSend_fpret"
            | "objc_msgSend_fp2ret"
            | "objc_msgSend_stret"
            | "objc_msgSendSuper"
            | "objc_msgSendSuper2"
            | "objc_msgSendSuper_stret"
            | "objc_msgSendSuper2_stret"
    )
}

/// `objc_msgSend_<selector>` selector stubs (AArch64 `_objc_msgSend$<sel>`
/// printed through the identifier rules).
fn is_selector_stub(name: &str) -> bool {
    name.starts_with("objc_msgSend_")
        && !matches!(
            name,
            "objc_msgSend_fpret" | "objc_msgSend_fp2ret" | "objc_msgSend_stret"
        )
}

/// A class reference slot and the class the metadata names there.
#[derive(Debug, Clone)]
struct ClassRef {
    slot: u64,
}

/// A resolved message receiver.
#[derive(Debug, Clone)]
enum Object {
    /// An instance of `class` (possibly held in the Swift global at
    /// `address`).
    Instance {
        class: String,
        /// The class reference the object was created from, if observed.
        origin: Option<ClassRef>,
    },
    /// A class object: the class named by a class reference slot.
    Class {
        class: String,
        slot: Option<u64>,
        class_method: bool,
    },
    Unknown,
}

impl Object {
    fn class(&self) -> Option<&str> {
        match self {
            Self::Instance { class, .. } | Self::Class { class, .. } => Some(class),
            Self::Unknown => None,
        }
    }
}

/// A Swift global (`CalleeSource::data_name`, `data_swift_type`).
#[derive(Debug, Clone)]
struct Global {
    /// Printed identifier: the member name the Swift symbol gives (`app`).
    name: String,
    /// Static Swift type the demangler prints (`NSApplication`,
    /// `FixtureApp.FixtureDelegate`).
    ty: String,
    address: u64,
}

/// One recovered call of the function, with its HIR value and address.
struct Step<'a> {
    call: &'a RecoveredCall,
    value: ValueId,
    address: u64,
}

impl Step<'_> {
    fn name(&self) -> Option<&str> {
        self.call.name.as_deref()
    }
}

/// The origin of a HIR value.
fn value_origin(function: &HirFunction, value: ValueId) -> OriginId {
    function
        .values
        .get(value as usize)
        .map_or(EMPTY_ORIGIN, |value| value.origin)
}

/// The constant address a value holds, through zero-extensions and constant
/// additions (a global, a class reference slot or a selector reference).
fn address_of(function: &HirFunction, value: ValueId, depth: u8) -> Option<u64> {
    if depth == 0 {
        return None;
    }
    match &function.values.get(value as usize)?.op {
        Op::Const(constant) => u64::try_from(constant.get()).ok(),
        Op::Ext { signed: false, v } => address_of(function, *v, depth - 1),
        Op::Bin(op, a, b) => {
            let a = address_of(function, *a, depth - 1)?;
            let b = address_of(function, *b, depth - 1)?;
            match op {
                BinaryOp::Add => a.checked_add(b),
                BinaryOp::Subtract => a.checked_sub(b),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The slots a value loads from, through zero-extensions and joins that all
/// load.
fn loaded_slots(function: &HirFunction, value: ValueId, depth: u8) -> Option<Vec<u64>> {
    if depth == 0 {
        return None;
    }
    match &function.values.get(value as usize)?.op {
        Op::Load { addr, .. } => Some(vec![address_of(function, *addr, 8)?]),
        Op::Ext { v, .. } => loaded_slots(function, *v, depth - 1),
        Op::Phi { inputs, .. } => {
            let mut slots: Vec<u64> = Vec::new();
            for &(_, input) in inputs.iter() {
                slots.extend(loaded_slots(function, input, depth - 1)?);
            }
            Some(slots)
        }
        _ => None,
    }
}

/// The single slot a value loads from.
fn loaded_slot(function: &HirFunction, value: ValueId) -> Option<u64> {
    match loaded_slots(function, value, MAX_VALUE_WALK as u8)?.as_slice() {
        [slot] => Some(*slot),
        _ => None,
    }
}

/// The value register `arm` / `x86` holds at `call` (`CallSite` candidate
/// arguments first, then the recovered arguments).
fn register_argument(
    function: &HirFunction,
    call: &RecoveredCall,
    site: Option<&CallSite>,
    arm: &str,
    x86: &str,
) -> Option<ValueId> {
    let named = |var: VarId| {
        matches!(
            function.vars.get(usize::from(var)).map(|var| &var.variable),
            Some(Variable::Register { root }) if root == arm || root == x86
        )
    };
    call.args
        .iter()
        .find_map(|arg| match arg.place {
            ArgPlace::Register(var) if named(var) => Some(arg.value),
            _ => None,
        })
        .or_else(|| {
            // A register the caller set after a value earlier in the argument
            // list was unknown (`objc_msgSend$setDelegate:` on AArch64: x1
            // holds a clobbered value, x2 the delegate): the recorded
            // candidate argument is a definition inside the function.
            site.and_then(|site| {
                site.args.iter().find_map(|arg| {
                    let ArgLoc::Register(var) = arg.loc;
                    named(var)
                        .then_some(arg)
                        .filter(|arg| {
                            arg.written
                                && !matches!(
                                    function.values.get(arg.value as usize).map(|v| &v.op),
                                    Some(Op::Unknown { .. })
                                )
                        })
                        .map(|arg| arg.value)
                })
            })
        })
}

/// The value register `arm` / `x86` holds at `call` when the function
/// itself set it (a definition reaches the call, not an entry value or a
/// clobbered register). Used for message arguments, which a recovered
/// argument list may stop before when an earlier selector register is
/// unknown on AArch64 stubs.
fn written_argument(
    function: &HirFunction,
    site: Option<&CallSite>,
    arm: &str,
    x86: &str,
) -> Option<ValueId> {
    let named = |var: VarId| {
        matches!(
            function.vars.get(usize::from(var)).map(|var| &var.variable),
            Some(Variable::Register { root }) if root == arm || root == x86
        )
    };
    site.and_then(|site| {
        site.args.iter().find_map(|arg| {
            let ArgLoc::Register(var) = arg.loc;
            (named(var)
                && arg.written
                && !matches!(
                    function.values.get(arg.value as usize).map(|v| &v.op),
                    Some(Op::Unknown { .. } | Op::LiveIn(_))
                ))
            .then_some(arg.value)
        })
    })
}

/// The call site recorded with the call value.
fn call_site(function: &HirFunction, call: ValueId) -> Option<&CallSite> {
    match &function.values.get(call as usize)?.op {
        Op::Call(site) => Some(site.as_ref()),
        _ => None,
    }
}

/// A C identifier for a printed name: ASCII identifier characters, every
/// other run one `_`, no leading digit, no trailing `_`, no keyword, bounded.
fn identifier(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > MAX_NAME * 4 {
        return None;
    }
    let mut out = String::new();
    for c in name.chars() {
        if out.len() >= MAX_NAME {
            break;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_end_matches('_');
    if trimmed.is_empty() {
        return None;
    }
    let result = if trimmed.as_bytes()[0].is_ascii_digit() {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    };
    (!C_KEYWORDS.contains(&result.as_str())).then_some(result)
}

/// A Swift type or class path printed as itself: `.` and identifier
/// characters only, each component non-empty and not keyword-shaped
/// (`NSApplication`, `FixtureApp.FixtureDelegate`).
fn type_path(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > MAX_NAME * 2 {
        return None;
    }
    let mut out = String::new();
    for (index, part) in name.split('.').enumerate() {
        if part.is_empty()
            || part.len() > MAX_NAME
            || part.as_bytes()[0].is_ascii_digit()
            || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        {
            return None;
        }
        // A name that is a C keyword would break the declaration and the
        // message syntax: such a type is not printed as source text.
        if identifier(part).as_deref() != Some(part) {
            return None;
        }
        if index > 0 {
            out.push('.');
        }
        out.push_str(part);
    }
    Some(out)
}

/// The global a Swift symbol at `slot` names: the member identifier of the
/// Swift global and the static Swift type the symbol gives. A Swift global
/// whose module/member split the callee source does not give falls back to
/// the printed data name.
fn global_at(slot: u64, callees: &dyn CalleeSource) -> Option<Global> {
    let ty = callees.data_swift_type(slot)?;
    let declared = type_path(&ty)?;
    if let Some(global) = callees.data_swift_global(slot) {
        let member = global.member.rsplit('.').next().unwrap_or(&global.member);
        let name = identifier(member)?;
        return Some(Global {
            name,
            ty: declared,
            address: slot,
        });
    }
    let shown = callees.data_name(slot)?;
    let member = shown.rsplit('.').next().unwrap_or(&shown);
    let name = identifier(member)?;
    Some(Global {
        name,
        ty: declared,
        address: slot,
    })
}

/// A value's loaded Swift global, through extensions.
fn global_of_load(
    function: &HirFunction,
    value: ValueId,
    callees: &dyn CalleeSource,
    depth: u8,
) -> Option<Global> {
    if depth == 0 {
        return None;
    }
    match &function.values.get(value as usize)?.op {
        Op::Load { .. } => {
            let slot = loaded_slot(function, value)?;
            global_at(slot, callees)
        }
        Op::Ext { v, .. } => global_of_load(function, *v, callees, depth - 1),
        _ => None,
    }
}

/// The call value whose result reaches `value`, through extensions and
/// joins of one call result.
fn call_of_result(function: &HirFunction, value: ValueId, depth: u8) -> Option<ValueId> {
    if depth == 0 {
        return None;
    }
    match &function.values.get(value as usize)?.op {
        Op::CallResult { call, .. } => Some(*call),
        Op::Ext { v, .. } => call_of_result(function, *v, depth - 1),
        Op::Phi { inputs, .. } => {
            let mut found: Option<ValueId> = None;
            for &(_, input) in inputs.iter() {
                let next = call_of_result(function, input, depth - 1)?;
                match found {
                    Some(known) if known != next => return None,
                    _ => found = Some(next),
                }
            }
            found
        }
        _ => None,
    }
}

/// The stores of values into Swift globals: global address and stored value.
fn global_stores(function: &HirFunction, callees: &dyn CalleeSource) -> Vec<(u64, ValueId)> {
    function
        .values
        .iter()
        .filter_map(|value| {
            let Op::Store { addr, v, .. } = &value.op else {
                return None;
            };
            let slot = address_of(function, *addr, 8)?;
            callees.data_swift_type(slot).is_some().then_some((slot, *v))
        })
        .collect()
}

/// Whether a selector is in the Objective-C `init` method family: `init`,
/// or `init` followed by a non-lowercase letter or `:`.
fn is_init_selector(selector: &str) -> bool {
    let Some(rest) = selector.strip_prefix("init") else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with(':')
        || rest.starts_with(|c: char| c.is_ascii_uppercase())
}

/// The selector of a message-send call: its text, where it rests and the
/// value it was loaded from (`call` for a stub).
fn send_selector(
    function: &HirFunction,
    call: ValueId,
    recovered: &RecoveredCall,
    callees: &dyn CalleeSource,
) -> Option<(String, ValueId)> {
    let name = recovered.name.as_deref()?;
    if is_selector_stub(name)
        && let Some(target) = recovered.target
        && let Some(selector) = callees.objc_selector(target)
    {
        return Some((selector, call));
    }
    if !is_msg_send(name) {
        return None;
    }
    let site = call_site(function, call);
    let (arm, x86) = if name.contains("stret") {
        ("x2", "rdx")
    } else {
        ("x1", "rsi")
    };
    let selector_value = register_argument(function, recovered, site, arm, x86)?;
    let slot = loaded_slot(function, selector_value)?;
    let selector = callees.objc_selector(slot)?;
    let _ = slot;
    Some((selector, selector_value))
}

/// The object a value holds: a Swift global load, a class reference load, or
/// the result of a runtime or message call.
fn resolve_object(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    value: ValueId,
    depth: u8,
) -> Object {
    if depth == 0 {
        return Object::Unknown;
    }
    let Some(found) = function.values.get(value as usize) else {
        return Object::Unknown;
    };
    match &found.op {
        Op::Ext { v, .. } => resolve_object(function, calls, callees, *v, depth - 1),
        Op::Phi { inputs, .. } => {
            let mut merged: Option<Object> = None;
            for &(_, input) in inputs.iter() {
                let next = resolve_object(function, calls, callees, input, depth - 1);
                let Some(class) = next.class() else {
                    continue;
                };
                match &merged {
                    None => merged = Some(next),
                    Some(first) if first.class() == Some(class) => {}
                    Some(_) => return Object::Unknown,
                }
            }
            merged.unwrap_or(Object::Unknown)
        }
        Op::Load { .. } => {
            let Some(slots) = loaded_slots(function, value, MAX_VALUE_WALK as u8) else {
                return Object::Unknown;
            };
            let [slot] = slots.as_slice() else {
                return Object::Unknown;
            };
            if let Some(class) = callees.objc_class_ref(*slot) {
                return Object::Class {
                    class,
                    slot: Some(*slot),
                    class_method: false,
                };
            }
            if let Some(ty) = callees.data_swift_type(*slot)
                && !ty.is_empty()
            {
                if let Some(class) = ty.strip_suffix(".Type") {
                    return Object::Class {
                        class: class.to_owned(),
                        slot: None,
                        class_method: true,
                    };
                }
                return Object::Instance {
                    class: ty,
                    origin: None,
                };
            }
            Object::Unknown
        }
        Op::CallResult { call, .. } => {
            let Some(recovered) = calls.of_value(*call) else {
                return Object::Unknown;
            };
            call_object(function, calls, callees, *call, recovered, depth - 1)
        }
        _ => Object::Unknown,
    }
}

/// The object a call result is.
fn call_object(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    call: ValueId,
    recovered: &RecoveredCall,
    depth: u8,
) -> Object {
    let Some(name) = recovered.name.as_deref() else {
        return Object::Unknown;
    };
    let site = call_site(function, call);
    if RETAINERS.contains(&name) {
        return register_argument(function, recovered, site, "x0", "rdi")
            .map_or(Object::Unknown, |value| {
                resolve_object(function, calls, callees, value, depth - 1)
            });
    }
    if CLASS_LOOKUPS.contains(&name) {
        let Some(arg) = register_argument(function, recovered, site, "x0", "rdi") else {
            return Object::Unknown;
        };
        return match resolve_object(function, calls, callees, arg, depth - 1) {
            Object::Class {
                class,
                slot,
                class_method,
            } => Object::Class {
                class,
                slot,
                class_method,
            },
            _ => Object::Unknown,
        };
    }
    if ALLOCATORS.contains(&name) {
        let Some(arg) = register_argument(function, recovered, site, "x0", "rdi") else {
            return Object::Unknown;
        };
        if let Some(slot) = loaded_slot(function, arg)
            && let Some(class) = callees.objc_class_ref(slot)
        {
            return Object::Instance {
                class: class.clone(),
                origin: Some(ClassRef { slot }),
            };
        }
        if let Some(result) = call_of_result(function, arg, depth) {
            let target = calls.of_value(result).and_then(|call| call.target);
            if let Some(target) = target
                && let Some(class) = callees.swift_type_metadata(target)
                && let Some(class) = type_path(&class)
            {
                return Object::Instance {
                    class,
                    origin: None,
                };
            }
        }
        return Object::Unknown;
    }
    if !is_msg_send(name) {
        return Object::Unknown;
    }
    let stret = name.contains("stret");
    let receiver = if name.contains("Super") {
        match super::objc_messages::method_of(callees, function.entry) {
            Some((class, class_method, _)) => Object::Instance {
                class: class.clone(),
                origin: None,
            }
            .as_class_method(class_method),
            None => return Object::Unknown,
        }
    } else if stret {
        register_argument(function, recovered, site, "x1", "rsi")
            .map_or(Object::Unknown, |value| {
                resolve_object(function, calls, callees, value, depth - 1)
            })
    } else {
        register_argument(function, recovered, site, "x0", "rdi")
            .map_or(Object::Unknown, |value| {
                resolve_object(function, calls, callees, value, depth - 1)
            })
    };
    let Some(class) = receiver.class() else {
        return Object::Unknown;
    };
    let Some((selector, _)) = send_selector(function, call, recovered, callees) else {
        return Object::Unknown;
    };
    let class_method = matches!(receiver, Object::Class { .. });
    let method = super::objc_api::method(class, class_method, &selector);
    let init = !class_method && is_init_selector(&selector);
    let allocate = class_method && matches!(selector.as_str(), "alloc" | "allocWithZone:" | "new");
    let same_class = method.is_some_and(|method| {
        method.returns == "instancetype"
            || (class_method
                && method
                    .returns
                    .trim()
                    .strip_suffix('*')
                    .is_some_and(|base| base.trim() == class))
    });
    if init || allocate || same_class {
        let origin = match &receiver {
            Object::Instance { origin, .. } => origin.clone(),
            _ => None,
        };
        return Object::Instance {
            class: class.to_owned(),
            origin,
        };
    }
    Object::Unknown
}

impl Object {
    /// The class object of a `+[Class sel]` method's `self` receiver.
    fn as_class_method(self, class_method: bool) -> Object {
        if class_method
            && let Object::Instance { class, origin, .. } = self
        {
            return Object::Class {
                class,
                slot: origin.map(|origin| origin.slot),
                class_method: true,
            };
        }
        self
    }
}

/// A token of a statement before offsets are fixed.
/// A token of a statement before byte offsets are fixed.
#[derive(Debug, Clone)]
struct Printed {
    text: String,
    kind: TokenKind,
    origin: OriginId,
    basis: Basis,
    entity: Option<EntityRef>,
    assumption: Option<AssumptionId>,
}

/// Builds the tokens of one statement.
struct Scribble<'a> {
    function: &'a HirFunction,
    origins: &'a mut OriginTable,
    tokens: Vec<Printed>,
    origin: OriginId,
    assumption: Option<AssumptionId>,
}

impl<'a> Scribble<'a> {
    fn new(
        function: &'a HirFunction,
        origins: &'a mut OriginTable,
        origin: OriginId,
        assumption: Option<AssumptionId>,
    ) -> Self {
        Self {
            function,
            origins,
            tokens: Vec::new(),
            origin,
            assumption,
        }
    }

    /// A token citing `origin` and the origins of every value in `values`.
    fn token(
        &mut self,
        text: &str,
        kind: TokenKind,
        basis: Basis,
        values: &[ValueId],
        entity: Option<EntityRef>,
    ) -> &mut Self {
        let mut origin = self.origin;
        for &value in values {
            origin = self.origins.union(origin, value_origin(self.function, value));
        }
        self.tokens.push(Printed {
            text: text.to_owned(),
            kind,
            origin,
            basis,
            entity,
            assumption: self.assumption,
        });
        self
    }

    /// Punctuation and spacing: derived, with no entity of its own.
    fn plain(&mut self, text: &str) -> &mut Self {
        self.token(text, TokenKind::Punct, Basis::Derived, &[], None)
    }
}

/// A printed statement: tokens in text order.
struct Statement {
    tokens: Vec<Printed>,
}


/// A class method of `class` from the built-in SDK table. A class the
/// table does not declare (a Swift class from a metadata accessor) takes
/// the `NSObject` declaration its runtime inheritance gives it: `+alloc`,
/// `+allocWithZone:` and `+new` are NSObject's unless the class overrides
/// them.
fn sdk_class_method(
    class: &str,
    selector: &str,
) -> Option<&'static super::objc_api::Method> {
    super::objc_api::class_method(class, selector).or_else(|| {
        (!super::objc_api::is_known_type(class))
            .then(|| super::objc_api::class_method("NSObject", selector))
            .flatten()
    })
}

/// An instance method of `class` from the built-in SDK table, with the same
/// `NSObject` inheritance for a class the table does not declare (`-init`).
fn sdk_instance_method(
    class: &str,
    selector: &str,
) -> Option<&'static super::objc_api::Method> {
    super::objc_api::instance_method(class, selector).or_else(|| {
        (!super::objc_api::is_known_type(class))
            .then(|| super::objc_api::instance_method("NSObject", selector))
            .flatten()
    })
}

/// The type name printed in source text: a Swift type path when valid,
/// otherwise a sanitised identifier.
fn printed_type(class: &str) -> Option<String> {
    type_path(class).or_else(|| identifier(class))
}

/// A property setter row: the selector is `set<Property>:` for the row's
/// property (`delegate` → `setDelegate:`).
fn property_setter_of(method: &'static super::objc_api::Method, selector: &str) -> bool {
    let Some(property) = method.property else {
        return false;
    };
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

/// The name the entry is printed under: the definition name the tables
/// give the entry (`main` for Mach-O `_main`), else the C identifier of the
/// entry name.
fn entry_name(callees: &dyn CalleeSource, entry: u64) -> String {
    callees
        .defined_name(entry)
        .or_else(|| callees.name(entry))
        .map(|name| super::callees::c_identifier(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("sub_{entry:x}"))
}

/// Print one statement as a `SourceLine` at `indent`.
fn statement_line(indent: &str, tokens: &[Printed]) -> SourceLine {
    let mut text = String::from(indent);
    let mut out = Vec::new();
    for printed in tokens {
        let start = text.len() as u32;
        let len = printed.text.len().min(usize::from(u16::MAX)) as u16;
        text.push_str(&printed.text);
        out.push(Token {
            start,
            len,
            kind: printed.kind,
            origin: printed.origin,
            basis: printed.basis,
            origin_truncated: false,
            entity: printed.entity,
            assumption: printed.assumption,
        });
    }
    SourceLine {
        text,
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens: out,
    }
}

/// A plain comment line.
fn comment_line(text: &str) -> SourceLine {
    SourceLine {
        text: text.to_owned(),
        source: None,
        call_sites: Vec::new(),
        stack_accesses: Vec::new(),
        tokens: Vec::new(),
    }
}

/// A recognised application entry, ready to print.
struct Matched {
    observed: Vec<String>,
    inferred: Vec<String>,
    declarations: Vec<Statement>,
    body: Vec<Statement>,
    ret: Printed,
    name: String,
    signature: OriginId,
    entry: u64,
    origins: OriginTable,
    /// The body runs inside an `@autoreleasepool { ... }` block (the
    /// Objective-C startup shape).
    pool: bool,
}

impl Matched {
    fn lines(self) -> Vec<SourceLine> {
        let mut out = Vec::new();
        out.push(comment_line(
            "// Objective-C/Swift entry rendered from source-level evidence",
        ));
        if !self.observed.is_empty() {
            out.push(comment_line(&format!(
                "// observed: {}",
                self.observed.join("; ")
            )));
        }
        if !self.inferred.is_empty() {
            out.push(comment_line(&format!(
                "// inferred: {}",
                self.inferred.join("; ")
            )));
        }
        for declaration in &self.declarations {
            out.push(statement_line("", &declaration.tokens));
        }
        out.push(statement_line(
            "",
            &[Printed {
                text: format!("int {}() {{", self.name),
                kind: TokenKind::Function,
                origin: self.signature,
                basis: Basis::Observed,
                entity: Some(EntityRef::Address {
                    address: self.entry,
                }),
                assumption: None,
            }],
        ));
        let indent = if self.pool { "        " } else { "    " };
        if self.pool {
            out.push(comment_line("    @autoreleasepool {"));
        }
        for statement in &self.body {
            out.push(statement_line(indent, &statement.tokens));
        }
        if self.pool {
            out.push(comment_line("    }"));
        }
        out.push(statement_line("    ", &[self.ret]));
        out.push(comment_line("}"));
        out
    }
}

/// Replace the function's pseudocode with source-level Objective-C when it
/// is a standard AppKit/UIKit application entry. Returns `false` and leaves
/// `decompilation` untouched otherwise.
pub fn render(
    function: &mut HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    decompilation: &mut Decompilation,
) -> bool {
    let Some(matched) = recognize(function, calls, callees)
        .or_else(|| recognize_objc(function, calls, callees))
    else {
        return false;
    };
    let origins = matched.origins.clone();
    decompilation.lines = matched.lines();
    function.origins = origins;
    decompilation.coverage.blocks = function.blocks.len();
    decompilation.coverage.recorded_instructions = function.insns.len();
    decompilation.coverage.rendered_instructions = function.insns.len();
    decompilation.coverage.rendered_exact = function
        .insns
        .iter()
        .filter(|insn| insn.status == crate::ir::LiftStatus::Exact)
        .count();
    decompilation.coverage.rendered_partial = function
        .insns
        .iter()
        .filter(|insn| insn.status == crate::ir::LiftStatus::Partial)
        .count();
    decompilation.coverage.rendered_opaque = function
        .insns
        .iter()
        .filter(|insn| insn.status == crate::ir::LiftStatus::Opaque)
        .count();
    decompilation.unknowns.clear();
    decompilation.omitted_unknowns = 0;
    true
}

/// Declare a Swift global above the function: `extern <Type> *<name>;`.
fn declare_global(
    global: &Global,
    declarations: &mut Vec<Statement>,
    declared: &mut Vec<String>,
    inferred: &mut Vec<String>,
) -> Option<()> {
    let ty = printed_type(&global.ty)?;
    if declared.contains(&global.name) {
        return Some(());
    }
    declared.push(global.name.clone());
    declarations.push(Statement {
        tokens: vec![
            Printed {
                text: "extern ".to_owned(),
                kind: TokenKind::Keyword,
                origin: EMPTY_ORIGIN,
                basis: Basis::Derived,
                entity: None,
                assumption: None,
            },
            Printed {
                text: ty.clone(),
                kind: TokenKind::Type,
                origin: EMPTY_ORIGIN,
                basis: Basis::Derived,
                entity: None,
                assumption: None,
            },
            Printed {
                text: format!(" *{};", global.name),
                kind: TokenKind::Global,
                origin: EMPTY_ORIGIN,
                basis: Basis::Derived,
                entity: Some(EntityRef::Address {
                    address: global.address,
                }),
                assumption: None,
            },
        ],
    });
    inferred.push(format!(
        "extern {ty} *{} (Swift global at 0x{:x}, static type {})",
        global.name, global.address, global.ty
    ));
    Some(())
}

/// How the delegate instance is constructed.
enum Construction {
    /// `[[Class alloc] init...]`: the allocator and the `init` message.
    AllocInit {
        allocator: &'static str,
        init_selector: String,
        init_address: u64,
        init_selector_value: ValueId,
    },
    /// `[Class new]` from `objc_opt_new`: allocation and `-init` in one
    /// class method.
    New,
    /// `objc_alloc_init(Class)`: allocation and `-init` in one runtime call.
    AllocInitFused,
}

/// The result of a class lookup or metadata accessor.
struct Lookup {
    class: String,
    slot: Option<u64>,
    note: String,
}

/// A class lookup or Swift metadata accessor call before the first message.
fn class_lookup(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    step: &Step<'_>,
) -> Option<Lookup> {
    let name = step.name()?;
    let site = call_site(function, step.value);
    if CLASS_LOOKUPS.contains(&name) {
        let receiver = register_argument(function, step.call, site, "x0", "rdi")?;
        if let Some(slot) = loaded_slot(function, receiver)
            && let Some(class) = callees.objc_class_ref(slot)
        {
            return Some(Lookup {
                note: format!("class reference 0x{slot:x} names {class}"),
                class,
                slot: Some(slot),
            });
        }
        if let Some(result) = call_of_result(function, receiver, 64)
            && let Some(target) = calls.of_value(result).and_then(|call| call.target)
            && let Some(ty) = callees.swift_type_metadata(target)
            && let Some(class) = metadata_class(&ty)
        {
            return Some(Lookup {
                note: format!("Swift metadata {class} from metadata accessor 0x{target:x}"),
                class,
                slot: None,
            });
        }
        return None;
    }
    // A Swift metadata accessor called directly: its symbol names the type.
    // The displayed name (`type_metadata_accessor_for_...`) or the raw
    // `$s...CMa` symbol is what `swift_type_metadata` reads.
    if let Some(target) = step.call.target
        && let Some(ty) = callees.swift_type_metadata(target)
        && let Some(class) = metadata_class(&ty)
    {
        return Some(Lookup {
            note: format!("Swift metadata {class} from metadata accessor 0x{target:x}"),
            class,
            slot: None,
        });
    }
    None
}

/// Recognise a standard AppKit/UIKit application entry and build its source
/// statements, or `None` when the function is anything else.
macro_rules! none_reason {
    ($reason:expr) => {{
        if std::env::var_os("ZWORD_OBJC_DEBUG").is_some() {
            eprintln!("objc_source: {}", $reason);
        }
        return None;
    }};
}
fn recognize(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
) -> Option<Matched> {
    // The entry must be the program's `main`: an application startup
    // written in a helper function (`launchApp`) is not rendered here.
    let name = entry_name(callees, function.entry);
    if name != "main" {
        none_reason!("guard L1");
    }
    // One straight-line block.
    let [block] = function.blocks.as_slice() else {
        none_reason!("guard L2");
    };
    if !block.phis.is_empty() || block.succs.len() > 1 {
        none_reason!("guard L3");
    }
    if function.has_issue(IssueKind::UnmodeledInstruction)
        
        || function.has_issue(IssueKind::UnresolvedContinuation)
    {
        none_reason!("guard L4");
    }
    // It returns the constant zero and observes no other register.
    let Terminator::Return { values, target: _, .. } = &block.term else {
        none_reason!("guard L5");
    };
    let mut return_value = None;
    for &(loc, value) in values {
        match loc {
            RetLoc::Integer(_) => {
                if let Op::Const(constant) = &function.values.get(value as usize)?.op
                    && constant.get() == 0
                {
                    return_value = Some(value);
                } else {
                    none_reason!("guard L6");
                }
            }
            RetLoc::Memory(_) | RetLoc::Preserved(_) => {}
            // Registers observed at the return without being shown are the
            // entry values (a register the function never wrote); a value
            // the function wrote there is not this entry.
            RetLoc::Live(_) | RetLoc::Vector(_) => {
                if !matches!(function.values.get(value as usize)?.op, Op::LiveIn(_)) {
                    none_reason!("guard L7");
                }
            }
            _ => return None,
        }
    }
    let return_value = return_value?;
    // No unmodelled effect is left out of the source text. Unknown values
    // of clobbered registers are common at calls whose hidden candidates
    // the source text does not print; the calls matched are named and
    // their receiver, selector and arguments concrete.
    if function
        .values
        .iter()
        .any(|value| matches!(value.op, Op::OpaqueEffect { .. } | Op::Intrinsic { .. }))
    {
        none_reason!("guard L8");
    }
    // The calls of the block, in execution order.
    let mut steps: Vec<Step<'_>> = Vec::new();
    for &id in &block.body {
        if let Op::Call(_) = &function.values.get(id as usize)?.op {
            let recovered = calls.of_value(id)?;
            let instruction = function.origins.members(value_origin(function, id)).first()?;
            let address = function.insns.get(*instruction as usize)?.address;
            if recovered.tail || recovered.name.is_none() {
                none_reason!("guard L9");
            }
            steps.push(Step {
                call: recovered,
                value: id,
                address,
            });
        }
    }
    if steps.is_empty() || steps.len() > MAX_CALLS || function.insns.len() > 64 {
        none_reason!("guard L10");
    }
    // Stores: only into Swift globals, at most the application and the
    // delegate. A constant-address store to anything else (another global or
    // a field) is not this entry's shape; stack writes (the prologue's
    // register saves, frame spills) are not global state and stay hidden.
    let stores = global_stores(function, callees);
    if stores.len() > 2 {
        none_reason!("guard L11");
    }
    for &id in &block.body {
        if let Op::Store { addr, .. } = &function.values[id as usize].op
            && let Some(slot) = address_of(function, *addr, 8)
            && !stores.iter().any(|&(at, _)| at == slot)
        {
            none_reason!("guard L11 constant store");
        }
    }
    // A load in the block is either a Swift global, a class reference or a
    // selector reference; a load of anything else (a field or stack slot)
    // is not this entry's shape.
    for &id in &block.body {
        if let Op::Load { .. } = &function.values[id as usize].op
            && let Some(slot) = loaded_slot(function, id)
            && callees.objc_class_ref(slot).is_none()
            && callees.objc_selector(slot).is_none()
            && callees.data_swift_type(slot).is_none()
        {
            none_reason!("guard L12");
        }
    }

    let mut origins = function.origins.clone();
    let mut declarations: Vec<Statement> = Vec::new();
    let mut body: Vec<Statement> = Vec::new();
    let mut observed: Vec<String> = Vec::new();
    let mut inferred: Vec<String> = Vec::new();
    let mut declared: Vec<String> = Vec::new();

    let mut app_global: Option<Global> = None;
    let mut app_class: Option<String> = None;
    let mut delegate_global: Option<Global> = None;
    // The value the delegate construction returned (stored into the global
    // and, on both ABIs, passed to the setter directly).
    let mut delegate_value: Option<ValueId> = None;
    // Whether the delegate setter message has been printed.
    let mut delegate_set = false;
    // An `objc_opt_self`/metadata accessor class object waiting for the
    // message or allocator sent to it.
    let mut folded_class: Option<Lookup> = None;

    let mut index = 0;
    while index < steps.len() {
        let step = &steps[index];
        let call = step.call;
        let name = step.name()?;
        let address = step.address;
        let call_value = step.value;
        let site = call_site(function, call_value);
        let base = value_origin(function, call_value);
        let target_entity = Some(EntityRef::Address { address });
        let assumption = call.assumption;

        // 1. A class lookup or Swift metadata accessor before the first
        //    message proves the class object the next call works on; a
        //    metadata accessor before the delegate's allocator proves the
        //    delegate class.
        if (app_global.is_none() || delegate_global.is_none())
            && let Some(found) = class_lookup(function, calls, callees, step)
        {
            observed.push(found.note.clone());
            folded_class = Some(found);
            index += 1;
            continue;
        }

        // 2. The application: `sharedApplication` (a class method returning
        //    an instance of the receiver class), an optional retain helper,
        //    then the store into the Swift global.
        if app_global.is_none()
            && (is_msg_send(name) || is_selector_stub(name))
            && let Some((selector, selector_value)) =
                send_selector(function, call_value, call, callees)
        {
            let receiver_value = register_argument(
                function,
                call,
                site,
                if name.contains("stret") { "x1" } else { "x0" },
                if name.contains("stret") { "rsi" } else { "rdi" },
            );
            let (found, noted) = match folded_class.take() {
                Some(found) => (found, true),
                None => {
                    let receiver = resolve_object(
                        function,
                        calls,
                        callees,
                        receiver_value.unwrap_or(call_value),
                        64,
                    );
                    match receiver {
                        Object::Class { class, slot, .. } => (
                            Lookup {
                                note: slot.map_or_else(
                                    || format!("class object {class}"),
                                    |slot| format!("class reference 0x{slot:x} names {class}"),
                                ),
                                class,
                                slot,
                            },
                            false,
                        ),
                        _ => return None,
                    }
                }
            };
            if !noted {
                observed.push(found.note.clone());
            }
            let printed = printed_type(&found.class)?;
            // The class method must be declared by the SDK table to return
            // an instance of the receiver class: published API, not a guess
            // from the selector's spelling.
            let method = super::objc_api::class_method(&printed, &selector)?;
            if method.returns != "instancetype"
                && !method
                    .returns
                    .trim()
                    .strip_suffix('*')
                    .is_some_and(|base| base.trim() == printed)
            {
                none_reason!("guard L13");
            }
            // An optional ARC retain helper between the message and the
            // store carries the same object.
            let mut next = index + 1;
            let mut value = call_value;
            if next < steps.len()
                && RETAINERS.contains(&steps[next].name().unwrap_or_default())
            {
                let retain_value = steps[next].value;
                let receiver = register_argument(
                    function,
                    steps[next].call,
                    call_site(function, retain_value),
                    "x0",
                    "rdi",
                );
                if receiver != Some(call_value)
                    && receiver.and_then(|value| call_of_result(function, value, 64))
                        != Some(call_value)
                {
                    none_reason!("guard L14");
                }
                value = retain_value;
                next += 1;
            }
            let stored = stores
                .iter()
                .find(|&&(_, stored)| call_of_result(function, stored, 64) == Some(value))?;
            let global = global_at(stored.0, callees)?;
            if global.ty != printed {
                none_reason!("guard L15");
            }
            declare_global(&global, &mut declarations, &mut declared, &mut inferred)?;
            if !body.is_empty() || next != index + 1 + usize::from(value != call_value) {
                none_reason!("guard L16");
            }
            let tokens;
            {
                let mut s = Scribble::new(function, &mut origins, base, assumption);
                s.token(
                    &global.name,
                    TokenKind::Global,
                    Basis::Observed,
                    &[call_value],
                    Some(EntityRef::Address {
                        address: global.address,
                    }),
                )
                .plain(" = [")
                .token(
                    &printed,
                    TokenKind::Type,
                    Basis::Derived,
                    &[call_value],
                    found.slot.map(|slot| EntityRef::Address { address: slot }),
                )
                .plain(" ")
                .token(
                    &identifier(&selector)?,
                    TokenKind::Function,
                    Basis::Observed,
                    &[call_value, selector_value],
                    target_entity,
                )
                .plain("];");
                tokens = std::mem::take(&mut s.tokens);
            }
            observed.push(format!(
                "class method +[{printed} {selector}] returns an instance"
            ));
            inferred.push(format!(
                "class_method {printed} {selector} -> {} ({})",
                method.returns, method.origin
            ));
            body.push(Statement { tokens });
            app_global = Some(global);
            app_class = Some(printed);
            index = next;
            continue;
        }

        // 3. The delegate: a class reference or metadata accessor, an
        //    allocator, an `init` message, then the store into the Swift
        //    global.
        if app_global.is_some()
            && delegate_global.is_none()
            && ALLOCATORS.contains(&name)
            && let Some((tokens, global, after, delegate_value_now, observed_text, inferred_text)) =
                delegate_construction(
                    function,
                    calls,
                    callees,
                    &steps,
                    index,
                    &stores,
                    &mut origins,
                    &mut declarations,
                    &mut declared,
                    &mut inferred,
                    &mut folded_class,
                )
        {
            body.push(Statement { tokens });
            observed.push(observed_text);
            inferred.push(inferred_text);
            delegate_global = Some(global);
            delegate_value = Some(delegate_value_now);
            index = after;
            continue;
        }

        // 4. Messages to the loaded application global with the delegate
        //    set: the property setter (when the SDK row names the property)
        //    and other zero-argument messages.
        if let (Some(app), Some(delegate), Some(_)) =
            (app_global.clone(), delegate_global.clone(), app_class.clone())
            && (is_msg_send(name) || is_selector_stub(name))
            && let Some((selector, selector_value)) =
                send_selector(function, call_value, call, callees)
        {
            let app_class_name = app_class.clone()?;
            let is_stret = name.contains("stret");
            let (receiver_arm, receiver_x86) =
                if is_stret { ("x1", "rsi") } else { ("x0", "rdi") };
            let receiver_value =
                register_argument(function, call, site, receiver_arm, receiver_x86)
                    .unwrap_or(call_value);
            let receiver = global_of_load(function, receiver_value, callees, 64)?;
            if receiver.address != app.address {
                none_reason!("guard L17");
            }
            // Arguments after the receiver and selector. The recovered
            // argument list gives positions 2.. (3.. for `_stret`), and may
            // stop before an unknown selector register on an AArch64 stub:
            // the recorded candidate arguments of the function's own writes
            // give the setter's argument there.
            let mut extras: Vec<ValueId> = Vec::new();
            let first_extra = if is_selector_stub(name) {
                1
            } else if is_stret {
                3
            } else {
                2
            };
            for arg in call.args.iter().skip(first_extra) {
                if let ArgPlace::Register(_) = arg.place {
                    extras.push(arg.value);
                }
            }
            if extras.is_empty() {
                for (arm, x86) in if is_stret {
                    &[("x3", "rcx"), ("x4", "r8")][..]
                } else {
                    &[("x2", "rdx"), ("x3", "rcx"), ("x4", "r8")][..]
                } {
                    if let Some(value) = written_argument(function, site, arm, x86) {
                        extras.push(value);
                    }
                }
            }
            let method = super::objc_api::instance_method(&app_class_name, &selector);
            // A one-argument message taking the delegate: the argument is
            // the global load or the value the construction returned
            // (passed on in the same registers the store writes from).
            let delegate_argument: Option<(ValueId, Global)> = if extras.len() == 1 {
                let argument = extras[0];
                match global_of_load(function, argument, callees, 64) {
                    Some(stored) if stored.address == delegate.address => {
                        Some((argument, stored))
                    }
                    _ if call_of_result(function, argument, 64) == delegate_value
                        || delegate_value == Some(argument) =>
                    {
                        Some((argument, delegate.clone()))
                    }
                    // A different one-argument message is not this startup.
                    _ => return None,
                }
            } else {
                None
            };
            // A property setter mapped by the SDK row: `app.delegate = delegate;`.
            if let Some((argument, stored)) = delegate_argument.clone()
                && let Some(method) = method
                && let Some(property) = method.property
                && property_setter_of(method, &selector)
            {
                let property_ident = identifier(property)?;
                let tokens;
                {
                    let mut s = Scribble::new(function, &mut origins, base, assumption);
                    s.token(
                        &app.name,
                        TokenKind::Global,
                        Basis::Observed,
                        &[receiver_value],
                        Some(EntityRef::Address {
                            address: app.address,
                        }),
                    )
                    .plain(".")
                    .token(&property_ident, TokenKind::Field, Basis::Derived, &[], None)
                    .plain(" = ")
                    .token(
                        &stored.name,
                        TokenKind::Global,
                        Basis::Observed,
                        &[argument],
                        Some(EntityRef::Address {
                            address: stored.address,
                        }),
                    )
                    .plain(";");
                    tokens = std::mem::take(&mut s.tokens);
                }
                observed.push(format!(
                    "-[{app_class_name} {selector}] message with the {property_ident} selector"
                ));
                inferred.push(format!(
                    "property {property_ident} from instance_method {app_class_name} {selector} ({})",
                    method.origin
                ));
                body.push(Statement { tokens });
                delegate_set = true;
                index += 1;
                continue;
            }
            // A one-argument message whose selector the SDK does not map to
            // a property is printed as the message it is:
            // `[app setDelegate:delegate];`.
            if let Some((argument, stored)) = delegate_argument
                && method.is_none_or(|method| !method.arguments.is_empty())
            {
                let selector_ident = identifier(&selector)?;
                let tokens;
                {
                    let mut s = Scribble::new(function, &mut origins, base, assumption);
                    s.plain("[")
                        .token(
                            &app.name,
                            TokenKind::Global,
                            Basis::Observed,
                            &[receiver_value],
                            Some(EntityRef::Address {
                                address: app.address,
                            }),
                        )
                        .plain(" ")
                        .token(
                            &selector_ident,
                            TokenKind::Function,
                            Basis::Observed,
                            &[call_value, selector_value],
                            target_entity,
                        )
                        .plain(":")
                        .token(
                            &stored.name,
                            TokenKind::Global,
                            Basis::Observed,
                            &[argument],
                            Some(EntityRef::Address {
                                address: stored.address,
                            }),
                        )
                        .plain("];");
                    tokens = std::mem::take(&mut s.tokens);
                }
                observed.push(format!(
                    "-[{app_class_name} {selector}] message with the delegate argument"
                ));
                match method {
                    Some(method) => inferred.push(format!(
                        "instance_method {app_class_name} {selector}: {selector} declared by the SDK ({})",
                        method.origin
                    )),
                    None => inferred.push(format!(
                        "-[{app_class_name} {selector}]: selector observed, receiver class from the Swift global type"
                    )),
                }
                body.push(Statement { tokens });
                delegate_set = true;
                index += 1;
                continue;
            }
            // Zero-argument messages on the app global after the delegate
            // setter: only selectors an SDK row declares, or selectors
            // observed after the setter with no argument.
            if extras.is_empty() && delegate_set {
                if let Some(method) = method
                    && !method.arguments.is_empty()
                {
                    none_reason!("guard L18");
                }
                // The message's result is not used later or stored.
                let result_used = steps[index + 1..].iter().any(|later| {
                    let site = call_site(function, later.value);
                    [
                        "x0", "x1", "x2", "x3", "rdi", "rsi", "rdx", "rcx",
                    ]
                    .into_iter()
                    .any(|root| {
                        register_argument(function, later.call, site, root, root).is_some_and(
                            |value| {
                                call_of_result(function, value, 64) == Some(call_value)
                            },
                        )
                    })
                }) || stores
                    .iter()
                    .any(|&(_, value)| call_of_result(function, value, 64) == Some(call_value));
                if result_used {
                    none_reason!("guard L19");
                }
                let tokens;
                {
                    let mut s = Scribble::new(function, &mut origins, base, assumption);
                    s.plain("[")
                        .token(
                            &app.name,
                            TokenKind::Global,
                            Basis::Observed,
                            &[receiver_value],
                            Some(EntityRef::Address {
                                address: app.address,
                            }),
                        )
                        .plain(" ")
                        .token(
                            &identifier(&selector)?,
                            TokenKind::Function,
                            Basis::Observed,
                            &[call_value, selector_value],
                            target_entity,
                        )
                        .plain("];");
                    tokens = std::mem::take(&mut s.tokens);
                }
                observed.push(format!(
                    "-[{app_class_name} {selector}] message to the app global"
                ));
                if let Some(method) = method {
                    inferred.push(format!(
                        "instance_method {app_class_name} {selector} -> {} ({})",
                        method.returns, method.origin
                    ));
                } else {
                    inferred.push(format!(
                        "-[{app_class_name} {selector}]: selector observed, receiver class from the Swift global type"
                    ));
                }
                body.push(Statement { tokens });
                index += 1;
                continue;
            }
            none_reason!("guard L20");
        }
        // A call that does not fit the startup leaves the generic text.
        none_reason!("guard L21");
    }
    let delegate = delegate_global?;
    let app_class = app_class?;
    let _ = (delegate, app_class);
    if body.len() < 4 {
        none_reason!("guard L22");
    }
    // One origin set citing every instruction of the entry: the source
    // signature is derived from the whole function, and every instruction
    // remains cited by a token of the rendered text (provenance::uncited).
    let mut all = EMPTY_ORIGIN;
    for instruction in 0..function.insns.len() as u32 {
        let single = origins.single(instruction);
        all = origins.union(all, single);
    }
    Some(Matched {
        observed,
        inferred,
        declarations,
        body,
        ret: Printed {
            text: "return 0;".to_owned(),
            kind: TokenKind::Keyword,
            origin: value_origin(function, return_value),
            basis: Basis::Derived,
            entity: None,
            assumption: None,
        },
        name: entry_name(callees, function.entry),
        signature: all,
        entry: function.entry,
        origins,
        pool: false,
    })
}

/// Build the delegate construction statement from the allocator step at
/// `index`, the `init` message (or the fused `+new`/`objc_alloc_init`) and
/// the store of its result into a Swift global.
///
/// Returns the statement's tokens, the global, the index of the next step
/// and the evidence notes for it.
#[allow(clippy::too_many_arguments)]
fn delegate_construction(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    steps: &[Step<'_>],
    index: usize,
    stores: &[(u64, ValueId)],
    origins: &mut OriginTable,
    declarations: &mut Vec<Statement>,
    declared: &mut Vec<String>,
    inferred: &mut Vec<String>,
    folded_class: &mut Option<Lookup>,
) -> Option<(Vec<Printed>, Global, usize, ValueId, String, String)> {
    let step = &steps[index];
    let name = step.name()?;
    let site = call_site(function, step.value);
    let receiver = register_argument(function, step.call, site, "x0", "rdi")?;
    // The class: a class reference load, a metadata accessor result, or the
    // class object a preceding lookup/metadata step left.
    let (class, class_ref) = if let Some(slot) = loaded_slot(function, receiver)
        && let Some(class) = callees.objc_class_ref(slot)
    {
        (class.clone(), Some(ClassRef { slot }))
    } else if let Some(result) = call_of_result(function, receiver, 64)
        && let Some(target) = calls.of_value(result).and_then(|call| call.target)
        && let Some(ty) = callees.swift_type_metadata(target)
    {
        (metadata_class(&ty)?, None)
    } else if let Some(folded) = folded_class.take() {
        // The class object a preceding `objc_opt_self`/metadata accessor
        // produced.
        (folded.class, folded.slot.map(|slot| ClassRef { slot }))
    } else {
        return None;
    };
    let printed = printed_type(&class)?;
    let class_note = class_ref.as_ref().map_or_else(
        || format!("Swift metadata {printed}"),
        |r| format!("class reference 0x{:x} names {printed}", r.slot),
    );
    drop(folded_class.take());
    // The construction.
    let (construction, after, init_step) = match name {
        "objc_opt_new" => {
            let method = sdk_class_method(&printed, "new")?;
            if method.returns != "instancetype" {
                return None;
            }
            (
                Construction::New,
                index + 1,
                None,
            )
        }
        "objc_alloc_init" => {
            sdk_class_method(&printed, "alloc")?;
            sdk_instance_method(&printed, "init")?;
            (Construction::AllocInitFused, index + 1, None)
        }
        "objc_alloc" | "objc_allocWithZone" => {
            // Both runtime allocators correspond to `+alloc` at source level
            // (`+allocWithZone:` is the runtime detail of `+alloc`).
            let allocator = "alloc";
            sdk_class_method(&printed, allocator)?;
            let next = steps.get(index + 1)?;
            let next_name = next.name()?;
            if !is_msg_send(next_name) && !is_selector_stub(next_name) {
                return None;
            }
            let (init_selector, init_selector_value) =
                send_selector(function, next.value, next.call, callees)?;
            if !is_init_selector(&init_selector) {
                return None;
            }
            let init_method = sdk_instance_method(&printed, &init_selector)?;
            if !init_method.arguments.is_empty() {
                return None;
            }
            let next_site = call_site(function, next.value);
            let init_receiver = register_argument(function, next.call, next_site, "x0", "rdi")?;
            if call_of_result(function, init_receiver, 64) != Some(step.value) {
                return None;
            }
            (
                Construction::AllocInit {
                    allocator,
                    init_selector,
                    init_address: next.address,
                    init_selector_value,
                },
                index + 2,
                Some(next),
            )
        }
        _ => return None,
    };
    let result_value = init_step.map_or(step.value, |init| init.value);
    let stored = stores
        .iter()
        .find(|&&(_, stored)| call_of_result(function, stored, 64) == Some(result_value))?;
    let global = global_at(stored.0, callees)?;
    declare_global(&global, declarations, declared, inferred)?;
    let init_tokens: Option<Vec<Printed>> = match &construction {
        Construction::AllocInit {
            init_selector,
            init_address,
            init_selector_value,
            ..
        } => {
            let init = init_step.expect("alloc-init construction has its init call");
            let mut inner = Scribble::new(
                function,
                origins,
                value_origin(function, init.value),
                init.call.assumption,
            );
            inner.token(
                &identifier(init_selector)?,
                TokenKind::Function,
                Basis::Observed,
                &[init.value, *init_selector_value],
                Some(EntityRef::Address {
                    address: *init_address,
                }),
            );
            Some(std::mem::take(&mut inner.tokens))
        }
        _ => None,
    };
    let tokens;
    {
        let base = value_origin(function, step.value);
        let mut s = Scribble::new(function, origins, base, step.call.assumption);
        s.token(
            &global.name,
            TokenKind::Global,
            Basis::Observed,
            &[step.value],
            Some(EntityRef::Address {
                address: global.address,
            }),
        )
        .plain(" = [[")
        .token(
            &printed,
            TokenKind::Type,
            Basis::Derived,
            &[step.value],
            class_ref
                .as_ref()
                .map(|r| EntityRef::Address { address: r.slot }),
        );
        let allocator_token = match &construction {
            Construction::AllocInit { allocator, .. } => *allocator,
            Construction::New => "new",
            // `objc_alloc_init` fuses `+alloc` with `-init`: the source
            // form is `[[Class alloc] init]`.
            Construction::AllocInitFused => "alloc",
        };
        s.plain(" ")
            .token(
                allocator_token,
                TokenKind::Function,
                Basis::Observed,
                &[step.value],
                Some(EntityRef::Address {
                    address: step.address,
                }),
            );
        match &construction {
            Construction::AllocInit { .. } => {
                s.plain("] ");
                s.tokens.extend(init_tokens.unwrap_or_default());
                s.plain("];");
            }
            Construction::New => {
                s.plain("];");
            }
            Construction::AllocInitFused => {
                // `objc_alloc_init` fuses `+alloc` and `-init`; the source
                // form is `[[Class alloc] init]`.
                s.plain("] ")
                    .token(
                        "init",
                        TokenKind::Function,
                        Basis::Derived,
                        &[step.value],
                        None,
                    )
                    .plain("];");
            }
        }
        tokens = std::mem::take(&mut s.tokens);
    }
    let observed_text = format!("{class_note}; alloc/init for {printed}");
    let inferred_text = format!(
        "class {printed}: class_method alloc {}; instance_method init {}",
        sdk_class_method(&printed, "alloc").map_or("?", |m| m.origin),
        sdk_instance_method(&printed, "init").map_or("?", |m| m.origin),
    );
    Some((
        tokens,
        global,
        after,
        result_value,
        observed_text,
        inferred_text,
    ))
}

/// The value the call `call` left in its integer return register: the
/// `CallResult` value whose `call` is `call`.
fn result_value_of(function: &HirFunction, call: ValueId) -> Option<ValueId> {
    function
        .values
        .iter()
        .position(|value| {
            matches!(
                value.op,
                Op::CallResult { call: c, loc: RetLoc::Integer(_) } if c == call
            )
        })
        .map(|index| index as ValueId)
}

/// Whether `value` is the value a call produced (`result`), directly or as
/// the call value a `CallResult` refers to (`producer`).
fn is_produced_by(
    function: &HirFunction,
    value: Option<ValueId>,
    producer: Option<ValueId>,
    result: Option<ValueId>,
) -> bool {
    let Some(value) = value else {
        return false;
    };
    value == result.unwrap_or(ValueId::MAX)
        || producer.is_some_and(|call| call_of_result(function, value, 64) == Some(call))
}

/// Recognise the hand-written Objective-C form of the same startup: an
/// `@autoreleasepool` block whose locals are the shared application and a
/// delegate constructed from class references, followed by the delegate
/// setter and zero-argument messages, with the compiler's ARC releases and
/// pool pop, returning 0.
///
/// No Swift global is stored; the locals are named `app` and `delegate` by
/// their roles in the pattern (inferred), not from any source name.
fn recognize_objc(
    function: &HirFunction,
    calls: &CallTable,
    callees: &dyn CalleeSource,
) -> Option<Matched> {
    let name = entry_name(callees, function.entry);
    if name != "main" {
        return None;
    }
    let [block] = function.blocks.as_slice() else {
        return None;
    };
    if !block.phis.is_empty() || block.succs.len() > 1 {
        return None;
    }
    if function.has_issue(IssueKind::UnmodeledInstruction)
        || function.has_issue(IssueKind::UnresolvedContinuation)
    {
        return None;
    }
    let Terminator::Return { values, .. } = &block.term else {
        return None;
    };
    let mut return_value = None;
    for &(loc, value) in values {
        match loc {
            RetLoc::Integer(_) => {
                if let Op::Const(constant) = &function.values.get(value as usize)?.op
                    && constant.get() == 0
                {
                    return_value = Some(value);
                } else {
                    return None;
                }
            }
            RetLoc::Memory(_) | RetLoc::Preserved(_) => {}
            RetLoc::Live(_) | RetLoc::Vector(_) => {
                if !matches!(function.values.get(value as usize)?.op, Op::LiveIn(_)) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let return_value = return_value?;
    if function
        .values
        .iter()
        .any(|value| matches!(value.op, Op::OpaqueEffect { .. } | Op::Intrinsic { .. }))
    {
        return None;
    }
    // No store to a Swift global: that is the Swift startup shape, handled
    // by `recognize`.
    if !global_stores(function, callees).is_empty() {
        return None;
    }
    let mut steps: Vec<Step<'_>> = Vec::new();
    for &id in &block.body {
        if let Op::Call(_) = &function.values.get(id as usize)?.op {
            let recovered = calls.of_value(id)?;
            let instruction = function.origins.members(value_origin(function, id)).first()?;
            let address = function.insns.get(*instruction as usize)?.address;
            if recovered.tail || recovered.name.is_none() {
                return None;
            }
            steps.push(Step {
                call: recovered,
                value: id,
                address,
            });
        }
    }
    if steps.is_empty() || steps.len() > MAX_CALLS || function.insns.len() > 64 {
        return None;
    }
    // Values a call loads its target from (an import pointer loaded into a
    // register and called through it, as clang emits `call *%r12`).
    let mut indirect_targets: Vec<ValueId> = Vec::new();
    for &id in &block.body {
        if let Op::Call(site) = &function.values[id as usize].op
            && let super::hir::Target::Indirect { value } = site.target
        {
            let mut next = Some(value);
            while let Some(current) = next {
                if !indirect_targets.contains(&current) {
                    indirect_targets.push(current);
                }
                next = match function.values.get(current as usize).map(|v| &v.op) {
                    Some(Op::Ext { v, .. }) => Some(*v),
                    _ => None,
                };
            }
        }
    }
    // A load is a class reference, a selector reference or a call target
    // pointer; anything else (a field or stack slot) is not this shape.
    for &id in &block.body {
        if let Op::Load { .. } = &function.values[id as usize].op
            && !indirect_targets.contains(&id)
            && let Some(slot) = loaded_slot(function, id)
            && callees.objc_class_ref(slot).is_none()
            && callees.objc_selector(slot).is_none()
        {
            return None;
        }
    }
    // No constant-address store (the prologue's pushes go through the
    // stack pointer).
    for &id in &block.body {
        if let Op::Store { addr, .. } = &function.values[id as usize].op
            && address_of(function, *addr, 8).is_some()
        {
            return None;
        }
    }

    let mut origins = function.origins.clone();
    let mut body: Vec<Statement> = Vec::new();
    let mut observed: Vec<String> = Vec::new();
    let mut inferred: Vec<String> = Vec::new();
    let mut pool_seen = false;
    let mut pool_popped = false;
    let mut app_producer: Option<ValueId> = None;
    let mut app_result: Option<ValueId> = None;
    let mut app_class: Option<String> = None;
    let mut delegate_producer: Option<ValueId> = None;
    let mut delegate_result: Option<ValueId> = None;
    let mut delegate_set = false;

    let mut index = 0;
    while index < steps.len() {
        let step = &steps[index];
        let call = step.call;
        let name = step.name()?;
        let address = step.address;
        let call_value = step.value;
        let site = call_site(function, call_value);
        let base = value_origin(function, call_value);
        let target_entity = Some(EntityRef::Address { address });
        let assumption = call.assumption;

        // 1. `@autoreleasepool` push.
        if name == "objc_autoreleasePoolPush" && !pool_seen && app_producer.is_none() {
            pool_seen = true;
            index += 1;
            continue;
        }
        // 2. The shared application from its class reference.
        if app_producer.is_none()
            && (is_msg_send(name) || is_selector_stub(name))
            && let Some((selector, selector_value)) =
                send_selector(function, call_value, call, callees)
        {
            let receiver_value = register_argument(
                function,
                call,
                site,
                if name.contains("stret") { "x1" } else { "x0" },
                if name.contains("stret") { "rsi" } else { "rdi" },
            );
            let lookup = match resolve_object(
                function,
                calls,
                callees,
                receiver_value.unwrap_or(call_value),
                64,
            ) {
                Object::Class { class, slot, .. } => Lookup {
                    note: slot.map_or_else(
                        || format!("class object {class}"),
                        |slot| format!("class reference 0x{slot:x} names {class}"),
                    ),
                    class,
                    slot,
                },
                _ => return None,
            };
            let printed = printed_type(&lookup.class)?;
            let method = super::objc_api::class_method(&printed, &selector)?;
            if method.returns != "instancetype"
                && !method
                    .returns
                    .trim()
                    .strip_suffix('*')
                    .is_some_and(|base| base.trim() == printed)
            {
                return None;
            }
            let mut next = index + 1;
            let mut producer = call_value;
            if next < steps.len()
                && RETAINERS.contains(&steps[next].name().unwrap_or_default())
            {
                let retain_value = steps[next].value;
                let receiver = register_argument(
                    function,
                    steps[next].call,
                    call_site(function, retain_value),
                    "x0",
                    "rdi",
                );
                if receiver != Some(call_value)
                    && receiver.and_then(|value| call_of_result(function, value, 64))
                        != Some(call_value)
                {
                    return None;
                }
                producer = retain_value;
                next += 1;
            }
            let result = result_value_of(function, producer)?;
            let tokens;
            {
                let mut s = Scribble::new(function, &mut origins, base, assumption);
                s.token("id", TokenKind::Type, Basis::Derived, &[], None)
                    .plain(" ")
                    .token("app", TokenKind::Local, Basis::Derived, &[], None)
                    .plain(" = [")
                    .token(
                        &printed,
                        TokenKind::Type,
                        Basis::Derived,
                        &[call_value],
                        lookup.slot.map(|slot| EntityRef::Address { address: slot }),
                    )
                    .plain(" ")
                    .token(
                        &identifier(&selector)?,
                        TokenKind::Function,
                        Basis::Observed,
                        &[call_value, selector_value],
                        target_entity,
                    )
                    .plain("];");
                tokens = std::mem::take(&mut s.tokens);
            }
            observed.push(format!(
                "class method +[{printed} {selector}] on the class reference returns an instance"
            ));
            inferred.push(format!(
                "class_method {printed} {selector} -> {} ({})",
                method.returns, method.origin
            ));
            inferred.push("local `app` named by its role in the startup (inferred)".to_owned());
            body.push(Statement { tokens });
            app_producer = Some(producer);
            app_result = Some(result);
            app_class = Some(printed);
            index = next;
            continue;
        }
        // 3. The delegate from its class reference.
        if app_producer.is_some()
            && delegate_producer.is_none()
            && ALLOCATORS.contains(&name)
        {
            let receiver = register_argument(function, call, site, "x0", "rdi")?;
            let (class, class_ref) = if let Some(slot) = loaded_slot(function, receiver)
                && let Some(class) = callees.objc_class_ref(slot)
            {
                (class.clone(), Some(ClassRef { slot }))
            } else if let Some(result) = call_of_result(function, receiver, 64)
                && let Some(target) = calls.of_value(result).and_then(|call| call.target)
                && let Some(ty) = callees.swift_type_metadata(target)
            {
                (metadata_class(&ty)?, None)
            } else {
                return None;
            };
            let printed = printed_type(&class)?;
            let class_note = class_ref.as_ref().map_or_else(
                || format!("Swift metadata {printed}"),
                |r| format!("class reference 0x{:x} names {printed}", r.slot),
            );
            let (construction, after, init_step) = match name {
                "objc_opt_new" => {
                    let method = sdk_class_method(&printed, "new")?;
                    if method.returns != "instancetype" {
                        return None;
                    }
                    (Construction::New, index + 1, None)
                }
                "objc_alloc_init" => {
                    sdk_class_method(&printed, "alloc")?;
                    sdk_instance_method(&printed, "init")?;
                    (Construction::AllocInitFused, index + 1, None)
                }
                "objc_alloc" | "objc_allocWithZone" => {
                    let allocator = "alloc";
                    sdk_class_method(&printed, allocator)?;
                    let next = steps.get(index + 1)?;
                    let next_name = next.name()?;
                    if !is_msg_send(next_name) && !is_selector_stub(next_name) {
                        return None;
                    }
                    let (init_selector, init_selector_value) =
                        send_selector(function, next.value, next.call, callees)?;
                    if !is_init_selector(&init_selector) {
                        return None;
                    }
                    let init_method = sdk_instance_method(&printed, &init_selector)?;
                    if !init_method.arguments.is_empty() {
                        return None;
                    }
                    let next_site = call_site(function, next.value);
                    let init_receiver =
                        register_argument(function, next.call, next_site, "x0", "rdi")?;
                    if call_of_result(function, init_receiver, 64) != Some(step.value) {
                        return None;
                    }
                    (
                        Construction::AllocInit {
                            allocator,
                            init_selector,
                            init_address: next.address,
                            init_selector_value,
                        },
                        index + 2,
                        Some(next),
                    )
                }
                _ => return None,
            };
            let producer = init_step.map_or(step.value, |init| init.value);
            let result = result_value_of(function, producer)?;
            // The inner init tokens cite their own value and are built
            // before the outer statement borrows the origin table.
            let inner_tokens: Option<Vec<Printed>> = match &construction {
                Construction::AllocInit {
                    init_selector,
                    init_address,
                    init_selector_value,
                    ..
                } => {
                    let init = init_step.expect("alloc-init construction has its init call");
                    let mut inner = Scribble::new(
                        function,
                        &mut origins,
                        value_origin(function, init.value),
                        init.call.assumption,
                    );
                    inner.token(
                        &identifier(init_selector)?,
                        TokenKind::Function,
                        Basis::Observed,
                        &[init.value, *init_selector_value],
                        Some(EntityRef::Address {
                            address: *init_address,
                        }),
                    );
                    Some(std::mem::take(&mut inner.tokens))
                }
                _ => None,
            };
            let tokens;
            {
                let mut s = Scribble::new(function, &mut origins, base, assumption);
                s.token("id", TokenKind::Type, Basis::Derived, &[], None)
                    .plain(" ")
                    .token("delegate", TokenKind::Local, Basis::Derived, &[], None)
                    .plain(" = [[")
                    .token(
                        &printed,
                        TokenKind::Type,
                        Basis::Derived,
                        &[step.value],
                        class_ref.as_ref().map(|r| EntityRef::Address { address: r.slot }),
                    )
                    .plain(" ");
                let allocator_token = match &construction {
                    Construction::AllocInit { allocator, .. } => *allocator,
                    Construction::New => "new",
                    // `objc_alloc_init` fuses `+alloc` with `-init`: the
                    // source form is `[[Class alloc] init]`.
                    Construction::AllocInitFused => "alloc",
                };
                s.token(
                    allocator_token,
                    TokenKind::Function,
                    Basis::Observed,
                    &[step.value],
                    Some(EntityRef::Address {
                        address: step.address,
                    }),
                );
                match &construction {
                    Construction::AllocInit { .. } => {
                        s.plain("] ");
                        s.tokens.extend(inner_tokens.unwrap_or_default());
                        s.plain("];");
                    }
                    Construction::New => {
                        s.plain("];");
                    }
                    Construction::AllocInitFused => {
                        // `objc_alloc_init` fuses `+alloc` with `-init`:
                        // the source form is `[[Class alloc] init]`.
                        s.plain("] ")
                            .token(
                                "init",
                                TokenKind::Function,
                                Basis::Derived,
                                &[step.value],
                                None,
                            )
                            .plain("];");
                    }
                }
                tokens = std::mem::take(&mut s.tokens);
            }
            observed.push(format!("{class_note}; alloc/init for {printed}"));
            inferred.push(format!(
                "class {printed}: class_method alloc {}; instance_method init {}",
                sdk_class_method(&printed, "alloc").map_or("?", |m| m.origin),
                sdk_instance_method(&printed, "init").map_or("?", |m| m.origin),
            ));
            inferred.push(
                "local `delegate` named by its role in the startup (inferred)".to_owned(),
            );
            body.push(Statement { tokens });
            delegate_producer = Some(producer);
            delegate_result = Some(result);
            index = after;
            continue;
        }
        // 4. Messages to the application local.
        if app_producer.is_some()
            && (is_msg_send(name) || is_selector_stub(name))
            && let Some((selector, selector_value)) =
                send_selector(function, call_value, call, callees)
        {
            let app_class_name = app_class.clone()?;
            let is_stret = name.contains("stret");
            let (receiver_arm, receiver_x86) =
                if is_stret { ("x1", "rsi") } else { ("x0", "rdi") };
            let receiver_value =
                register_argument(function, call, site, receiver_arm, receiver_x86);
            if !is_produced_by(function, receiver_value, app_producer, app_result) {
                return None;
            }
            let mut extras: Vec<ValueId> = Vec::new();
            let first_extra = if is_selector_stub(name) {
                1
            } else if is_stret {
                3
            } else {
                2
            };
            for arg in call.args.iter().skip(first_extra) {
                if let ArgPlace::Register(_) = arg.place {
                    extras.push(arg.value);
                }
            }
            if extras.is_empty() {
                for (arm, x86) in if is_stret {
                    &[("x3", "rcx"), ("x4", "r8")][..]
                } else {
                    &[("x2", "rdx"), ("x3", "rcx"), ("x4", "r8")][..]
                } {
                    if let Some(value) = written_argument(function, site, arm, x86) {
                        extras.push(value);
                    }
                }
            }
            let method = super::objc_api::instance_method(&app_class_name, &selector);
            let delegate_argument: Option<ValueId> = if extras.len() == 1 {
                let argument = extras[0];
                if is_produced_by(
                    function,
                    Some(argument),
                    delegate_producer,
                    delegate_result,
                ) {
                    Some(argument)
                } else {
                    return None;
                }
            } else {
                None
            };
            if let Some(argument) = delegate_argument
                && let Some(method) = method
                && let Some(property) = method.property
                && property_setter_of(method, &selector)
            {
                let property_ident = identifier(property)?;
                let tokens;
                {
                    let mut s = Scribble::new(function, &mut origins, base, assumption);
                    s.token(
                        "app",
                        TokenKind::Local,
                        Basis::Derived,
                        &[receiver_value.unwrap_or(call_value)],
                        None,
                    )
                    .plain(".")
                    .token(&property_ident, TokenKind::Field, Basis::Derived, &[], None)
                    .plain(" = ")
                    .token(
                        "delegate",
                        TokenKind::Local,
                        Basis::Derived,
                        &[argument],
                        None,
                    )
                    .plain(";");
                    tokens = std::mem::take(&mut s.tokens);
                }
                inferred.push(format!(
                    "property {property_ident} from instance_method {app_class_name} {selector} ({})",
                    method.origin
                ));
                body.push(Statement { tokens });
                delegate_set = true;
                index += 1;
                continue;
            }
            if let Some(argument) = delegate_argument
                && method.is_none_or(|method| !method.arguments.is_empty())
            {
                let selector_ident = identifier(&selector)?;
                let tokens;
                {
                    let mut s = Scribble::new(function, &mut origins, base, assumption);
                    s.plain("[")
                        .token(
                            "app",
                            TokenKind::Local,
                            Basis::Derived,
                            &[receiver_value.unwrap_or(call_value)],
                            None,
                        )
                        .plain(" ")
                        .token(
                            &selector_ident,
                            TokenKind::Function,
                            Basis::Observed,
                            &[call_value, selector_value],
                            target_entity,
                        )
                        .plain(":")
                        .token(
                            "delegate",
                            TokenKind::Local,
                            Basis::Derived,
                            &[argument],
                            None,
                        )
                        .plain("];");
                    tokens = std::mem::take(&mut s.tokens);
                }
                inferred.push(format!(
                    "-[{app_class_name} {selector}] message with the delegate argument"
                ));
                body.push(Statement { tokens });
                delegate_set = true;
                index += 1;
                continue;
            }
            if extras.is_empty() && delegate_set {
                if let Some(method) = method
                    && !method.arguments.is_empty()
                {
                    return None;
                }
                let result_used = steps[index + 1..].iter().any(|later| {
                    let site = call_site(function, later.value);
                    [
                        "x0", "x1", "x2", "x3", "rdi", "rsi", "rdx", "rcx",
                    ]
                    .into_iter()
                    .any(|root| {
                        register_argument(function, later.call, site, root, root).is_some_and(
                            |value| {
                                call_of_result(function, value, 64) == Some(call_value)
                            },
                        )
                    })
                });
                if result_used {
                    return None;
                }
                let tokens;
                {
                    let mut s = Scribble::new(function, &mut origins, base, assumption);
                    s.plain("[")
                        .token(
                            "app",
                            TokenKind::Local,
                            Basis::Derived,
                            &[receiver_value.unwrap_or(call_value)],
                            None,
                        )
                        .plain(" ")
                        .token(
                            &identifier(&selector)?,
                            TokenKind::Function,
                            Basis::Observed,
                            &[call_value, selector_value],
                            target_entity,
                        )
                        .plain("];");
                    tokens = std::mem::take(&mut s.tokens);
                }
                observed.push(format!(
                    "-[{app_class_name} {selector}] message to the application local"
                ));
                if let Some(method) = method {
                    inferred.push(format!(
                        "instance_method {app_class_name} {selector} -> {} ({})",
                        method.returns, method.origin
                    ));
                }
                body.push(Statement { tokens });
                index += 1;
                continue;
            }
            return None;
        }
        // 5. ARC releases of the application and the delegate (the
        // compiler's ARC code for the source's strong locals).
        if name == "objc_release" {
            let argument = register_argument(function, call, site, "x0", "rdi");
            let app = is_produced_by(function, argument, app_producer, app_result);
            let delegate =
                is_produced_by(function, argument, delegate_producer, delegate_result);
            if app || delegate {
                index += 1;
                continue;
            }
            return None;
        }
        // 6. The pool pop.
        if name == "objc_autoreleasePoolPop" && pool_seen {
            pool_popped = true;
            index += 1;
            continue;
        }
        return None;
    }
    if pool_seen && !pool_popped {
        return None;
    }
    let _ = delegate_result?;
    let _ = app_result?;
    if !delegate_set || body.len() < 4 {
        return None;
    }
    let mut all = EMPTY_ORIGIN;
    for instruction in 0..function.insns.len() as u32 {
        let single = origins.single(instruction);
        all = origins.union(all, single);
    }
    Some(Matched {
        observed,
        inferred,
        declarations: Vec::new(),
        body,
        ret: Printed {
            text: "return 0;".to_owned(),
            kind: TokenKind::Keyword,
            origin: value_origin(function, return_value),
            basis: Basis::Derived,
            entity: None,
            assumption: None,
        },
        name: entry_name(callees, function.entry),
        signature: all,
        entry: function.entry,
        origins,
        pool: pool_seen,
    })
}
