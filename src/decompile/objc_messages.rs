//! Objective-C message sends of one decompiled function: the selector and,
//! where it is soundly known, the class of the receiver at each call to
//! `objc_msgSend`, its super, struct-return and floating-point variants, and
//! the `objc_msgSend$<selector>` stubs of newer toolchains.
//!
//! What each fact rests on is kept with it:
//!
//! * the selector is observed when the selector argument (x1 / rsi; rdx for
//!   the x86-64 `_stret` entry points) is a load from a slot the image's
//!   metadata lists as a selector reference, or when the callee is a
//!   selector stub whose name the metadata (or a symbol) gives; it is
//!   inferred when SSA data flow joins loads of selector references that all
//!   hold the same selector;
//! * the receiver is a class object when the receiver argument is a load
//!   from a class reference (observed slot, the class the metadata names),
//!   or the result of `objc_opt_self` / `objc_opt_class` on such a load
//!   (the runtime returns the class object it was given); an instance of a
//!   class when the value is the result of `objc_alloc` /
//!   `objc_allocWithZone` / `objc_alloc_init` / `objc_opt_new` on a class
//!   reference (observed slot) or on a Swift metadata accessor result (a
//!   call to a function whose symbol names the type's metadata accessor);
//!   an instance of the static class type of a Swift global it was loaded
//!   from (`CalleeSource::data_swift_type`); a result of `-init...` on an
//!   instance or of a class method declared by the built-in SDK table to
//!   return `instancetype` or the receiver class; `objc_retain`,
//!   `objc_retainAutoreleasedReturnValue` and the other ARC pass-through
//!   helpers, as well as phi joins and extensions, keep the class of the
//!   value they carry; `self` when it is the entry value of the receiver
//!   register in a function the name tables call `-[Class selector]` or
//!   `+[Class selector]` (the runtime calls an IMP with its receiver
//!   there, so the class is the method's class or a subclass of it);
//!   `super` at a call to `objc_msgSendSuper2` / `objc_msgSendSuper` in
//!   such a method (lookup starts at the method's class's superclass).
//!   Anything else is unknown: no class is guessed.
//!
//! The receiver facts beyond the original class-reference load and
//! allocator are carried only by `renders_objc_source` profiles (the
//! Objective-C source layer): the older message-annotated profiles keep
//! their frozen bytes and use [`sends_legacy`], which reads only class
//! reference slots, allocators on class references, `self` and `super`.
//!
//! [`annotate`] prints each send as a comment on its call's line, after the
//! call, which is printed as before (see `docs/pseudocode-semantics.md`),
//! and names the method a function implements above its definition.

use super::calls::{ArgPlace, CallTable, CalleeSource, RecoveredCall};
use super::hir::{ArgLoc, CallSite, Function, Op, Terminator, ValueId, VarId};
use super::id_hash::IdMap;
use super::origin::InsnIx;
use crate::ssa::Variable;
use std::collections::HashMap;

/// Phi inputs followed back for one selector or receiver.
const MAX_PHI_VISITS: usize = 32;
/// Longest selector or class name printed in a comment.
const MAX_PRINTED_NAME: usize = 256;

/// The runtime entry point a send calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// `objc_msgSend`, `objc_msgSend_fpret`, `objc_msgSend_fp2ret`.
    Send,
    /// `objc_msgSend_stret` (x86-64: the struct return pointer comes first).
    SendStret,
    /// `objc_msgSendSuper2` / `objc_msgSendSuper` (and their `_stret`
    /// forms): the first argument is a `struct objc_super *`.
    Super,
    SuperStret,
    /// An `objc_msgSend$<selector>` stub at this address.
    Stub(u64),
}

impl Entry {
    fn of(name: &str) -> Option<Self> {
        match name {
            "objc_msgSend" | "objc_msgSend_fpret" | "objc_msgSend_fp2ret" => Some(Self::Send),
            "objc_msgSend_stret" => Some(Self::SendStret),
            "objc_msgSendSuper2" | "objc_msgSendSuper" => Some(Self::Super),
            "objc_msgSendSuper2_stret" | "objc_msgSendSuper_stret" => Some(Self::SuperStret),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Send => "objc_msgSend",
            Self::SendStret => "objc_msgSend_stret",
            Self::Super => "objc_msgSendSuper2",
            Self::SuperStret => "objc_msgSendSuper2_stret",
            Self::Stub(_) => "objc_msgSend_stub",
        }
    }

    fn is_super(self) -> bool {
        matches!(self, Self::Super | Self::SuperStret)
    }
}

/// What the selector of a send rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectorBasis {
    /// Observed: the argument is a load from this selector reference.
    SelectorReference(u64),
    /// Observed: the name of the selector stub the call reaches.
    StubName(u64),
    /// Inferred: SSA joins loads of these selector references, which all
    /// hold the selector.
    Dataflow(Vec<u64>),
}

impl SelectorBasis {
    pub fn observed(&self) -> bool {
        !matches!(self, Self::Dataflow(_))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::SelectorReference(_) => "selector_reference",
            Self::StubName(_) => "stub_name",
            Self::Dataflow(_) => "dataflow",
        }
    }
}

/// What is known of the receiver of a send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receiver {
    /// The class object itself, loaded from this class reference: the
    /// lookup is the class's class methods.
    ClassObject {
        class: String,
        slot: u64,
    },
    /// The result of `objc_alloc` / `objc_allocWithZone` / `objc_alloc_init`
    /// / `objc_opt_new` on a class loaded from this class reference: an
    /// instance of exactly that class, unless the class overrides `+alloc`
    /// (which the caller checks against the class tables).
    Allocated {
        class: String,
        slot: u64,
        allocator: String,
    },
    /// The result of an allocator on the metadata pointer a Swift type
    /// metadata accessor returns: an instance of that type. `accessor` is
    /// the function address of the `$s...CMa` symbol.
    AllocatedFromMetadata {
        class: String,
        accessor: u64,
        allocator: String,
    },
    /// A value loaded from a Swift global whose symbol carries a static
    /// class type (`Fixture.app : NSApplication`): an instance of that
    /// class. `global` is the printed name of the data symbol when known.
    SwiftGlobal {
        class: String,
        address: u64,
        global: Option<String>,
    },
    /// A value loaded from an imported global object pointer (`NSApp`):
    /// the import's name at the pointer slot is a global the built-in SDK
    /// table declares as a pointer to a class (`NSApp` is
    /// `NSApplication *`), so the value is an instance of that class.
    /// `global` is the printed import name, `slot` the import pointer slot.
    GlobalInstance {
        class: String,
        slot: u64,
        global: String,
    },
    /// A value loaded from a Swift global whose symbol carries a metatype
    /// (`X.Type`): the class object of that class.
    SwiftGlobalClass {
        class: String,
        address: u64,
        global: Option<String>,
    },
    /// The result of a message send that returns an instance of a known
    /// class: `-init...` on an instance (or a method declared `instancetype`)
    /// keeps the receiver's class; a method whose built-in SDK declaration
    /// returns `instancetype` or a pointer to a known class returns an
    /// instance of that class.
    MessageInstance {
        class: String,
        selector: String,
        class_method: bool,
        receiver_class: String,
    },
    /// `self` of a method of `class`: an instance (an instance method) or
    /// the class object (a class method) of the class or of a subclass.
    SelfOf {
        class: String,
        class_method: bool,
    },
    /// `super` in a method of `class`: lookup starts at its superclass.
    Super {
        class: String,
        class_method: bool,
    },
    Unknown,
}

impl Receiver {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ClassObject { .. } => "class_reference",
            Self::Allocated { .. } => "allocated_instance",
            Self::AllocatedFromMetadata { .. } => "swift_metadata_instance",
            Self::SwiftGlobal { .. } => "swift_global_instance",
            Self::GlobalInstance { .. } => "sdk_global_instance",
            Self::SwiftGlobalClass { .. } => "swift_global_class",
            Self::MessageInstance { .. } => "message_result",
            Self::SelfOf { .. } => "self",
            Self::Super { .. } => "super",
            Self::Unknown => "unknown",
        }
    }

    pub fn class(&self) -> Option<&str> {
        match self {
            Self::ClassObject { class, .. }
            | Self::Allocated { class, .. }
            | Self::AllocatedFromMetadata { class, .. }
            | Self::SwiftGlobal { class, .. }
            | Self::GlobalInstance { class, .. }
            | Self::SwiftGlobalClass { class, .. }
            | Self::MessageInstance { class, .. }
            | Self::SelfOf { class, .. }
            | Self::Super { class, .. } => Some(class),
            Self::Unknown => None,
        }
    }

    /// Whether the receiver is a class object (the lookup is the class's
    /// class methods) rather than an instance.
    pub fn is_class_object(&self) -> bool {
        matches!(
            self,
            Self::ClassObject { .. }
                | Self::SwiftGlobalClass { .. }
                | Self::SelfOf {
                    class_method: true,
                    ..
                }
                | Self::Super {
                    class_method: true,
                    ..
                }
        )
    }

    /// The receiver's class chain, most specific first, from which the
    /// built-in SDK table can be asked for the sent selector's declaration:
    /// the receiver class followed by its SDK-declared superclasses (the
    /// protocol a Swift global's static type is, then its superclasses).
    /// `None` for an unknown receiver.
    pub fn class_chain(&self) -> Option<Vec<String>> {
        let class = self.class()?;
        let mut chain = vec![class.to_owned()];
        let mut current = class;
        let mut steps = 0;
        while let Some(parent) = super::objc_api::superclass(current) {
            steps += 1;
            if steps > 32 || chain.iter().any(|known| known == parent) {
                break;
            }
            chain.push(parent.to_owned());
            current = parent;
        }
        Some(chain)
    }

    /// The printed name of the Swift global a receiver was loaded from.
    pub fn global_name(&self) -> Option<&str> {
        match self {
            Self::SwiftGlobal { global, .. } | Self::SwiftGlobalClass { global, .. } => {
                global.as_deref()
            }
            _ => None,
        }
    }
}

/// One message send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSend {
    /// Address of the call (or tail jump) instruction.
    pub address: u64,
    /// The call instruction in the function's instruction table.
    pub instruction: InsnIx,
    pub entry: Entry,
    pub selector: String,
    pub selector_basis: SelectorBasis,
    pub receiver: Receiver,
    pub tail: bool,
}

/// The method a function implements, by the name the tables give its
/// entry: `(class, class_method, selector)` of `-[Class sel]`,
/// `+[Class sel]` or `-[Class(Category) sel]`.
///
/// The name source answers this through `objc_class_ref` at the IMP's
/// address (see `callees::Builder::objc`), so the answer is recorded in a
/// decompilation's callee log like every other.
pub fn method_of(callees: &dyn CalleeSource, entry: u64) -> Option<(String, bool, String)> {
    let name = callees.objc_class_ref(entry)?;
    let (class_method, class, _, selector) = crate::macho_meta_query::parse_method_name(&name)?;
    (!class.is_empty() && !selector.is_empty())
        .then(|| (class.to_owned(), class_method, selector.to_owned()))
}

/// The runtime entry point and, for a stub, the selector its name carries.
pub fn send_entry(call: &RecoveredCall, callees: &dyn CalleeSource) -> Option<(Entry, Option<String>)> {
    entry_of(call, callees)
}

fn entry_of(call: &RecoveredCall, callees: &dyn CalleeSource) -> Option<(Entry, Option<String>)> {
    if let Some(entry) = call.name.as_deref().and_then(Entry::of) {
        return Some((entry, None));
    }
    // A selector stub is printed as `objc_msgSend_<selector as identifier>`;
    // the selector itself is the name source's answer for the stub's
    // address (see `callees::Builder::objc`).
    if !call.name.as_deref()?.starts_with("objc_msgSend_") {
        return None;
    }
    let target = call.target?;
    let selector = callees.objc_selector(target)?;
    (!selector.is_empty()).then_some((Entry::Stub(target), Some(selector)))
}

fn root_of(function: &Function, var: VarId) -> Option<&str> {
    match &function.vars.get(var as usize)?.variable {
        Variable::Register { root } => Some(root.as_str()),
        _ => None,
    }
}

/// The recorded call site of every call and tail call, by the instruction
/// call recovery gives it (`calls::recover`).
fn call_sites(function: &Function) -> IdMap<InsnIx, &CallSite> {
    let mut out = IdMap::default();
    for block in &function.blocks {
        for &id in &block.body {
            let value = function.value(id);
            if let Op::Call(site) = &value.op
                && let Some(&instruction) = function.origins.members(value.origin).first()
            {
                out.insert(instruction, site.as_ref());
            }
        }
        if let Terminator::TailCall { site, .. } = &block.term
            && block.insn_count > 0
        {
            out.insert(block.first_insn + block.insn_count - 1, site.as_ref());
        }
    }
    out
}

/// The value register `arm` / `x86` holds at the call: the recorded
/// candidate argument (the runtime's entry points always read the receiver
/// and selector registers), else the recovered argument.
fn argument(
    function: &Function,
    call: &RecoveredCall,
    site: Option<&CallSite>,
    arm: &str,
    x86: &str,
) -> Option<ValueId> {
    let named = |var: VarId| root_of(function, var).is_some_and(|root| root == arm || root == x86);
    site.and_then(|site| {
        site.args.iter().find_map(|arg| {
            let ArgLoc::Register(var) = arg.loc;
            named(var).then_some(arg.value)
        })
    })
    .or_else(|| {
        call.args.iter().find_map(|arg| match arg.place {
            ArgPlace::Register(var) if named(var) => Some(arg.value),
            _ => None,
        })
    })
}

/// The constant address a value holds.
fn const_address(function: &Function, value: ValueId) -> Option<u64> {
    let Op::Const(address) = &function.values.get(value as usize)?.op else {
        return None;
    };
    u64::try_from(address.get()).ok()
}

/// The constant slot a value is loaded from.
fn slot_of(function: &Function, value: ValueId) -> Option<u64> {
    let Op::Load { addr, .. } = &function.values.get(value as usize)?.op else {
        return None;
    };
    const_address(function, *addr)
}

/// The call site recorded with the call value `call` (`Op::Call`).
fn call_site_of(function: &Function, call: ValueId) -> Option<&CallSite> {
    match &function.values.get(call as usize)?.op {
        Op::Call(site) => Some(site.as_ref()),
        _ => None,
    }
}

/// The selector a value holds: one load of a selector reference
/// (observed), or a join whose every input resolves to the same selector
/// (inferred).
fn selector_of(
    function: &Function,
    value: ValueId,
    callees: &dyn CalleeSource,
) -> Option<(String, SelectorBasis)> {
    if let Some(slot) = slot_of(function, value) {
        return callees
            .objc_selector(slot)
            .map(|selector| (selector, SelectorBasis::SelectorReference(slot)));
    }
    let mut pending = vec![value];
    let mut seen = Vec::new();
    let mut slots = Vec::new();
    let mut found: Option<String> = None;
    while let Some(next) = pending.pop() {
        if seen.contains(&next) {
            continue;
        }
        if seen.len() >= MAX_PHI_VISITS {
            return None;
        }
        seen.push(next);
        match &function.values.get(next as usize)?.op {
            Op::Phi { inputs, .. } => pending.extend(inputs.iter().map(|(_, input)| *input)),
            _ => {
                let slot = slot_of(function, next)?;
                let selector = callees.objc_selector(slot)?;
                if found.as_ref().is_some_and(|known| *known != selector) {
                    return None;
                }
                found = Some(selector);
                if !slots.contains(&slot) {
                    slots.push(slot);
                }
            }
        }
    }
    let selector = found?;
    slots.sort_unstable();
    Some((selector, SelectorBasis::Dataflow(slots)))
}

/// Runtime allocators whose result is an instance of the class passed in
/// the first argument (`objc/objc-internal.h`, `NSObject.mm`): a class
/// reference load, or a Swift type metadata accessor result.
const ALLOCATORS: [&str; 4] = [
    "objc_alloc",
    "objc_allocWithZone",
    "objc_alloc_init",
    "objc_opt_new",
];

/// ARC runtime helpers that return their first argument unchanged
/// (`/usr/lib/libobjc.A.dylib`, Clang ARC): the receiver class passes
/// through them.
const PASS_THROUGH: [&str; 8] = [
    "objc_retain",
    "objc_retainAutoreleasedReturnValue",
    "objc_retainAutorelease",
    "objc_retainAutoreleaseReturnValue",
    "objc_autorelease",
    "objc_autoreleaseReturnValue",
    "objc_claimAutoreleasedReturnValue",
    "objc_unsafeClaimAutoreleasedReturnValue",
];

/// Whether `selector` is an Objective-C `init` family selector (clang's
/// method family rule: `init`, or `init` followed by a non-lowercase
/// letter or `:`).
fn is_init_selector(selector: &str) -> bool {
    let Some(rest) = selector.strip_prefix("init") else {
        return false;
    };
    rest.is_empty() || rest.starts_with(':') || rest.starts_with(|c: char| c.is_ascii_uppercase())
}

/// The class a normalized SDK return type names, when it is a pointer to a
/// known Objective-C class (`NSApplication *`, `__kindof` normalized away).
/// `id`, `instancetype`, `void`, scalars, unknown types and parameterized
/// types give `None`.
///
/// The pointer must be to the plain class name: the spelling before `*` has
/// to be a C identifier of a class the SDK table knows. A lightweight
/// generic (`NSArray<NSString *> *`), a protocol qualification
/// (`NSView<SomeProtocol> *`), `id`/`Class`, `void *` and the NSError
/// out-parameter double pointer (`-error:` returns `NSError **`, written
/// below as `NSError * *`) are not instances of that class and stay unknown
/// unless a concrete class is named (rules of C type spelling for object
/// pointers; the table's normalized return type carries no nullability).
fn declared_instance_class(returns: &str) -> Option<&str> {
    let base = returns.trim().strip_suffix('*')?.trim();
    let mut chars = base.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    super::objc_api::is_known_type(base).then_some(base)
}

/// The class whose `isa` pointer a class object holds (`-class` on a class
/// object), when it is the very class the class object stands for. A
/// message sent to the result is a class method of that class, so its
/// receiver is [`Receiver::ClassObject`] with the slot the class object was
/// loaded from.
fn class_object_result(receiver: &Receiver, selector: &str, returns: Option<&str>) -> Option<Receiver> {
    if !receiver.is_class_object() || selector != "class" || returns != Some("Class") {
        return None;
    }
    match receiver {
        Receiver::ClassObject { class, slot } | Receiver::SwiftGlobalClass { class, address: slot, .. } => {
            Some(Receiver::ClassObject {
                class: class.clone(),
                slot: *slot,
            })
        }
        _ => None,
    }
}

/// The receiver class of a message send's result. Only rules that hold by
/// language or declared SDK contract are used: `-init...` on an instance,
/// allocators, and a method whose SDK declaration returns `instancetype` or
/// a known class pointer. Everything else is unknown.
fn message_result(receiver: &Receiver, selector: &str) -> Receiver {
    let (class, class_object) = match receiver {
        Receiver::ClassObject { class, .. } | Receiver::SwiftGlobalClass { class, .. } => {
            (class.as_str(), true)
        }
        Receiver::SelfOf {
            class,
            class_method,
        }
        | Receiver::Super {
            class,
            class_method,
        } => (class.as_str(), *class_method),
        Receiver::Allocated { class, .. }
        | Receiver::AllocatedFromMetadata { class, .. }
        | Receiver::SwiftGlobal { class, .. }
        | Receiver::GlobalInstance { class, .. }
        | Receiver::MessageInstance { class, .. } => (class.as_str(), false),
        Receiver::Unknown => return Receiver::Unknown,
    };
    let returns =
        super::objc_api::method(class, class_object, selector).map(|method| method.returns);
    if let Some(found) = class_object_result(receiver, selector, returns) {
        return found;
    }
    let init = !class_object && is_init_selector(selector);
    let allocate = class_object && matches!(selector, "alloc" | "allocWithZone:" | "new");
    if init || allocate || returns == Some("instancetype") {
        return Receiver::MessageInstance {
            class: class.to_owned(),
            selector: selector.to_owned(),
            class_method: class_object,
            receiver_class: class.to_owned(),
        };
    }
    // A declared class pointer: a class factory (`+sharedApplication`
    // returning `NSApplication *`), or any method whose return type the
    // SDK declares as pointer to a known class. A subclass instance may be
    // returned where the declaration is `__kindof`; the declared class is
    // the static type.
    if let Some(returned) = returns.and_then(declared_instance_class) {
        return Receiver::MessageInstance {
            class: returned.to_owned(),
            selector: selector.to_owned(),
            class_method: class_object,
            receiver_class: class.to_owned(),
        };
    }
    Receiver::Unknown
}

/// Whether a Swift static type can name a class instance or class object:
/// a nominal type, not a Swift standard-library value type, tuple, array,
/// dictionary, optional or function type. `NSApplication`,
/// `Fixture.Delegate` and `NSApplication.Type` qualify; `Swift.Int`,
/// `Swift.Optional<NSApplication>` and `(Swift.Int, Swift.Int)` do not.
fn class_like_swift_type(swift_type: &str) -> Option<&str> {
    let ty = swift_type.trim();
    if ty.is_empty()
        || ty.starts_with("Swift.")
        || ty.contains(['<', '>', '[', ']', '(', ')', ',', ' '])
    {
        return None;
    }
    Some(ty)
}

/// The class identity a receiver proves: the class name and whether the
/// value is a class object or an instance.
fn receiver_identity(receiver: &Receiver) -> Option<(&str, bool)> {
    match receiver {
        Receiver::ClassObject { class, .. } | Receiver::SwiftGlobalClass { class, .. } => {
            Some((class, true))
        }
        Receiver::SelfOf {
            class,
            class_method,
        }
        | Receiver::Super {
            class,
            class_method,
        } => Some((class, *class_method)),
        Receiver::Allocated { class, .. }
        | Receiver::AllocatedFromMetadata { class, .. }
        | Receiver::SwiftGlobal { class, .. }
        | Receiver::GlobalInstance { class, .. }
        | Receiver::MessageInstance { class, .. } => Some((class, false)),
        Receiver::Unknown => None,
    }
}

/// Resolves the receiver of a message send from the value in the receiver
/// register. Memoized by value; a cycle in SSA phi inputs is unknown.
pub struct ReceiverResolver<'a> {
    function: &'a Function,
    calls: &'a CallTable,
    callees: &'a dyn CalleeSource,
    owner: Option<(String, bool, String)>,
    /// The recorded call site of every call, by call instruction.
    call_sites: IdMap<InsnIx, &'a CallSite>,
    /// Whether the receiver facts past the original rules (class
    /// reference loads, allocators on class references, `self`, `super`)
    /// apply: the `renders_objc_source` layer only.
    extended: bool,
    memo: HashMap<ValueId, Receiver>,
    visiting: Vec<ValueId>,
}

impl<'a> ReceiverResolver<'a> {
    /// The resolver of one function's sends with the extended receiver
    /// facts of the Objective-C source layer (`renders_objc_source`).
    pub fn extended(
        function: &'a Function,
        calls: &'a CallTable,
        callees: &'a dyn CalleeSource,
    ) -> Self {
        Self {
            function,
            calls,
            callees,
            owner: method_of(callees, function.entry),
            call_sites: call_sites(function),
            extended: true,
            memo: HashMap::new(),
            visiting: Vec::new(),
        }
    }

    /// The receiver of a message send call: the class the value in the
    /// receiver register proves, `Receiver::Super` for a `super` send
    /// (lookup starts at the superclass of the method's class), `Unknown`
    /// when nothing proves it.
    pub fn send_receiver(&mut self, call: &RecoveredCall) -> Receiver {
        let Some((entry, _)) = entry_of(call, self.callees) else {
            return Receiver::Unknown;
        };
        if entry.is_super() {
            return match &self.owner {
                Some((class, class_method, _)) => Receiver::Super {
                    class: class.clone(),
                    class_method: *class_method,
                },
                None => Receiver::Unknown,
            };
        }
        let stret = matches!(entry, Entry::SendStret);
        let (arm, x86) = if stret {
            ("x1", "rsi")
        } else {
            ("x0", "rdi")
        };
        // The recorded candidate of the receiver register, else the
        // recovered argument.
        let named = |var: VarId| root_of(self.function, var).is_some_and(|root| root == arm || root == x86);
        let value = call
            .args
            .iter()
            .find_map(|arg| match arg.place {
                ArgPlace::Register(var) if named(var) => Some(arg.value),
                _ => None,
            })
            .or_else(|| {
                self.call_sites.get(&call.instruction).and_then(|site| {
                    site.args.iter().find_map(|arg| {
                        let ArgLoc::Register(var) = arg.loc;
                        named(var).then_some(arg.value)
                    })
                })
            });
        value.map_or(Receiver::Unknown, |value| self.receiver_of(value))
    }

    /// The receiver's class chain for a message send call: the receiver
    /// class followed by its SDK-declared superclasses. For a `super` send
    /// the chain starts at the SDK's superclass of the method's class
    /// (`Receiver::Super`'s class): the message looks up methods there.
    /// `None` for an unknown receiver or a superclass the table does not
    /// declare.
    pub fn send_chain(&mut self, call: &RecoveredCall) -> Option<Vec<String>> {
        let receiver = self.send_receiver(call);
        let class = match receiver {
            Receiver::Super { class, .. } => super::objc_api::superclass(&class)?.to_owned(),
            other => other.class_chain()?.remove(0),
        };
        let mut chain = vec![class.clone()];
        let mut current = class.as_str();
        loop {
            let Some(parent) = super::objc_api::superclass(current) else {
                break;
            };
            if chain.len() >= 64 || chain.iter().any(|known| known == parent) {
                break;
            }
            chain.push(parent.to_owned());
            current = parent;
        }
        Some(chain)
    }

    /// The SDK declaration that accounts for every argument printed after
    /// the receiver and the selector of a message send whose selector is
    /// `selector`: `explicit` is that printed argument count. `None` when
    /// the receiver is not known, the selector is not declared on the
    /// receiver's class chain, or the declaration's count differs.
    ///
    /// The lookup is the class's class methods when the receiver is a
    /// class object (`Receiver::is_class_object`) and instance methods
    /// otherwise; a `super` send looks from the SDK superslass of the
    /// method's class.
    pub fn send_declaration(
        &mut self,
        call: &RecoveredCall,
        selector: &str,
        explicit: usize,
    ) -> Option<&'static super::objc_api::Method> {
        let receiver = self.send_receiver(call);
        let class_method = receiver.is_class_object();
        let chain = self.send_chain(call)?;
        let chain: Vec<&str> = chain.iter().map(String::as_str).collect();
        sdk_arguments_match(&chain, class_method, selector, explicit)
    }

    fn receiver_of(&mut self, value: ValueId) -> Receiver {
        if let Some(known) = self.memo.get(&value) {
            return known.clone();
        }
        if self.visiting.contains(&value) {
            return Receiver::Unknown;
        }
        self.visiting.push(value);
        let resolved = self.resolve(value);
        self.visiting.pop();
        self.memo.insert(value, resolved.clone());
        resolved
    }

    fn resolve(&mut self, value: ValueId) -> Receiver {
        let function = self.function;
        let Some(found) = function.values.get(value as usize) else {
            return Receiver::Unknown;
        };
        match &found.op {
            Op::Ext { v, .. } => {
                let v = *v;
                self.receiver_of(v)
            }
            Op::Phi { inputs, .. } => {
                let inputs: Vec<ValueId> = inputs.iter().map(|(_, input)| *input).collect();
                self.joined_receiver(&inputs)
            }
            Op::Select { t, f, .. } => {
                let (t, f) = (*t, *f);
                self.joined_receiver(&[t, f])
            }
            Op::Load { addr, .. } => {
                let addr = *addr;
                match const_address(function, addr) {
                    Some(address) => self.load_receiver(address),
                    None => Receiver::Unknown,
                }
            }
            Op::CallResult { call, .. } => {
                let call = *call;
                self.call_result_receiver(call)
            }
            Op::LiveIn(var) => {
                let var = *var;
                match (
                    &self.owner,
                    function.vars.get(var as usize).map(|var| &var.variable),
                ) {
                    (Some((class, class_method, _)), Some(Variable::Register { root }))
                        if root == "x0" || root == "rdi" =>
                    {
                        Receiver::SelfOf {
                            class: class.clone(),
                            class_method: *class_method,
                        }
                    }
                    _ => Receiver::Unknown,
                }
            }
            _ => Receiver::Unknown,
        }
    }

    /// Every input must prove the same class and kind; the first input's
    /// provenance is kept.
    fn joined_receiver(&mut self, inputs: &[ValueId]) -> Receiver {
        if !self.extended {
            return Receiver::Unknown;
        }
        let mut merged: Option<Receiver> = None;
        for &input in inputs {
            let resolved = self.receiver_of(input);
            let keep = match merged.take() {
                None => {
                    if resolved == Receiver::Unknown {
                        return Receiver::Unknown;
                    }
                    Some(resolved)
                }
                Some(first) => {
                    if receiver_identity(&first) == receiver_identity(&resolved) {
                        Some(first)
                    } else {
                        return Receiver::Unknown;
                    }
                }
            };
            merged = keep;
        }
        merged.unwrap_or(Receiver::Unknown)
    }

    /// The receiver a load from `address` proves: a class reference's
    /// class object, or the static class type of a Swift global.
    fn load_receiver(&self, address: u64) -> Receiver {
        if let Some(class) = self.callees.objc_class_ref(address) {
            return Receiver::ClassObject {
                class,
                slot: address,
            };
        }
        if !self.extended {
            return Receiver::Unknown;
        }
        // An import pointer slot bound to an SDK global object variable
        // (`NSApp` is `NSApplication *`): the load reads that global.
        if let Some(class) = self.callees.import_pointer_class(address) {
            let class = class
                .trim()
                .strip_suffix('*')
                .unwrap_or(class.trim())
                .trim()
                .to_owned();
            let global = self
                .callees
                .constant_literals()
                .and_then(|literals| literals.import_pointer(address))
                .map(|import| import.name.clone())
                .unwrap_or_else(|| format!("import_0x{address:x}"));
            return Receiver::GlobalInstance {
                class,
                slot: address,
                global,
            };
        }
        let declared = self.callees.data_swift_type(address);
        let Some(swift_type) = declared.as_deref().and_then(class_like_swift_type) else {
            return Receiver::Unknown;
        };
        let global = self.callees.data_name(address);
        if let Some(class) = swift_type.strip_suffix(".Type") {
            return Receiver::SwiftGlobalClass {
                class: class.to_owned(),
                address,
                global,
            };
        }
        Receiver::SwiftGlobal {
            class: swift_type.to_owned(),
            address,
            global,
        }
    }

    /// The class reference slot a value is a load from, through extensions
    /// and joins that all name the same class.
    fn class_ref_of(&self, value: ValueId) -> Option<(String, u64)> {
        self.class_ref_through(value, &mut Vec::new())
    }

    fn class_ref_through(&self, value: ValueId, seen: &mut Vec<ValueId>) -> Option<(String, u64)> {
        if seen.contains(&value) || seen.len() >= MAX_PHI_VISITS {
            return None;
        }
        seen.push(value);
        let result = match &self.function.values.get(value as usize)?.op {
            Op::Ext { v, .. } => self.class_ref_through(*v, seen),
            Op::Phi { inputs, .. } => {
                let mut found: Option<(String, u64)> = None;
                for (_, input) in inputs.iter() {
                    let next = self.class_ref_through(*input, seen)?;
                    match &found {
                        None => found = Some(next),
                        Some(first) if first.0 != next.0 => return None,
                        Some(_) => {}
                    }
                }
                found
            }
            Op::Load { addr, .. } => {
                let slot = const_address(self.function, *addr)?;
                let class = self.callees.objc_class_ref(slot)?;
                Some((class, slot))
            }
            _ => None,
        };
        seen.pop();
        result
    }

    /// The Swift metadata accessor call and its type path when a value is
    /// the metadata pointer such a call returns, through extensions and
    /// joins of one accessor.
    fn metadata_accessor_of(&self, value: ValueId) -> Option<(String, u64)> {
        self.metadata_accessor_through(value, &mut Vec::new())
    }

    fn metadata_accessor_through(
        &self,
        value: ValueId,
        seen: &mut Vec<ValueId>,
    ) -> Option<(String, u64)> {
        if seen.contains(&value) || seen.len() >= MAX_PHI_VISITS {
            return None;
        }
        seen.push(value);
        let result = match &self.function.values.get(value as usize)?.op {
            Op::Ext { v, .. } => self.metadata_accessor_through(*v, seen),
            Op::Phi { inputs, .. } => {
                let mut found: Option<(String, u64)> = None;
                for (_, input) in inputs.iter() {
                    let next = self.metadata_accessor_through(*input, seen)?;
                    match &found {
                        None => found = Some(next),
                        Some(first) if *first != next => return None,
                        Some(_) => {}
                    }
                }
                found
            }
            Op::CallResult { call, .. } => {
                let recovered = self.calls.of_value(*call)?;
                let target = recovered.target?;
                let class = self.callees.swift_type_metadata(target)?;
                (!class.is_empty()).then_some((class, target))
            }
            _ => None,
        };
        seen.pop();
        result
    }

    /// What a value returned by the call `call` proves of its class.
    fn call_result_receiver(&mut self, call: ValueId) -> Receiver {
        let function = self.function;
        let calls = self.calls;
        let Some(recovered) = calls.of_value(call) else {
            return Receiver::Unknown;
        };
        let Some(name) = recovered.name.as_deref() else {
            return Receiver::Unknown;
        };
        if !self.extended {
            return self.released_call_result(call, recovered, name);
        }
        let site = call_site_of(function, call);
        if PASS_THROUGH.contains(&name) {
            return argument(function, recovered, site, "x0", "rdi")
                .map_or(Receiver::Unknown, |value| self.receiver_of(value));
        }
        if name == "objc_opt_self" || name == "objc_opt_class" {
            let Some(arg) = argument(function, recovered, site, "x0", "rdi") else {
                return Receiver::Unknown;
            };
            return self
                .class_ref_of(arg)
                .map_or(Receiver::Unknown, |(class, slot)| Receiver::ClassObject {
                    class,
                    slot,
                });
        }
        if ALLOCATORS.contains(&name) {
            let Some(arg) = argument(function, recovered, site, "x0", "rdi") else {
                return Receiver::Unknown;
            };
            if let Some((class, slot)) = self.class_ref_of(arg) {
                return Receiver::Allocated {
                    class,
                    slot,
                    allocator: name.to_owned(),
                };
            }
            if let Some((class, accessor)) = self.metadata_accessor_of(arg) {
                return Receiver::AllocatedFromMetadata {
                    class,
                    accessor,
                    allocator: name.to_owned(),
                };
            }
            return Receiver::Unknown;
        }
        self.message_result_of_call(call, recovered)
            .unwrap_or(Receiver::Unknown)
    }

    /// The receiver facts of the profiles before the Objective-C source
    /// layer: an allocator on a class reference names the allocated
    /// class; nothing else returned by a call is a receiver class.
    fn released_call_result(
        &self,
        call: ValueId,
        recovered: &RecoveredCall,
        name: &str,
    ) -> Receiver {
        let function = self.function;
        if !ALLOCATORS.contains(&name) {
            return Receiver::Unknown;
        }
        let site = call_site_of(function, call);
        let Some(arg) = argument(function, recovered, site, "x0", "rdi") else {
            return Receiver::Unknown;
        };
        self.class_ref_of(arg)
            .map_or(Receiver::Unknown, |(class, slot)| Receiver::Allocated {
                class,
                slot,
                allocator: name.to_owned(),
            })
    }

    /// The receiver class a message send's result carries, when its
    /// selector and receiver are recovered and the method rule proves one.
    fn message_result_of_call(
        &mut self,
        call: ValueId,
        recovered: &RecoveredCall,
    ) -> Option<Receiver> {
        let function = self.function;
        let callees = self.callees;
        let (entry, stub_selector) = entry_of(recovered, callees)?;
        let site = call_site_of(function, call);
        let stret = matches!(entry, Entry::SendStret | Entry::SuperStret);
        let (receiver_arg, selector_arg) = if stret {
            (
                argument(function, recovered, site, "x1", "rsi"),
                argument(function, recovered, site, "x2", "rdx"),
            )
        } else {
            (
                argument(function, recovered, site, "x0", "rdi"),
                argument(function, recovered, site, "x1", "rsi"),
            )
        };
        let receiver = if entry.is_super() {
            match &self.owner {
                Some((class, class_method, _)) => Receiver::Super {
                    class: class.clone(),
                    class_method: *class_method,
                },
                None => return None,
            }
        } else {
            let receiver = self.receiver_of(receiver_arg?);
            (receiver != Receiver::Unknown).then_some(receiver)?
        };
        let selector = match (entry, stub_selector) {
            (Entry::Stub(stub), Some(selector)) => Some((selector, SelectorBasis::StubName(stub))),
            _ => selector_arg.and_then(|value| selector_of(function, value, callees)),
        };
        let (selector, _) = selector?;
        Some(message_result(&receiver, &selector))
    }
}

/// Every message send of a function whose selector is recovered, in call
/// table order, and how many sends had none.
/// One Objective-C message send of the function with the receiver facts
/// of the extended rules (`ReceiverResolver`): the call instruction, the
/// selector, the receiver class and whether the receiver is a class
/// object, and whether it is a `super` send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendFact {
    pub instruction: InsnIx,
    pub class: Option<String>,
    pub class_method: bool,
    pub selector: String,
    pub super_send: bool,
}

/// The receiver class facts of every message send the call table recovers,
/// by call instruction, from the extended rules of the source layer.
/// A call that is not a message send is absent; a send whose receiver
/// class is unknown is present with `class: None`.
pub fn send_facts(
    function: &Function,
    calls: &CallTable,
    callees: &dyn CalleeSource,
) -> Vec<SendFact> {
    let owner = method_of(callees, function.entry);
    let sites = call_sites(function);
    let mut resolver = ReceiverResolver {
        function,
        calls,
        callees,
        owner,
        call_sites: sites.clone(),
        extended: true,
        memo: HashMap::new(),
        visiting: Vec::new(),
    };
    let mut out = Vec::new();
    for call in &calls.calls {
        let Some((entry, stub_selector)) = entry_of(call, callees) else {
            continue;
        };
        let site = sites.get(&call.instruction).copied();
        let stret = matches!(entry, Entry::SendStret | Entry::SuperStret);
        let receiver = if entry.is_super() {
            match &resolver.owner {
                Some((class, class_method, _)) => Receiver::Super {
                    class: class.clone(),
                    class_method: *class_method,
                },
                None => Receiver::Unknown,
            }
        } else {
            let receiver_arg = if stret {
                argument(function, call, site, "x1", "rsi")
            } else {
                argument(function, call, site, "x0", "rdi")
            };
            receiver_arg.map_or(Receiver::Unknown, |value| resolver.receiver_of(value))
        };
        let selector = match (entry, stub_selector) {
            (Entry::Stub(_), Some(selector)) => selector,
            _ => {
                let selector_arg = if stret {
                    argument(function, call, site, "x2", "rdx")
                } else {
                    argument(function, call, site, "x1", "rsi")
                };
                match selector_arg.and_then(|value| selector_of(function, value, callees)) {
                    Some((selector, _)) => selector,
                    // A selector reference the SSA value no longer names:
                    // the recovered call's own selector still states it.
                    None => match call.selector.clone() {
                        Some(selector) => selector,
                        None => continue,
                    },
                }
            }
        };
        out.push(SendFact {
            instruction: call.instruction,
            class: receiver.class().map(str::to_owned),
            class_method: receiver.is_class_object(),
            selector,
            super_send: entry.is_super(),
        });
    }
    out
}

pub fn sends(
    function: &Function,
    calls: &CallTable,
    callees: &dyn CalleeSource,
) -> (Vec<MessageSend>, usize) {
    sends_with(function, calls, callees, true)
}

/// The sends of a profile before the Objective-C source layer: the
/// original receiver rules only, so its frozen comments keep their bytes.
pub fn sends_legacy(
    function: &Function,
    calls: &CallTable,
    callees: &dyn CalleeSource,
) -> (Vec<MessageSend>, usize) {
    sends_with(function, calls, callees, false)
}

fn sends_with(
    function: &Function,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    extended: bool,
) -> (Vec<MessageSend>, usize) {
    let owner = method_of(callees, function.entry);
    let sites = call_sites(function);
    let mut resolver = ReceiverResolver {
        function,
        calls,
        callees,
        owner,
        call_sites: sites.clone(),
        extended,
        memo: HashMap::new(),
        visiting: Vec::new(),
    };
    let mut out = Vec::new();
    let mut unresolved = 0;
    for call in &calls.calls {
        let Some((entry, stub_selector)) = entry_of(call, callees) else {
            continue;
        };
        let Some(address) = function
            .insns
            .get(call.instruction as usize)
            .map(|insn| insn.address)
        else {
            continue;
        };
        let site = sites.get(&call.instruction).copied();
        let stret = matches!(entry, Entry::SendStret | Entry::SuperStret);
        let (receiver_arg, selector_arg) = if stret {
            (
                argument(function, call, site, "x1", "rsi"),
                argument(function, call, site, "x2", "rdx"),
            )
        } else {
            (
                argument(function, call, site, "x0", "rdi"),
                argument(function, call, site, "x1", "rsi"),
            )
        };
        let selector = match (entry, stub_selector) {
            (Entry::Stub(stub), Some(selector)) => Some((selector, SelectorBasis::StubName(stub))),
            _ => selector_arg.and_then(|value| selector_of(function, value, callees)),
        };
        let Some((selector, selector_basis)) = selector else {
            unresolved += 1;
            continue;
        };
        let receiver = if entry.is_super() {
            match &resolver.owner {
                Some((class, class_method, _)) => Receiver::Super {
                    class: class.clone(),
                    class_method: *class_method,
                },
                None => Receiver::Unknown,
            }
        } else {
            receiver_arg.map_or(Receiver::Unknown, |value| resolver.receiver_of(value))
        };
        out.push(MessageSend {
            address,
            instruction: call.instruction,
            entry,
            selector,
            selector_basis,
            receiver,
            tail: call.tail,
        });
    }
    (out, unresolved)
}

/// A name from the image as it may appear inside a C comment: printable
/// ASCII without `*/`, cut to a bound.
pub fn comment_safe(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if out.len() >= MAX_PRINTED_NAME {
            out.push_str("...");
            break;
        }
        if c.is_ascii_graphic() && c != '*' && c != '\\' {
            out.push(c);
        } else {
            out.push('?');
        }
    }
    out
}

/// The comment printed after a send's call.
pub fn comment(send: &MessageSend) -> String {
    let selector = comment_safe(&send.selector);
    // The Swift global a receiver came from: its printed data name, else
    // its address.
    let global = |name: &Option<String>, address: u64| match name {
        Some(name) if !name.is_empty() => comment_safe(name),
        _ => format!("0x{address:x}"),
    };
    let mut text = match &send.receiver {
        Receiver::ClassObject { class, .. } => format!("[{} {selector}]", comment_safe(class)),
        Receiver::Allocated {
            class, allocator, ..
        } => format!(
            "[({} instance) {selector}] receiver from {allocator}",
            comment_safe(class)
        ),
        Receiver::AllocatedFromMetadata {
            class,
            accessor,
            allocator,
        } => format!(
            "[({} instance) {selector}] receiver from {allocator} of Swift metadata accessor at 0x{accessor:x}",
            comment_safe(class)
        ),
        Receiver::SwiftGlobal {
            class,
            address,
            global: name,
        } => format!(
            "[{} {selector}] receiver class from Swift global {}",
            comment_safe(class),
            global(name, *address)
        ),
        Receiver::GlobalInstance {
            class,
            slot,
            global: name,
        } => format!(
            "[{} {selector}] receiver class from imported global {} (0x{slot:x})",
            comment_safe(class),
            comment_safe(name)
        ),
        Receiver::SwiftGlobalClass {
            class,
            address,
            global: name,
        } => format!(
            "[{} {selector}] class object from Swift global {}",
            comment_safe(class),
            global(name, *address)
        ),
        Receiver::MessageInstance {
            class,
            selector: via,
            class_method,
            receiver_class,
        } => format!(
            "[{} {selector}] receiver class from {}[{} {}]",
            comment_safe(class),
            if *class_method { '+' } else { '-' },
            comment_safe(receiver_class),
            comment_safe(via)
        ),
        Receiver::SelfOf {
            class,
            class_method,
        } => format!(
            "[self {selector}] self: {} {} or a subclass",
            if *class_method {
                "class"
            } else {
                "instance of"
            },
            comment_safe(class)
        ),
        Receiver::Super { class, .. } => {
            format!(
                "[super {selector}] lookup from the superclass of {}",
                comment_safe(class)
            )
        }
        Receiver::Unknown => format!("[? {selector}] receiver class unknown"),
    };
    if !send.selector_basis.observed() {
        text.push_str("; selector inferred");
    }
    format!("/* objc: {text} */")
}

// ---------------------------------------------------------------------
// Call-line noise for message sends under the Objective-C source layer
// ---------------------------------------------------------------------

/// The number of arguments a selector's colons name.
pub fn selector_arguments(selector: &str) -> usize {
    selector.bytes().filter(|&byte| byte == b':').count()
}

/// The selector-stub naming the call table prints for an
/// `objc_msgSend_<selector>` stub (`calls::Kind::SendStub`): the stub does
/// not prove the sent method's arity, but its name and the metadata's
/// selector answer the message it sends.
pub fn stub_send_name(call: &RecoveredCall) -> Option<&str> {
    let name = call.name.as_deref()?;
    name.starts_with("objc_msgSend_")
        .then_some(name)
        .filter(|name| {
            !matches!(
                *name,
                "objc_msgSend_fpret" | "objc_msgSend_fp2ret" | "objc_msgSend_stret"
            )
        })
}

/// The selector a selector stub sends: the name the stub's address answers
/// (`CalleeSource::objc_selector`).
pub fn stub_selector(call: &RecoveredCall, callees: &dyn CalleeSource) -> Option<String> {
    stub_send_name(call)?;
    let selector = callees.objc_selector(call.target?)?;
    (!selector.is_empty()).then_some(selector)
}

/// The SDK declaration that gives a send its argument count: the first
/// class of the receiver's class chain that declares or inherits a method
/// of the selector's kind (instance or class methods). The lookup starts at
/// those classes only: a selector declared solely on a class the receiver
/// is not known to be proves nothing.
pub fn sdk_declaration(
    class_chain: &[&str],
    class_method: bool,
    selector: &str,
) -> Option<&'static super::objc_api::Method> {
    class_chain
        .iter()
        .find_map(|class| super::objc_api::method(class, class_method, selector))
}

/// The SDK declaration that accounts for every argument printed after the
/// receiver and the selector of a message send: the declared selector's
/// colons, the declared row's arguments and `explicit_arguments` agree.
/// `None` when no class of the chain declares the selector or any count
/// disagrees, and the call keeps its inferred-argument note.
pub fn sdk_arguments_match(
    class_chain: &[&str],
    class_method: bool,
    selector: &str,
    explicit_arguments: usize,
) -> Option<&'static super::objc_api::Method> {
    let declared = sdk_declaration(class_chain, class_method, selector)?;
    (selector_arguments(selector) == explicit_arguments
        && declared.arguments.len() == explicit_arguments)
        .then_some(declared)
}


/// that holds its call (lines that cite the call instruction), and name the
/// Objective-C method the function implements above its definition.
/// Returns how many sends were annotated.
///
/// `profile` picks the receiver rules: an Objective-C source-layer profile
/// (`renders_objc_source`) gets the extended receiver facts; every older
/// message-annotated profile keeps the original rules' comments.
pub fn annotate(
    profile: &'static super::profile::SemanticProfile,
    function: &Function,
    calls: &CallTable,
    callees: &dyn CalleeSource,
    decompilation: &mut crate::decompile::Decompilation,
) -> usize {
    let (found, _) = if profile.renders_objc_source() {
        sends(function, calls, callees)
    } else {
        sends_legacy(function, calls, callees)
    };
    let mut annotated = 0;
    // The line of each send: the first that cites its call instruction's
    // bytes (profiles with call-site evidence), else the first whose callee
    // name token was derived from the call instruction.
    let names_call = |line: &crate::decompile::SourceLine, send: &MessageSend| {
        line.tokens.iter().any(|token| {
            matches!(
                token.kind,
                super::tokens::TokenKind::Function | super::tokens::TokenKind::Import
            ) && function
                .origins
                .members(token.origin)
                .contains(&send.instruction)
        })
    };
    let mut at: Vec<(usize, usize)> = Vec::new();
    for (index, send) in found.iter().enumerate() {
        let lines = &decompilation.lines;
        let line = lines
            .iter()
            .position(|line| {
                line.call_sites
                    .iter()
                    .any(|site| site.source.address == send.address)
            })
            .or_else(|| lines.iter().position(|line| names_call(line, send)));
        if let Some(line) = line {
            at.push((line, index));
        }
    }
    at.sort_unstable();
    for (line, index) in at {
        let line = &mut decompilation.lines[line];
        line.text.push(' ');
        line.text.push_str(&comment(&found[index]));
        annotated += 1;
    }
    if let Some((class, class_method, selector)) = method_of(callees, function.entry) {
        let name = format!(
            "// Objective-C method: {}[{} {}]",
            if class_method { '+' } else { '-' },
            comment_safe(&class),
            comment_safe(&selector)
        );
        let definition = calls
            .definition_name
            .clone()
            .unwrap_or_else(|| format!("sub_{:x}", function.entry));
        let call = format!(" {definition}(");
        let at = decompilation
            .lines
            .iter()
            .position(|line| line.text.contains(&call))
            .unwrap_or(0);
        decompilation.lines.insert(
            at,
            crate::decompile::SourceLine {
                text: name,
                source: None,
                call_sites: Vec::new(),
                stack_accesses: Vec::new(),
                tokens: Vec::new(),
            },
        );
    }
    annotated
}
