//! Swift runtime/ARC intrinsics and Swift standard-library call names.
//!
//! Swift-compiled pseudocode calls runtime entry points the Swift source
//! never spells (`swift_retain`, `swift_bridgeObjectRetain`, `swift_beginAccess`,
//! `swift_isUniquelyReferenced_nonNull_native`, `swift_allocObject`, `__trap`,
//! ...) and calls standard-library or Foundation entry points printed from
//! their mangled symbols (`_sSlsE9dropFirst...`, `Swift_String_hasPrefix_...`,
//! `_ss17_NativeDictionaryV8setValue...`, `dispatch_thunk_of_Foundation_...`).
//! This module classifies those names soundly:
//!
//! * [`runtime_role`] and [`runtime_evidence`] answer, for an exact known
//!   Swift/Objective-C runtime symbol, what role the call plays, whether the
//!   Swift language hides it (compiler-inserted bookkeeping), whether its
//!   result is consumed by surrounding generated code, and why;
//!   [`is_implicit_swift_runtime`] is the same question as a predicate for
//!   callers that only omit standalone calls;
//! * [`swift_call_name`] decodes a Swift standard-library, Foundation or
//!   metadata/thunk symbol (raw mangling or the decompiler's printed
//!   descriptive identifier) into a readable Swift call name with its
//!   receiver kind, qualified path, declaration-style display, argument
//!   labels and the evidence it came from;
//! * [`swift_empty_collection`] classifies the empty collection storage
//!   singletons (`_swiftEmptyArrayStorage`, ...).
//!
//! Soundness rules:
//!
//! * Runtime names are matched only by exact table entry after removing an
//!   optional `&`, call arguments, a symbol version (`@...`) and Mach-O's
//!   extra leading underscore (or the `swiftEmpty...` spelling without one).
//!   No name is classified by a `swift_` prefix rule.
//! * Raw mangled symbols are decoded only by the in-tree Swift demangler
//!   ([`crate::demangle_swift`]) and [`crate::swift_names`]. When a
//!   specialization suffix (`Tg5`, `Tt1g5`, `Ts5`, `Tf4...`, ...) or the
//!   160-byte printed-identifier bound leaves the symbol partially decoded,
//!   the longest prefix that demangles completely to one callable entity is
//!   used and the undecoded suffix is stated in `evidence`; no name is
//!   guessed from a substring.
//! * Printed descriptive identifiers (`c_identifier` of demangled text) are
//!   parsed by their printed columns. Standard-library/Foundation modules
//!   get their qualified path, labels and accessor/thunk kinds; application
//!   module columns (`Module.Type.member...`, `Owner_member[_specialized]`)
//!   give the readable owner path and member with `kind`/`is_thunk`, and
//!   their labels are left unknown because the printed spelling lost the
//!   label punctuation. For printed identifiers, labels exist only for the
//!   standard-library/Foundation members listed in `descriptive_labels` and
//!   are otherwise left empty (unknown). A label is never inferred from an
//!   identifier's spelling.
//! * Private discriminators (`33_<hash>LL`) and the `Swift.` / `Foundation.`
//!   module qualifier are omitted from the readable path, as
//!   [`crate::swift_names`] does for application Swift names.
//!
//! Every function is total: malformed, truncated or overlong input returns
//! `None` and never panics.

use crate::demangle_swift::{self, Demangled};
use crate::swift_names::{self, SwiftNameKind, SwiftSymbol};

/// Longest printed name accepted (Swift symbol names are bounded at 4096 by
/// the demangler; descriptive identifiers are bounded at 160 by the
/// decompiler).
const MAX_INPUT: usize = 4_096;
/// Longest descriptive identifier accepted.
const MAX_DESCRIPTIVE: usize = 1_024;
/// Longest partially decoded symbol scanned for a complete base prefix.
const MAX_PREFIX_SCAN: usize = 640;

// ---------------------------------------------------------------------------
// Runtime intrinsics
// ---------------------------------------------------------------------------

/// What a Swift/Objective-C runtime entry point does for compiled Swift code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeRole {
    /// Reference/bridge-object retain (`swift_retain`,
    /// `swift_bridgeObjectRetain`, `objc_retain`, ...).
    ImplicitRetain,
    /// Reference/release (`swift_release`, `swift_bridgeObjectRelease`,
    /// `objc_release`, ...).
    ImplicitRelease,
    /// Exclusive-access begin/end guard (`swift_beginAccess`,
    /// `swift_endAccess`).
    AccessGuard,
    /// Copy-on-write uniqueness test or box uniqueness helper.
    UniqueCheck,
    /// Storage allocation/initialization (`swift_allocObject`,
    /// `swift_initStaticObject`, `swift_allocBox`, ...).
    Allocation,
    /// Object/storage deallocation or destruction
    /// (`swift_deallocObject`, `swift_deallocClassInstance`,
    /// `swift_unknownObjectWeakDestroy`, ...).
    Deinit,
    /// Trap or fatal-error reporting (`__trap`, `swift_unexpectedError`,
    /// `swift_deletedMethodError`, ...).
    Trap,
    /// A runtime helper that is none of the above (metadata lookup, dynamic
    /// cast, weak load/store, one-time initialization, error propagation,
    /// empty-collection storage, autorelease pool scope, ...).
    Other,
}

/// The facts recorded for an exact known runtime symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeEvidence {
    /// Canonical runtime symbol name as the Swift runtime exports it
    /// (`swift_retain`, `__trap`, `_swiftEmptyArrayStorage`, ...).
    pub symbol: &'static str,
    /// The role the symbol plays.
    pub role: RuntimeRole,
    /// Whether Swift source never spells this call (compiler-inserted
    /// runtime bookkeeping). `false` for traps, autorelease pool scopes and
    /// other source-visible operations.
    pub implicit: bool,
    /// Whether the call returns a value that the surrounding generated code
    /// consumes (a retained object, a uniqueness test result, an allocation
    /// pointer, ...). A void or opaque bookkeeping call is `false`.
    pub result_visible: bool,
    /// Why the symbol has this role in Swift source.
    pub reason: &'static str,
    /// Evidence class: the runtime ABI group the exact name belongs to.
    pub evidence: &'static str,
}

struct RuntimeEntry {
    symbol: &'static str,
    role: RuntimeRole,
    implicit: bool,
    result_visible: bool,
    reason: &'static str,
    evidence: &'static str,
}

const fn entry(
    symbol: &'static str,
    role: RuntimeRole,
    implicit: bool,
    result_visible: bool,
    reason: &'static str,
    evidence: &'static str,
) -> RuntimeEntry {
    RuntimeEntry {
        symbol,
        role,
        implicit,
        result_visible,
        reason,
        evidence,
    }
}

impl RuntimeEntry {
    fn evidence(&self) -> RuntimeEvidence {
        RuntimeEvidence {
            symbol: self.symbol,
            role: self.role,
            implicit: self.implicit,
            result_visible: self.result_visible,
            reason: self.reason,
            evidence: self.evidence,
        }
    }
}

const ARC_ABI: &str = "Swift runtime ABI (libswiftCore): reference-count entry point";
const ACCESS_ABI: &str = "Swift runtime ABI (libswiftCore): exclusivity access guard";
const UNIQUE_ABI: &str = "Swift runtime ABI (libswiftCore): uniqueness test";
const ALLOC_ABI: &str = "Swift runtime ABI (libswiftCore): object/box allocation";
const DEALLOC_ABI: &str = "Swift runtime ABI (libswiftCore): object/storage deallocation";
const METADATA_ABI: &str = "Swift runtime ABI (libswiftCore): type metadata/witness lookup";
const CAST_ABI: &str = "Swift runtime ABI (libswiftCore): dynamic cast";
const WEAK_ABI: &str = "Swift runtime ABI (libswiftCore): weak/unowned reference storage";
const ERROR_ABI: &str = "Swift runtime ABI (libswiftCore): error allocation/throwing";
const TRAP_ABI: &str = "Swift runtime ABI: trap/fatal-error reporting";
const ARRAY_ABI: &str = "Swift runtime ABI (libswiftCore): array value-witness helper";
const EXISTENTIAL_ABI: &str = "Swift runtime ABI (libswiftCore): boxed opaque existential helper";
const OBJC_ARC_ABI: &str = "Objective-C runtime ABI: ARC entry point";
const EMPTY_ABI: &str = "Swift standard library ABI: empty collection storage singleton";

const RETAIN_REASON: &str =
    "compiler-inserted ARC retain; Swift source shows ownership, not the call";
const RELEASE_REASON: &str =
    "compiler-inserted ARC release; Swift source shows ownership, not the call";
const BRIDGE_RETAIN_REASON: &str =
    "compiler-inserted ARC retain for a bridged value; Swift source shows the value, not the call";
const BRIDGE_RELEASE_REASON: &str =
    "compiler-inserted ARC release for a bridged value; Swift source shows the value, not the call";
const UNKNOWN_RETAIN_REASON: &str = "compiler-inserted retain of an unknown object reference; Swift source shows ownership, not the call";
const UNKNOWN_RELEASE_REASON: &str = "compiler-inserted release of an unknown object reference; Swift source shows ownership, not the call";
const ACCESS_REASON: &str =
    "compiler-inserted exclusivity access guard; Swift source shows the property access";
const UNIQUE_REASON: &str =
    "compiler-inserted copy-on-write uniqueness check behind Array/Dictionary/Set mutations";
const ALLOC_REASON: &str = "compiler-inserted allocation/initialization of Swift storage; Swift source shows the declaration";
const DEALLOC_REASON: &str =
    "compiler-inserted destruction of Swift storage; Swift source shows scope end or deinit";
const METADATA_REASON: &str =
    "compiler-inserted metadata/witness lookup; Swift source shows types and conformances";
const CAST_REASON: &str = "compiler-inserted dynamic cast; Swift source spells as?, as! or is";
const WEAK_REASON: &str =
    "compiler-inserted weak/unowned reference storage operation; Swift source shows the property";
const ERROR_REASON: &str =
    "compiler-inserted error-box or throw bookkeeping; Swift source shows try/throw";
const ONCE_REASON: &str =
    "compiler-inserted one-time initialization guard for a lazy static/global";
const TRAP_REASON: &str =
    "runtime trap or fatal-error report; Swift source leaves the trap implicit or calls fatalError";

/// The exact known Swift/Objective-C runtime and storage symbols. Each row
/// is one real runtime ABI entry point; the table is matched by exact name
/// only (after the input normalisation in [`stripped_call_name`]).
const RUNTIME_TABLE: &[RuntimeEntry] = &[
    // ARC retain
    entry(
        "swift_retain",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        RETAIN_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_retain_n",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        RETAIN_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_bridgeObjectRetain",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        BRIDGE_RETAIN_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_bridgeObjectRetain_n",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        BRIDGE_RETAIN_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_unknownObjectRetain",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        UNKNOWN_RETAIN_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_unknownObjectRetain_n",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        UNKNOWN_RETAIN_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_tryRetain",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        "compiler-inserted conditional retain; Swift source shows ownership, not the call",
        ARC_ABI,
    ),
    entry(
        "swift_errorRetain",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        "compiler-inserted retain of a Swift.Error box; Swift source shows error ownership",
        ERROR_ABI,
    ),
    entry(
        "objc_retain",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        "Objective-C ARC retain; Swift source shows ownership, not the call",
        OBJC_ARC_ABI,
    ),
    entry(
        "objc_retainAutoreleasedReturnValue",
        RuntimeRole::ImplicitRetain,
        true,
        true,
        "Objective-C ARC retain of an autoreleased return value; passes the object through",
        OBJC_ARC_ABI,
    ),
    // ARC release
    entry(
        "swift_release",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        RELEASE_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_release_n",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        RELEASE_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_bridgeObjectRelease",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        BRIDGE_RELEASE_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_bridgeObjectRelease_n",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        BRIDGE_RELEASE_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_unknownObjectRelease",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        UNKNOWN_RELEASE_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_unknownObjectRelease_n",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        UNKNOWN_RELEASE_REASON,
        ARC_ABI,
    ),
    entry(
        "swift_errorRelease",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        "compiler-inserted release of a Swift.Error box; Swift source shows error scope",
        ERROR_ABI,
    ),
    entry(
        "objc_release",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        "Objective-C ARC release; Swift source shows ownership, not the call",
        OBJC_ARC_ABI,
    ),
    entry(
        "objc_autorelease",
        RuntimeRole::ImplicitRelease,
        true,
        false,
        "Objective-C autorelease; Swift source shows ownership, not the call",
        OBJC_ARC_ABI,
    ),
    entry(
        "objc_autoreleaseReturnValue",
        RuntimeRole::ImplicitRelease,
        true,
        true,
        "Objective-C ARC autorelease elision of a returned value; passes the object through",
        OBJC_ARC_ABI,
    ),
    // Exclusivity access guard
    entry(
        "swift_beginAccess",
        RuntimeRole::AccessGuard,
        true,
        true,
        ACCESS_REASON,
        ACCESS_ABI,
    ),
    entry(
        "swift_endAccess",
        RuntimeRole::AccessGuard,
        true,
        false,
        ACCESS_REASON,
        ACCESS_ABI,
    ),
    // Copy-on-write uniqueness checks
    entry(
        "swift_isUniquelyReferenced",
        RuntimeRole::UniqueCheck,
        true,
        true,
        UNIQUE_REASON,
        UNIQUE_ABI,
    ),
    entry(
        "swift_isUniquelyReferenced_nonNull",
        RuntimeRole::UniqueCheck,
        true,
        true,
        UNIQUE_REASON,
        UNIQUE_ABI,
    ),
    entry(
        "swift_isUniquelyReferenced_native",
        RuntimeRole::UniqueCheck,
        true,
        true,
        UNIQUE_REASON,
        UNIQUE_ABI,
    ),
    entry(
        "swift_isUniquelyReferenced_nonNull_native",
        RuntimeRole::UniqueCheck,
        true,
        true,
        UNIQUE_REASON,
        UNIQUE_ABI,
    ),
    entry(
        "swift_isUniquelyReferencedOrPinned_native",
        RuntimeRole::UniqueCheck,
        true,
        true,
        UNIQUE_REASON,
        UNIQUE_ABI,
    ),
    entry(
        "swift_isUniquelyReferencedOrPinned_nonNull_native",
        RuntimeRole::UniqueCheck,
        true,
        true,
        UNIQUE_REASON,
        UNIQUE_ABI,
    ),
    entry(
        "swift_makeBoxUnique",
        RuntimeRole::UniqueCheck,
        true,
        true,
        "compiler-inserted box uniqueness helper; Swift source shows the boxed value",
        ALLOC_ABI,
    ),
    // Allocation / initialization
    entry(
        "swift_allocObject",
        RuntimeRole::Allocation,
        true,
        true,
        ALLOC_REASON,
        ALLOC_ABI,
    ),
    entry(
        "swift_allocBox",
        RuntimeRole::Allocation,
        true,
        true,
        ALLOC_REASON,
        ALLOC_ABI,
    ),
    entry(
        "swift_allocEmptyBox",
        RuntimeRole::Allocation,
        true,
        true,
        ALLOC_REASON,
        ALLOC_ABI,
    ),
    entry(
        "swift_initStaticObject",
        RuntimeRole::Allocation,
        true,
        true,
        ALLOC_REASON,
        ALLOC_ABI,
    ),
    entry(
        "swift_initStackObject",
        RuntimeRole::Allocation,
        true,
        true,
        ALLOC_REASON,
        ALLOC_ABI,
    ),
    entry(
        "swift_coroFrameAlloc",
        RuntimeRole::Allocation,
        true,
        true,
        "compiler-inserted coroutine frame allocation; Swift source shows the async scope",
        ALLOC_ABI,
    ),
    entry(
        "swift_allocError",
        RuntimeRole::Allocation,
        true,
        true,
        "compiler-inserted Swift.Error box allocation; Swift source shows throw",
        ERROR_ABI,
    ),
    entry(
        "swift_unknownObjectWeakInit",
        RuntimeRole::Allocation,
        true,
        true,
        "compiler-inserted weak-reference storage initialization; Swift source shows the weak property",
        WEAK_ABI,
    ),
    entry(
        "swift_weakInit",
        RuntimeRole::Allocation,
        true,
        true,
        "compiler-inserted weak-reference storage initialization; Swift source shows the weak property",
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedInit",
        RuntimeRole::Allocation,
        true,
        true,
        "compiler-inserted unowned-reference storage initialization; Swift source shows the unowned property",
        WEAK_ABI,
    ),
    // Deallocation / destruction
    entry(
        "swift_deallocObject",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        DEALLOC_ABI,
    ),
    entry(
        "swift_deallocClassInstance",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        DEALLOC_ABI,
    ),
    entry(
        "swift_deallocPartialClassInstance",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        DEALLOC_ABI,
    ),
    entry(
        "swift_setDeallocating",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        DEALLOC_ABI,
    ),
    entry(
        "swift_unknownObjectWeakDestroy",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakDestroy",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedDestroy",
        RuntimeRole::Deinit,
        true,
        false,
        DEALLOC_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_arrayDestroy",
        RuntimeRole::Deinit,
        true,
        false,
        "compiler-inserted destruction of array elements; Swift source shows scope end or array assignment",
        ARRAY_ABI,
    ),
    // Traps / fatal errors
    entry(
        "__trap",
        RuntimeRole::Trap,
        false,
        false,
        TRAP_REASON,
        TRAP_ABI,
    ),
    entry(
        "swift_unexpectedError",
        RuntimeRole::Trap,
        false,
        false,
        TRAP_REASON,
        TRAP_ABI,
    ),
    entry(
        "swift_deletedMethodError",
        RuntimeRole::Trap,
        false,
        false,
        TRAP_REASON,
        TRAP_ABI,
    ),
    entry(
        "swift_deletedGlobalAddr",
        RuntimeRole::Trap,
        false,
        true,
        "runtime trap for a deleted global address; Swift source shows the failed access",
        TRAP_ABI,
    ),
    entry(
        "_swift_stdlib_reportUnimplementedInitializer",
        RuntimeRole::Trap,
        false,
        false,
        "runtime report of an unimplemented designated initializer; Swift source shows fatalError",
        TRAP_ABI,
    ),
    // Metadata, witnesses and dynamic casts
    entry(
        "swift_once",
        RuntimeRole::Other,
        true,
        false,
        ONCE_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getObjectType",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getInitializedObjCClass",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getObjCClassMetadata",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getObjCClassFromMetadata",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getForeignTypeMetadata",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getSingletonMetadata",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getTypeByMangledNameInContext",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getTypeByMangledNameInContext2",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getTypeByMangledNameInContextInMetadataState2",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_getWitnessTable",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_updateClassMetadata2",
        RuntimeRole::Other,
        true,
        false,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_initStructMetadata",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_checkMetadataState",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "__swift_instantiateConcreteTypeFromMangledName",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "__swift_instantiateConcreteTypeFromMangledNameV2",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "__swift_instantiateConcreteTypeFromMangledNameAbstract",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "__swift_instantiateConcreteTypeFromMangledNameAbstractV2",
        RuntimeRole::Other,
        true,
        true,
        METADATA_REASON,
        METADATA_ABI,
    ),
    entry(
        "swift_dynamicCast",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_dynamicCastClass",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_dynamicCastClassUnconditional",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_dynamicCastObjCClass",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_dynamicCastObjCClassUnconditional",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_dynamicCastMetatype",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_dynamicCastMetatypeUnconditional",
        RuntimeRole::Other,
        true,
        true,
        CAST_REASON,
        CAST_ABI,
    ),
    entry(
        "swift_projectBox",
        RuntimeRole::Other,
        true,
        true,
        ALLOC_REASON,
        ALLOC_ABI,
    ),
    entry(
        "swift_getEnumTagSinglePayloadGeneric",
        RuntimeRole::Other,
        true,
        true,
        "compiler-inserted enum tag lookup; Swift source shows the enum case",
        METADATA_ABI,
    ),
    entry(
        "swift_storeEnumTagSinglePayloadGeneric",
        RuntimeRole::Other,
        true,
        false,
        "compiler-inserted enum tag store; Swift source shows the enum value",
        METADATA_ABI,
    ),
    entry(
        "swift_isEscapingClosureAtFileLocation",
        RuntimeRole::Other,
        true,
        true,
        "compiler-inserted closure-escape diagnostic check; Swift source has no such call",
        METADATA_ABI,
    ),
    // Error propagation
    entry(
        "swift_willThrow",
        RuntimeRole::Other,
        true,
        false,
        ERROR_REASON,
        ERROR_ABI,
    ),
    entry(
        "swift_willThrowTyped",
        RuntimeRole::Other,
        true,
        false,
        ERROR_REASON,
        ERROR_ABI,
    ),
    entry(
        "swift_errorInMain",
        RuntimeRole::Other,
        true,
        false,
        "Swift entry-point runtime that reports an uncaught error from main",
        ERROR_ABI,
    ),
    // Weak / unowned references
    entry(
        "swift_unknownObjectWeakLoadStrong",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectWeakAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectWeakCopyInit",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectWeakTakeInit",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectWeakCopyAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectWeakTakeAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakLoadStrong",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakCopyInit",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakTakeInit",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakCopyAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_weakTakeAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedLoadStrong",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedCopyInit",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedTakeInit",
        RuntimeRole::Other,
        true,
        true,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedCopyAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    entry(
        "swift_unknownObjectUnownedTakeAssign",
        RuntimeRole::Other,
        true,
        false,
        WEAK_REASON,
        WEAK_ABI,
    ),
    // Array value-witness helpers
    entry(
        "swift_arrayInitWithCopy",
        RuntimeRole::Other,
        true,
        false,
        "compiler-inserted array element copy initialization; Swift source shows the assignment",
        ARRAY_ABI,
    ),
    entry(
        "swift_arrayAssignWithCopy",
        RuntimeRole::Other,
        true,
        false,
        "compiler-inserted array element assignment; Swift source shows the assignment",
        ARRAY_ABI,
    ),
    entry(
        "swift_arrayAssignWithTake",
        RuntimeRole::Other,
        true,
        false,
        "compiler-inserted array element move assignment; Swift source shows the assignment",
        ARRAY_ABI,
    ),
    entry(
        "swift_arrayInitWithTakeBackToFront",
        RuntimeRole::Other,
        true,
        false,
        "compiler-inserted array buffer relocation; Swift source shows the array value",
        ARRAY_ABI,
    ),
    entry(
        "swift_arrayInitWithTakeFrontToBack",
        RuntimeRole::Other,
        true,
        false,
        "compiler-inserted array buffer relocation; Swift source shows the array value",
        ARRAY_ABI,
    ),
    // Boxed opaque existential helpers emitted by the Swift compiler.
    entry(
        "__swift_destroy_boxed_opaque_existential_0",
        RuntimeRole::Deinit,
        true,
        false,
        "compiler-inserted destruction of a boxed opaque existential value; Swift source shows scope end",
        EXISTENTIAL_ABI,
    ),
    entry(
        "__swift_destroy_boxed_opaque_existential_1",
        RuntimeRole::Deinit,
        true,
        false,
        "compiler-inserted destruction of a boxed opaque existential value with a witness table; Swift source shows scope end",
        EXISTENTIAL_ABI,
    ),
    entry(
        "__swift_project_boxed_opaque_existential_0",
        RuntimeRole::Other,
        true,
        true,
        "compiler-inserted projection of a boxed opaque existential value; Swift source shows the value",
        EXISTENTIAL_ABI,
    ),
    entry(
        "__swift_project_boxed_opaque_existential_1",
        RuntimeRole::Other,
        true,
        true,
        "compiler-inserted projection of a boxed opaque existential value with a witness table; Swift source shows the value",
        EXISTENTIAL_ABI,
    ),
    // Objective-C autorelease pool scope markers (source-visible scope, not
    // an ARC retain/release that may be omitted).
    entry(
        "objc_autoreleasePoolPush",
        RuntimeRole::Other,
        false,
        true,
        "Objective-C autorelease pool scope push; Swift source spells autoreleasepool { }",
        OBJC_ARC_ABI,
    ),
    entry(
        "objc_autoreleasePoolPop",
        RuntimeRole::Other,
        false,
        false,
        "Objective-C autorelease pool scope pop; Swift source spells autoreleasepool { }",
        OBJC_ARC_ABI,
    ),
    // Empty collection storage singletons
    entry(
        "_swiftEmptyArrayStorage",
        RuntimeRole::Other,
        true,
        true,
        "empty array storage singleton; Swift source spells an empty Array literal",
        EMPTY_ABI,
    ),
    entry(
        "_swiftEmptySetSingleton",
        RuntimeRole::Other,
        true,
        true,
        "empty set storage singleton; Swift source spells an empty Set literal",
        EMPTY_ABI,
    ),
    entry(
        "_swiftEmptyDictionarySingleton",
        RuntimeRole::Other,
        true,
        true,
        "empty dictionary storage singleton; Swift source spells an empty Dictionary literal",
        EMPTY_ABI,
    ),
];

/// A kind of empty collection storage singleton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyCollectionKind {
    Array,
    Set,
    Dictionary,
}

impl EmptyCollectionKind {
    /// The canonical runtime symbol name of this singleton.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Array => "_swiftEmptyArrayStorage",
            Self::Set => "_swiftEmptySetSingleton",
            Self::Dictionary => "_swiftEmptyDictionarySingleton",
        }
    }

    /// The Swift empty-collection literal a renderer can use when the
    /// singleton is consumed as a value (`[]`, `Set()`, `[:]`). The element
    /// types are not proved by the storage symbol alone, so no generic
    /// arguments are invented.
    pub fn literal(self) -> &'static str {
        match self {
            Self::Array => "[]",
            Self::Set => "Set()",
            Self::Dictionary => "[:]",
        }
    }
}

/// The identifier part of a runtime call or data reference: whitespace
/// trimmed, an address-of `&`, a call argument list and a symbol version
/// (`@...`) removed.
fn stripped_call_name(input: &str) -> Option<&str> {
    let mut name = input.trim();
    if name.is_empty() || name.len() > MAX_INPUT {
        return None;
    }
    if let Some(rest) = name.strip_prefix('&') {
        name = rest.trim_start();
    }
    if let Some(open) = name.find('(') {
        name = name[..open].trim_end();
    }
    let name = name.trim_end_matches([';', ',']);
    if name.is_empty() {
        return None;
    }
    let name = match name.find('@') {
        Some(at) => &name[..at],
        None => name,
    };
    (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
}

/// Strip address-of, integer/pointer casts and redundant outer parentheses
/// from an empty-collection singleton operand:
/// `(uint64_t)&_swiftEmptyArrayStorage` -> `_swiftEmptyArrayStorage`.
fn strip_empty_collection_operand(mut text: &str) -> &str {
    loop {
        text = text.trim();
        if let Some(inner) = text.strip_prefix('(') {
            if matching_close(text, 0) == Some(text.len() - 1) {
                text = &inner[..inner.len() - 1];
                continue;
            }
            if let Some(close) = text.find(')') {
                let cast = &text[1..close];
                if !cast.is_empty()
                    && cast.len() <= 48
                    && cast.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || byte == b'_' || byte == b' ' || byte == b'*'
                    })
                    && cast.bytes().any(|byte| byte.is_ascii_alphabetic())
                {
                    text = &text[close + 1..];
                    continue;
                }
            }
        }
        if let Some(rest) = text.strip_prefix('&') {
            text = rest;
            continue;
        }
        break;
    }
    text.trim()
}

/// Classify the empty collection storage singleton named by `input`, or
/// `None`. Accepts the printed form (`_swiftEmptyArrayStorage`), the Mach-O
/// table spelling (`__swiftEmptyArrayStorage`), the spelling without the
/// leading underscore, and address/cast operands such as
/// `&_swiftEmptyArrayStorage` or `(uint64_t)&_swiftEmptySetSingleton`.
pub fn swift_empty_collection(input: &str) -> Option<EmptyCollectionKind> {
    let operand = strip_empty_collection_operand(input);
    let base = stripped_call_name(operand)?;
    match base.trim_start_matches('_') {
        "swiftEmptyArrayStorage" => Some(EmptyCollectionKind::Array),
        "swiftEmptySetSingleton" => Some(EmptyCollectionKind::Set),
        "swiftEmptyDictionarySingleton" => Some(EmptyCollectionKind::Dictionary),
        _ => None,
    }
}

fn skip_spaces(text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    while index < bytes.len() && bytes[index] == b' ' {
        index += 1;
    }
    index
}

/// The index just past a simple type cast `(uint64_t)` or `(const void *)`
/// at `start`, when the text there is one.
fn cast_prefix_end(text: &str, start: usize) -> Option<usize> {
    if text.as_bytes().get(start) != Some(&b'(') {
        return None;
    }
    let close = matching_close(text, start)?;
    let inner = &text[start + 1..close];
    if inner.is_empty()
        || inner.len() > 48
        || !inner.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b' ' || byte == b'*'
        })
        || !inner.bytes().any(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    Some(close + 1)
}

fn identifier_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    Some(end)
}

/// Match an empty-collection storage operand at `start`: an optional cast
/// chain and `&` prefix followed by one of the singleton identifiers, with
/// a value boundary after it (not a member, subscript or arithmetic tail).
fn empty_collection_operand_at(text: &str, start: usize) -> Option<(usize, EmptyCollectionKind)> {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        return None;
    }
    let mut index = start;
    loop {
        if let Some(after) = cast_prefix_end(text, index) {
            index = skip_spaces(text, after);
            continue;
        }
        if bytes.get(index) == Some(&b'&') {
            index = skip_spaces(text, index + 1);
            continue;
        }
        break;
    }
    let end = identifier_end(text, index)?;
    let kind = swift_empty_collection(&text[index..end])?;
    let next = bytes.get(skip_spaces(text, end)).copied();
    if next.is_some_and(|byte| {
        byte.is_ascii_alphanumeric()
            || byte == b'_'
            || matches!(byte, b'.' | b'[' | b'+' | b'-' | b'*' | b'/')
    }) {
        return None;
    }
    Some((end, kind))
}

/// Replace empty collection storage operands in an expression with their
/// Swift literals: `&_swiftEmptyArrayStorage` and
/// `(uint64_t)&_swiftEmptyArrayStorage` become `[]`,
/// `_swiftEmptySetSingleton` becomes `Set()`, and
/// `_swiftEmptyDictionarySingleton` becomes `[:]`. String literals and
/// identifiers followed by member, subscript or arithmetic syntax are left
/// untouched, and an address/cast prefix directly attached to the symbol is
/// consumed with it. This is a text helper for the Swift source renderer;
/// it never invents element types.
pub fn rewrite_empty_collection_operands(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => {
                let quote = bytes[index];
                let start = index;
                index += 1;
                while index < bytes.len() {
                    let byte = bytes[index];
                    if byte == b'\\' && index + 1 < bytes.len() {
                        index += 2;
                        continue;
                    }
                    index += 1;
                    if byte == quote {
                        break;
                    }
                }
                out.push_str(&text[start..index.min(text.len())]);
                continue;
            }
            _ => {}
        }
        if let Some((end, kind)) = empty_collection_operand_at(text, index) {
            out.push_str(kind.literal());
            index = end;
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// Remove a scalar address cast split off a generic metatype expression:
/// `UInt64(Array)<Array<FixtureApp.Item>>.self` → `Array<Array<FixtureApp.Item>>.self`
/// (`UInt64(Set)<String>.self`, `UInt64(Dictionary)<String, Int>.self`, ...).
///
/// A `(uint64_t)` cast of a type-metadata expression is rewritten to
/// `UInt64(...)`, and when the type is a generic type path the cast's
/// operand ends at the first `<`, leaving `UInt64(Name)<arguments>` behind.
/// The `UInt64(Name)` part is exactly the cast of the metatype `Name`; the
/// generic arguments that follow belong to the type. Only the exact
/// `UInt64(<TypeName>)<balanced arguments>` shape followed by `.self` is
/// rewritten: `TypeName` is an ASCII identifier starting with an uppercase
/// letter, the `<...>` is bracket-balanced, and nothing else is changed.
/// Text longer than the bound stays as given.
pub fn collapse_generic_metadata_casts(text: &str) -> String {
    const MARKER: &str = "UInt64(";
    if text.len() > MAX_INPUT || !text.contains(MARKER) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find(MARKER) {
        let start = cursor + offset;
        let open = start + MARKER.len();
        // `matching_close` takes the index of the open `(` in the whole
        // text and returns the index of the matching `)`; one past it is
        // the end of the cast.
        let Some(close_index) = matching_close(text, open - 1) else {
            break;
        };
        let close = close_index + 1;
        let cast_name = text[open..close_index].trim();
        let after = &text[close..];
        let is_upper_ident = !cast_name.is_empty()
            && cast_name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_uppercase())
            && cast_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if is_upper_ident
            && after.starts_with('<')
            && let Some(arguments_len) = matching_angle_close(after)
            && after[arguments_len..].starts_with(".self")
            && !after[arguments_len + ".self".len()..]
                .starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
        {
            out.push_str(&text[cursor..start]);
            out.push_str(cast_name);
            out.push_str(&after[..arguments_len]);
            cursor = close + arguments_len;
            continue;
        }
        out.push_str(&text[cursor..close]);
        cursor = close;
    }
    out.push_str(&text[cursor..]);
    out
}

/// The byte length of the bracket-balanced `<...>` run that opens at
/// `text[0]`, including both brackets; `None` when it is not balanced.
fn matching_angle_close(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'<' => depth += 1,
            b'>' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            b'(' | b')' | b'{' | b'}' | b';' | b'\n' => return None,
            _ => {}
        }
    }
    None
}

/// Look up an exact runtime entry, allowing Mach-O's extra leading
/// underscore.
fn runtime_entry(input: &str) -> Option<&'static RuntimeEntry> {
    let base = stripped_call_name(input)?;
    let mut candidate = base;
    for _ in 0..=3 {
        if let Some(entry) = RUNTIME_TABLE.iter().find(|entry| entry.symbol == candidate) {
            return Some(entry);
        }
        match candidate.strip_prefix('_') {
            Some(rest) => candidate = rest,
            None => break,
        }
    }
    None
}

/// The role of an exact known Swift/Objective-C runtime symbol, or `None`
/// when the name is not in the runtime table.
pub fn runtime_role(symbol_or_display: &str) -> Option<RuntimeRole> {
    runtime_evidence(symbol_or_display).map(|evidence| evidence.role)
}

/// The full runtime classification of `symbol_or_display`: canonical symbol,
/// role, whether Swift source hides it, whether its result is consumed, and
/// the reason and ABI evidence class. `None` for names not in the exact
/// runtime table.
pub fn runtime_evidence(symbol_or_display: &str) -> Option<RuntimeEvidence> {
    if let Some(entry) = runtime_entry(symbol_or_display) {
        return Some(entry.evidence());
    }
    if let Some(kind) = swift_empty_collection(symbol_or_display) {
        return runtime_entry(kind.symbol()).map(RuntimeEntry::evidence);
    }
    None
}

/// Whether `symbol_or_display` is a compiler-inserted Swift/Objective-C
/// runtime call whose call site Swift source does not spell. Callers that
/// omit a call must still account for its arguments and result (see
/// [`RuntimeEvidence::result_visible`]): a trap, for example, is classified
/// with role [`RuntimeRole::Trap`] but returns `false` here because it must
/// not be silently omitted.
pub fn is_implicit_swift_runtime(symbol_or_display: &str) -> bool {
    runtime_evidence(symbol_or_display).is_some_and(|evidence| evidence.implicit)
}

/// The explanation string of the runtime classification, or `None` when the
/// name is not a known runtime symbol.
pub fn implicit_runtime_reason(symbol_or_display: &str) -> Option<&'static str> {
    runtime_evidence(symbol_or_display).map(|evidence| evidence.reason)
}

// ---------------------------------------------------------------------------
// Swift standard-library call names
// ---------------------------------------------------------------------------

/// How a decoded Swift call takes its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverKind {
    /// A static method, initializer, static property or type metadata
    /// accessor; the type itself is the receiver (`Type.member(...)`).
    Static,
    /// An instance method or property; the first ABI argument is the
    /// receiver (`value.member(...)`).
    Instance,
    /// A Swift runtime intrinsic (`swift_allocObject`, `__trap`, ...).
    SwiftRuntime,
    /// A free standard-library function, value-witness operation or other
    /// call without a receiver.
    StdlibFunction,
}

/// What kind of Swift entity a [`SwiftCallName`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwiftCallKind {
    Method,
    Initializer,
    PropertyGetter,
    PropertySetter,
    PropertyModify,
    Function,
    Thunk,
    MethodDescriptor,
    TypeMetadataAccessor,
    TypeMetadata,
    WitnessTableAccessor,
    ValueWitness,
    RuntimeIntrinsic,
    Other,
}

/// A readable Swift spelling of a Swift standard-library, Foundation,
/// metadata/thunk or runtime call, with the evidence it was derived from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwiftCallName {
    /// How the call takes its receiver.
    pub receiver_kind: ReceiverKind,
    /// Call-position spelling without argument labels: `String.hasPrefix`,
    /// `Dictionary.init`, `JSONEncoder.encode`, `_stringCompareWithSmolCheck`,
    /// `FixtureApp.LaunchLayout.self`, `Swift.allocObject`.
    pub path: String,
    /// Declaration-style spelling with the argument labels that are known:
    /// `String.hasPrefix(_:)`, `Dictionary.init(dictionaryLiteral:)`,
    /// `String.count` (getter, no parentheses), `JSONEncoder.encode(_:)`.
    /// When labels are not recoverable from a printed identifier, this is
    /// [`Self::path`] without invented labels.
    pub call_display: String,
    /// The symbol, demangled text or printed columns the answer came from.
    pub evidence: String,
    /// The Swift module the entity belongs to (`Swift`, `Foundation`,
    /// `__C`, `FixtureApp`, ...).
    pub module: String,
    /// The module of a retroactive extension (`(extension in Foundation)`),
    /// when the symbol is one.
    pub extension_module: Option<String>,
    /// Owning type path without the module (`String`, `Dictionary._Variant`,
    /// `JSONEncoder`), or `None` for a free function / value witness.
    pub owner: Option<String>,
    /// The final member/entity name (`hasPrefix`, `init`, `count`, `self`,
    /// `_consumeAndCreateNew`, `witnessTable`).
    pub member: String,
    /// Argument labels in declaration order; `_` is an unlabeled parameter.
    /// Empty for accessors, metadata and thunks whose labels are unknown;
    /// see [`Self::call_display`] to tell known zero-argument calls from
    /// unknown arity (a known callable always ends its display with `(...)`).
    pub labels: Vec<String>,
    /// The kind of entity.
    pub kind: SwiftCallKind,
    /// Whether the entity is statically dispatched (static method,
    /// initializer, static property/getter or metadata accessor).
    pub is_static: bool,
    /// Whether the entity is a thunk, method descriptor or specialized
    /// reference to another entity.
    pub is_thunk: bool,
    /// The demangled Swift text, when a demangler produced one.
    pub demangled: Option<String>,
}

/// Decode a Swift runtime intrinsic, standard-library/Foundation call,
/// metadata/thunk accessor or value-witness symbol into a readable
/// [`SwiftCallName`].
///
/// Accepts raw Swift manglings (`_$s...`, `$s...`, `_$S...`, `_T0...`), the
/// printed spelling of a raw symbol whose `$` became `_` through
/// `c_identifier` (`_s...`, `_ss...`), printed descriptive identifiers
/// produced from demangled text (`Swift_String_hasPrefix_...`,
/// `_extension_in_Foundation_Swift_String__bridgeToObjectiveC___C_NSString`,
/// `_ss17_NativeDictionaryV8setValue...`), application descriptive
/// identifiers (`FixtureApp_HotKeyManager_register_keyCode_...`,
/// `AppDelegate_showPanel_specialized`), and the decompiler's descriptive
/// metadata/thunk names (`type_metadata_accessor_for_...`,
/// `lazy_protocol_witness_table_accessor_for_type_...`,
/// `dispatch_thunk_of_...`). For application descriptive identifiers the
/// path, owner and member are read from the printed columns with the known
/// suffix tags (`specialized`, `outlined`, `merged`, `forwarder`,
/// `methodDescriptor`); argument labels are left unknown.
///
/// Returns `None` for non-Swift names and symbols whose entity cannot be
/// proved (for example a bare type path or an underscore-less identifier).
pub fn swift_call_name(symbol_or_display: &str) -> Option<SwiftCallName> {
    let input = symbol_or_display.trim();
    if input.is_empty() || input.len() > MAX_INPUT || input.contains(['\n', '\r', '\0']) {
        return None;
    }
    if let Some(evidence) = runtime_evidence(input) {
        return runtime_call_name(evidence);
    }
    if input.starts_with("type_metadata_accessor_for_") {
        return metadata_accessor_call(input);
    }
    if input.starts_with("type_metadata_for_") {
        return type_metadata_call(input);
    }
    if input.starts_with("protocol_witness_for_")
        || input.starts_with("merged_protocol_witness_for_")
    {
        return printed_protocol_witness_call(input);
    }
    let witness_stem = input.strip_prefix("merged_").unwrap_or(input);
    if witness_stem.starts_with("lazy_protocol_witness_table_accessor_for_type_")
        || witness_stem.starts_with("lazy_protocol_witness_table_cache_variable_for_type_")
        || witness_stem.starts_with("protocol_witness_table_accessor_for_type_")
        || witness_stem.starts_with("protocol_witness_table_for_")
        || witness_stem.starts_with("generic_protocol_witness_table_for_")
        || witness_stem.starts_with("protocol_conformance_descriptor_for_")
    {
        return witness_table_call(input);
    }
    if let Some(raw) = mangled_candidate(input) {
        if let Some(call) = mangled_call_name(&raw, input) {
            return Some(call);
        }
    }
    descriptive_call_name(input)
}

/// Whether `shown` can be a Swift mangling, and the raw spelling to hand to
/// the demangler. `c_identifier` collapses `_$s` into `_s`; reconstructing
/// `_$s` is guarded by the bytes that can begin a mangled symbol (a module
/// length digit, a standard-library `S...` substitution, the `s` Swift
/// module substitution, or a `So` Clang type).
fn mangled_candidate(input: &str) -> Option<String> {
    for prefix in ["_$s", "$s", "_$S", "$S", "_T0", "$e"] {
        if input.starts_with(prefix) {
            return Some(input.to_owned());
        }
    }
    let rest = input.strip_prefix("_s")?;
    let bytes = rest.as_bytes();
    let plausible = match bytes.first() {
        Some(byte) if byte.is_ascii_digit() || *byte == b'S' => true,
        Some(b's') => bytes
            .get(1)
            .is_some_and(|next| next.is_ascii_digit() || next.is_ascii_uppercase()),
        _ => false,
    };
    plausible.then(|| format!("_$s{rest}"))
}

/// The demangler's English operation name for a `WO<x>` outlined
/// value-witness entry.
fn outlined_op(ch: u8) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match ch {
        b'y' => ("copy", "outlined copy of", "copy"),
        b'e' => ("consume", "outlined consume of", "consume"),
        b'r' => ("retain", "outlined retain of", "retain"),
        b's' => ("release", "outlined release of", "release"),
        b'c' => ("initWithCopy", "outlined init with copy of", "copy"),
        b'b' => ("initWithTake", "outlined init with take of", "take"),
        b'd' => (
            "assignWithTake",
            "outlined assign with take of",
            "assignWithTake",
        ),
        b'f' => (
            "assignWithCopy",
            "outlined assign with copy of",
            "assignWithCopy",
        ),
        b'h' => ("destroy", "outlined destroy of", "destroy"),
        b'g' => ("enumGetTag", "outlined enum get tag of", "enumGetTag"),
        _ => return None,
    })
}

/// Decode `...WO<x>` value-witness entries (and their `...WO<x>Tm` merged
/// form) before the generic path: the in-tree demangler stops at `WO`, and
/// the type prefix before it demangles to a bare type.
fn outlined_call_name(raw: &str, shown: &str) -> Option<SwiftCallName> {
    let (core, merged) = match raw.strip_suffix("Tm") {
        Some(core) => (core, true),
        None => (raw, false),
    };
    let bytes = core.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    let at = bytes.len() - 3;
    if bytes[at] != b'W' || bytes[at + 1] != b'O' {
        return None;
    }
    let (member_word, operation, call_suffix) = outlined_op(bytes[at + 2])?;
    let prefix = &core[..at];
    if prefix.is_empty() || prefix.len() > MAX_INPUT {
        return None;
    }
    let Demangled::Full(text) = demangle_swift::demangle(prefix) else {
        return None;
    };
    let text = strip_unmangled_suffix(&text);
    if !looks_like_type_path(text) {
        return None;
    }
    let display_type = swift_display_type(text);
    let module = module_of_type_path(text);
    let short = display_type
        .rsplit(['.', '<'])
        .next()
        .unwrap_or(&display_type)
        .trim_end_matches('>')
        .trim_start_matches('_');
    let path = if short.is_empty()
        || !short
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        display_type.clone()
    } else {
        format!("{short}_{call_suffix}")
    };
    let mut call_display = format!("{operation} {display_type}");
    let mut demangled = format!("{operation} {text}");
    if merged {
        call_display.push_str(" (merged)");
        demangled = format!("merged {demangled}");
    }
    let mut evidence = format!(
        "raw Swift symbol `{shown}`: value-witness suffix `WO{}`{}; type prefix demangles to `{text}`",
        bytes[at + 2] as char,
        if merged { " (merged Tm)" } else { "" }
    );
    if shown != raw {
        evidence.push_str(&format!(" (printed as `{shown}`)"));
    }
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::StdlibFunction,
        path,
        call_display,
        evidence,
        module,
        extension_module: None,
        owner: Some(display_type),
        member: member_word.to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::ValueWitness,
        is_static: false,
        is_thunk: false,
        demangled: Some(demangled),
    })
}

fn strip_unmangled_suffix(text: &str) -> &str {
    match text.split_once(" with unmangled suffix ") {
        Some((head, _)) => head,
        None => text,
    }
}

/// Whether demangled text is a bare type path (`Swift.Set<Swift.String>.Iterator._Variant`,
/// `FixtureApp.Item`) rather than an entity with parameters.
fn looks_like_type_path(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_INPUT {
        return false;
    }
    if text.contains(" -> ") || text.contains(" : ") || text.contains('(') || text.contains(')') {
        return false;
    }
    if text.starts_with("static ") || text.contains("dispatch thunk") || text.contains("method ") {
        return false;
    }
    let first = text.chars().next();
    let boundary = first.is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
    boundary && text.contains('.')
}

fn module_of_type_path(text: &str) -> String {
    let text = text.trim_start();
    for module in [
        "__C",
        "Swift",
        "Foundation",
        "Dispatch",
        "CoreGraphics",
        "ObjectiveC",
    ] {
        if let Some(rest) = text.strip_prefix(module)
            && rest.starts_with('.')
        {
            return module.to_owned();
        }
    }
    text.split('.').next().unwrap_or("").trim().to_owned()
}

/// Remove the standard library / Foundation module qualifiers from a type
/// path for display (`Swift.Set<Swift.String>` -> `Set<String>`). Other
/// modules (`FixtureApp.Item`) stay qualified.
fn swift_display_type(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let boundary = index == 0
            || !(bytes[index - 1].is_ascii_alphanumeric()
                || bytes[index - 1] == b'_'
                || bytes[index - 1] == b'.');
        if boundary {
            let mut skipped = None;
            for module in [
                "Swift",
                "Foundation",
                "Dispatch",
                "CoreGraphics",
                "ObjectiveC",
                "__C",
            ] {
                if text[index..].starts_with(module)
                    && text.as_bytes().get(index + module.len()) == Some(&b'.')
                {
                    skipped = Some(module.len() + 1);
                    break;
                }
            }
            if let Some(len) = skipped {
                index += len;
                continue;
            }
        }
        let ch = text[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// A runtime call name (`Swift.allocObject`, Objective-C `objc_retain`,
/// `fatalError()` for `__trap`). Data singletons are not callable and give
/// `None`; classify them with [`swift_empty_collection`] and
/// [`runtime_evidence`].
fn runtime_call_name(evidence: RuntimeEvidence) -> Option<SwiftCallName> {
    if swift_empty_collection(evidence.symbol).is_some() {
        return None;
    }
    let base = format!(
        "runtime intrinsic `{}`: {}",
        evidence.symbol, evidence.reason
    );
    if evidence.symbol == "__trap" {
        return Some(SwiftCallName {
            receiver_kind: ReceiverKind::SwiftRuntime,
            path: "Swift.fatalError".to_owned(),
            call_display: "fatalError()".to_owned(),
            evidence: base,
            module: "Swift".to_owned(),
            extension_module: None,
            owner: None,
            member: "fatalError".to_owned(),
            labels: Vec::new(),
            kind: SwiftCallKind::RuntimeIntrinsic,
            is_static: false,
            is_thunk: false,
            demangled: None,
        });
    }
    let (module, member, path) = if let Some(rest) = evidence
        .symbol
        .strip_prefix("__swift_")
        .or_else(|| evidence.symbol.strip_prefix("_swift_"))
        .or_else(|| evidence.symbol.strip_prefix("swift_"))
    {
        ("Swift".to_owned(), rest.to_owned(), format!("Swift.{rest}"))
    } else {
        (
            "ObjectiveC".to_owned(),
            evidence.symbol.to_owned(),
            evidence.symbol.to_owned(),
        )
    };
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::SwiftRuntime,
        path: path.clone(),
        call_display: path,
        evidence: base,
        module,
        extension_module: None,
        owner: None,
        member,
        labels: Vec::new(),
        kind: SwiftCallKind::RuntimeIntrinsic,
        is_static: false,
        is_thunk: false,
        demangled: None,
    })
}

// ---------------------------------------------------------------------------
// Printed metadata, thunk and descriptive identifiers
// ---------------------------------------------------------------------------

/// A printed type path such as `FixtureApp_LaunchLayout` read through the
/// name layer's metadata heuristic (`FixtureApp.LaunchLayout`).
fn printed_type_path(rest: &str) -> Option<String> {
    if rest.is_empty()
        || rest.len() > MAX_DESCRIPTIVE
        || !rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let probe = format!("type_metadata_accessor_for_{rest}");
    swift_names::metadata_accessor_display(&probe)
        .map(|meta| meta.type_path)
        .filter(|path| {
            !path.is_empty() && path.len() <= MAX_DESCRIPTIVE && !path.contains(char::is_whitespace)
        })
}

fn metadata_call(
    type_path: String,
    kind: SwiftCallKind,
    shown: &str,
    evidence_detail: &str,
) -> SwiftCallName {
    let module = type_path.split('.').next().unwrap_or("").to_owned();
    let path = format!("{type_path}.self");
    SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence: format!(
            "printed type metadata symbol `{shown}`{evidence_detail}: type path `{type_path}`"
        ),
        module,
        extension_module: None,
        owner: Some(type_path),
        member: "self".to_owned(),
        labels: Vec::new(),
        kind,
        is_static: true,
        is_thunk: false,
        demangled: None,
    }
}

fn metadata_accessor_call(name: &str) -> Option<SwiftCallName> {
    let meta = swift_names::metadata_accessor_display(name)?;
    if meta.type_path.is_empty() {
        return None;
    }
    Some(metadata_call(
        meta.type_path,
        SwiftCallKind::TypeMetadataAccessor,
        name,
        " (type metadata accessor, `Ma` shape)",
    ))
}

fn type_metadata_call(name: &str) -> Option<SwiftCallName> {
    let rest = name.strip_prefix("type_metadata_for_")?;
    let type_path = printed_type_path(rest)?;
    Some(metadata_call(
        type_path,
        SwiftCallKind::TypeMetadata,
        name,
        " (type metadata value, `N` shape)",
    ))
}

/// The module of a printed witness-table type: the leading module column
/// of the printed spelling when it is a known module, else the first path
/// component (a stdlib container such as `Array<String>` has no module
/// prefix in its display and keeps its own module from the printed columns).
fn witness_path_module(type_path: &str, type_part: &str) -> String {
    if let Some(parts) = split_top_level_underscores(type_part)
        && let Some(first) = parts.first()
        && is_known_module_column(first)
    {
        return (*first).to_owned();
    }
    module_of_type_path(type_path)
}

/// The type path of a printed witness-table record: generic standard-library
/// containers are rebuilt from their flattened columns
/// (`Swift_Array_Swift_String` → `Array<String>`); other names use the
/// metadata accessor display reader.
fn printed_witness_type_path(type_part: &str) -> Option<String> {
    if let Some(parts) = split_top_level_underscores(type_part)
        && let Some(rebuilt) = reconstruct_std_type_columns(&parts)
    {
        return Some(rebuilt);
    }
    printed_type_path(type_part)
}

/// Split the printed value-form witness table
/// (`protocol_witness_table_for_<T>_<P>_in_<M>`) into its type columns and
/// its optional protocol columns.
///
/// The demangled text is `protocol witness table for T : P in M`, flattened
/// by `c_identifier` so the `: ` separator is just another `_`. The
/// `_in_<M>` module suffix is dropped; when the remaining columns end in a
/// qualified protocol (`<protocol module>_<Protocol>`, the module being the
/// type's own module or a known system module), those two columns are the
/// protocol and the columns before them are the type
/// (`Swift_String_Swift_Encodable` → `Swift_String`, `Swift_Encodable`).
/// The legacy `…_in_conformance_…` form and a form with no protocol
/// columns (`FixtureApp_Entry_in_FixtureApp`) return one part.
fn printed_witness_value_parts(rest: &str) -> (String, Option<String>) {
    if let Some((head, _)) = rest.split_once("_in_conformance_") {
        return (head.to_owned(), None);
    }
    let Some((before, _module)) = rest.rsplit_once("_in_") else {
        return (rest.to_owned(), None);
    };
    // `__C_Class` is the Clang-imported Objective-C class `Class`
    // (`__C` is the ObjC module marker, not a Swift module column).
    let columns_source = before.strip_prefix("__C_").unwrap_or(before);
    let columns: Vec<&str> = columns_source
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.len() >= 3 {
        let last = columns[columns.len() - 1];
        let protocol_module = columns[columns.len() - 2];
        let protocol_like = last.starts_with(|ch: char| ch.is_ascii_uppercase())
            && last.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        // A stdlib container right before the candidate protocol module
        // (`Swift_Array_Swift_String_in_Swift`) is waiting for its type
        // argument, so the trailing columns are the type, not a protocol.
        let container_needs_argument = columns.len() >= 4
            && stdlib_container_arity(columns[columns.len() - 3]).is_some();
        if protocol_like
            && !container_needs_argument
            && (is_known_module_column(protocol_module) || protocol_module == columns[0])
        {
            let type_columns = &columns[..columns.len() - 2];
            let protocol_columns = &columns[columns.len() - 2..];
            return (type_columns.join("_"), Some(protocol_columns.join("_")));
        }
    }
    (before.to_owned(), None)
}

/// The conformance named by a protocol witness thunk:
/// `<ConcreteType> : <Protocol> in <Module>` (the protocol and module are
/// optional when the printed suffix was truncated).
struct WitnessConformance {
    /// The conforming type as printed (`FixtureApp.Entry`, `CIContextOption`).
    concrete_type: String,
    /// The protocol, when stated (`Swift.Hashable`, `FixtureApp.FixtureProto`).
    protocol: Option<String>,
    /// The module that declares the protocol (`FixtureApp`, `__C_Synthesized`).
    module: Option<String>,
}

impl WitnessConformance {
    /// Readable `Type : Protocol in Module` note for the evidence.
    fn note(&self) -> String {
        match &self.protocol {
            Some(protocol) => match &self.module {
                Some(module) => format!("{} : {protocol} in {module}", self.concrete_type),
                None => format!("{} : {protocol}", self.concrete_type),
            },
            None => match &self.module {
                Some(module) => format!("{} in {module}", self.concrete_type),
                None => self.concrete_type.clone(),
            },
        }
    }

    /// The Swift spelling of the conforming type used in the witness path:
    /// the concrete type with its leading module column dropped
    /// (`FixtureApp.Entry` → `Entry`, `FixtureApp.LaunchLayout.CodingKeys` →
    /// `LaunchLayout.CodingKeys`, `CIContextOption` → `CIContextOption`).
    /// A generic parameter placeholder (`Swift.Array<A>`) is not a
    /// conforming type and returns `None`.
    fn owner_path(&self) -> Option<String> {
        if self.concrete_type.is_empty()
            || type_text_has_generic_placeholder(&self.concrete_type)
        {
            return None;
        }
        let owner = drop_type_module(&self.concrete_type);
        (!owner.is_empty()).then_some(owner)
    }
}

/// Drop the leading module column of a printed type path: the first `.`
/// before any `<`, `[`, `(` or space (`FixtureApp.Entry` → `Entry`,
/// `FixtureApp.LaunchLayout.CodingKeys` → `LaunchLayout.CodingKeys`,
/// `__C.NSURLResourceKey` → `NSURLResourceKey`). A path with no module
/// column is returned unchanged.
fn drop_type_module(path: &str) -> String {
    let end = path.find(['<', '[', '(', ' ']).unwrap_or(path.len());
    let head = &path[..end];
    if let Some(dot) = head.find('.') {
        let rest = &path[dot + 1..];
        if !rest.is_empty() {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

/// Build the readable name of a protocol witness thunk: the conforming
/// type's member (`CIContextOption.init`, `NSURLResourceKey.hashValue`,
/// `LaunchLayout.CodingKeys.hash`, `FixtureApp.Entry.hash` → `Entry.hash`).
/// The caller has stripped accessor tags (`getter`, `setter`, ...) and
/// normalized `__allocating_init` / `allocating_init` to `init`. The
/// requirement (protocol member), conformance (`ConcreteType : Protocol in
/// Module`) and printed/demangled signature are stated in `evidence`; the
/// path has no `.witness` suffix so it reads like the member it witnesses.
/// A conformance type that is empty or a generic placeholder falls back to
/// the protocol's (or the requirement owner's) path.
fn protocol_witness_name(
    requirement_owner: &str,
    member: &str,
    module: &str,
    conformance: Option<&WitnessConformance>,
    evidence: &str,
    demangled: Option<String>,
) -> Option<SwiftCallName> {
    if member.is_empty() {
        return None;
    }
    let owner = conformance
        .and_then(WitnessConformance::owner_path)
        .or_else(|| {
            conformance
                .and_then(|conformance| conformance.protocol.as_deref())
                .map(drop_type_module)
                .filter(|protocol| !protocol.is_empty())
        })
        .unwrap_or_else(|| requirement_owner.to_owned());
    if owner.is_empty() {
        return None;
    }
    let path = format!("{owner}.{member}");
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence: evidence.to_owned(),
        module: module.to_owned(),
        extension_module: None,
        owner: Some(owner),
        member: member.to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::Thunk,
        is_static: true,
        is_thunk: true,
        demangled,
    })
}

/// Decode a printed protocol witness thunk identifier: the flattened
/// `c_identifier` of `[merged ]protocol witness for <Requirement> in
/// conformance <Type> : <Protocol> in <Module>`, e.g.
/// `merged_protocol_witness_for_FixtureApp_FixtureProto_run_value_Swift_Int_in_conformance_FixtureApp_Entry_FixtureApp_FixtureProto_in_FixtureApp`
/// → `Entry.run` (the conforming type `FixtureApp.Entry` without its
/// module column, the witnessed member `run`, no `.witness` suffix).
///
/// The requirement columns are the leading module column, the upper-case
/// type/context columns and the lower-case member column; the columns
/// after the member are the flattened parameter types and are kept in the
/// evidence (`printed signature columns \`…\``). The flattened
/// `___allocating_init` splits into the `allocating` and `init` columns and
/// is normalized to `init`. A printed name truncated before
/// `_in_conformance_` (the `c_identifier` 160-byte bound) still names the
/// requirement member; with no conformance the requirement's context is
/// the owner.
fn printed_protocol_witness_call(name: &str) -> Option<SwiftCallName> {
    let (merged, rest) = match name.strip_prefix("merged_") {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    let rest = rest.strip_prefix("protocol_witness_for_")?;
    let (entity_part, conformance_part) = match rest.split_once("_in_conformance_") {
        Some((entity, conformance)) => (entity, Some(conformance)),
        None => (rest, None),
    };
    let columns: Vec<&str> = entity_part
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.is_empty() {
        return None;
    }
    let (module, context, member_index) = if columns.len() >= 3
        && is_printed_column(columns[0])
        && is_printed_type_segment(columns[1])
    {
        let mut index = 1usize;
        let mut context = Vec::new();
        while index < columns.len() && is_printed_type_segment(columns[index]) {
            context.push(columns[index]);
            index += 1;
        }
        if context.is_empty() || index >= columns.len() {
            return None;
        }
        (columns[0].to_owned(), context, index)
    } else if columns.len() >= 2
        && is_printed_type_segment(columns[0])
        && columns[1].starts_with(|ch: char| ch.is_ascii_lowercase())
    {
        (String::new(), vec![columns[0]], 1)
    } else {
        return None;
    };
    let mut member = columns[member_index];
    let mut after_member = member_index + 1;
    // `__allocating_init` flattens to `allocating_init` columns.
    if member == "allocating" && columns.get(after_member) == Some(&"init") {
        member = "init";
        after_member += 1;
    } else if same_initializer(member) {
        member = "init";
    }
    if member != "init"
        && (!member.starts_with(|ch: char| ch.is_ascii_lowercase())
            || !member
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    {
        return None;
    }
    let requirement_owner = context.join(".");
    let requirement = format!("{requirement_owner}.{member}");
    let signature = columns[after_member.min(columns.len())..].join("_");
    let conformance = conformance_part.and_then(printed_conformance);
    let mut evidence = format!(
        "printed {}protocol witness thunk `{name}`: requirement `{requirement}`",
        if merged { "merged " } else { "" }
    );
    if !signature.is_empty() {
        evidence.push_str(&format!(", printed signature columns `{signature}`"));
    }
    if let Some(conformance) = &conformance {
        evidence.push_str(&format!(", conformance `{}`", conformance.note()));
    }
    protocol_witness_name(
        &requirement_owner,
        member,
        &module,
        conformance.as_ref(),
        &evidence,
        None,
    )
}

/// The conformance of a printed protocol witness thunk
/// (`<Type columns>_<Protocol columns>_in_<Module>`, e.g.
/// `__C_FixtureClass_Swift_Hashable_in___C_Synthesized`) read into its
/// concrete type, protocol and declaring module.
fn printed_conformance(part: &str) -> Option<WitnessConformance> {
    let part = part.trim_end_matches('_');
    if part.is_empty() {
        return None;
    }
    let (before, module) = match part.rsplit_once("_in_") {
        Some((before, module)) if is_printed_column(module) => (before, Some(module)),
        _ => (part, None),
    };
    // `__C_Class` is the Clang-imported Objective-C class `Class`
    // (`__C` is the ObjC module marker, not a Swift module column).
    let clang_type = before.starts_with("__C_");
    let columns_source = before.strip_prefix("__C_").unwrap_or(before);
    let columns: Vec<&str> = columns_source
        .split('_')
        .filter(|column| !column.is_empty())
        .collect();
    if columns.len() >= 3 {
        let last = columns[columns.len() - 1];
        let protocol_module = columns[columns.len() - 2];
        let protocol_like = last.starts_with(|ch: char| ch.is_ascii_uppercase())
            && last
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        let container_needs_argument = columns.len() >= 4
            && stdlib_container_arity(columns[columns.len() - 3]).is_some();
        if protocol_like
            && !container_needs_argument
            && (is_known_module_column(protocol_module) || protocol_module == columns[0])
        {
            let type_columns = &columns[..columns.len() - 2];
            let protocol_columns = &columns[columns.len() - 2..];
            let typed = type_columns.join("_");
            let concrete_type = printed_type_path(&typed)?;
            let concrete_type = if clang_type {
                concrete_type
                    .strip_prefix("C.")
                    .map(str::to_owned)
                    .unwrap_or(concrete_type)
            } else {
                concrete_type
            };
            let protocol = printed_type_path(&protocol_columns.join("_"))?;
            return Some(WitnessConformance {
                concrete_type,
                protocol: Some(protocol),
                module: module.map(str::to_owned),
            });
        }
    }
    let concrete_type = printed_type_path(before)?;
    Some(WitnessConformance {
        concrete_type,
        protocol: None,
        module: module.map(str::to_owned),
    })
}

fn witness_table_call(name: &str) -> Option<SwiftCallName> {
    // The emitter prints the witness table symbol spellings:
    // `lazy_protocol_witness_table_accessor_for_type_X_and_conformance_Y`,
    // `protocol_witness_table_accessor_for_type_X_and_conformance_Y`,
    // `lazy_protocol_witness_table_cache_variable_for_type_X_and_conformance_Y`,
    // and the value form `protocol_witness_table_for_X_in_conformance_Y_in_Z`
    // (the table itself, not the accessor). All are the type's witness
    // table in Swift (`Type.witnessTable`). The protocol conformance
    // descriptor is a separate record (`Type.Protocol.conformance`).
    // `merged_` keeps the record and is noted in the evidence.
    let (merged, name) = match name.strip_prefix("merged_") {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    if let Some(descriptor) = name.strip_prefix("protocol_conformance_descriptor_for_") {
        return conformance_descriptor_call(merged, name, descriptor);
    }
    let (lazy, rest) = match name
        .strip_prefix("lazy_protocol_witness_table_accessor_for_type_")
        .or_else(|| name.strip_prefix("lazy_protocol_witness_table_cache_variable_for_type_"))
    {
        Some(rest) => (true, rest),
        None => match name.strip_prefix("protocol_witness_table_accessor_for_type_") {
            Some(rest) => (false, rest),
            None => {
                let rest = name
                    .strip_prefix("protocol_witness_table_for_")
                    .or_else(|| name.strip_prefix("generic_protocol_witness_table_for_"))?;
                let (type_part, protocol_part) = printed_witness_value_parts(rest);
                let type_path = printed_witness_type_path(&type_part)?;
                let module = witness_path_module(type_path.as_str(), &type_part);
                let path = format!("{type_path}.witnessTable");
                let mut evidence =
                    format!("printed protocol witness table `{name}`: type `{type_path}`");
                if let Some(protocol_part) = &protocol_part
                    && let Some(conformance) = printed_type_path(protocol_part)
                {
                    evidence.push_str(&format!(", conformance `{conformance}`"));
                }
                return Some(SwiftCallName {
                    receiver_kind: ReceiverKind::Static,
                    call_display: path.clone(),
                    path,
                    evidence,
                    module,
                    extension_module: None,
                    owner: Some(type_path),
                    member: "witnessTable".to_owned(),
                    labels: Vec::new(),
                    kind: SwiftCallKind::WitnessTableAccessor,
                    is_static: true,
                    is_thunk: false,
                    demangled: None,
                });
            }
        },
    };
    let (type_part, conformance_part) = rest.split_once("_and_conformance_")?;
    let type_path = printed_witness_type_path(type_part)?;
    let conformance = conformance_text(type_part, conformance_part);
    let module = witness_path_module(type_path.as_str(), type_part);
    let path = format!("{type_path}.witnessTable");
    let mut evidence = format!(
        "printed {}{} protocol witness table accessor `{name}`: type `{type_path}`",
        if merged { "merged " } else { "" },
        if lazy { "lazy" } else { "direct" }
    );
    if let Some(conformance) = &conformance {
        evidence.push_str(&format!(", conformance `{conformance}`"));
    }
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence,
        module,
        extension_module: None,
        owner: Some(type_path),
        member: "witnessTable".to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::WitnessTableAccessor,
        is_static: true,
        is_thunk: false,
        demangled: None,
    })
}

/// Decode a printed protocol conformance descriptor
/// (`protocol_conformance_descriptor_for_<Type>_<Protocol>_in_<Module>`,
/// optionally prefixed `merged_`).
///
/// The printed spelling is the demangled text through `c_identifier`:
/// `<Module>.<Type>.<Protocol>_in_<Module>` (the conformance's protocol
/// and its declaring module). Components are split at `_` outside
/// `<...>`; the `_in_<Module>` suffix, the module columns and the
/// Swift/known-module qualifier of the protocol are not shown. The result
/// is the conformance record (`Type.Protocol.conformance`, receiver
/// static); the printed form cannot separate a nested type from a
/// same-shape protocol name, so the last component is taken as the
/// protocol and the columns before it (minus the module) as the type.
fn conformance_descriptor_call(merged: bool, name: &str, rest: &str) -> Option<SwiftCallName> {
    let parts: Vec<&str> = split_top_level_underscores(rest)?;
    // The trailing `_in_<Module>` names the module that declares the
    // protocol.
    let split = parts.len().checked_sub(2)?;
    if split == 0 || parts[split] != "in" {
        return None;
    }
    let module_in = parts[split + 1];
    if !is_printed_column(module_in) {
        return None;
    }
    // The first column is the module the type belongs to; the printed form
    // has no reliable boundary between a nested type and a capitalized
    // protocol column, so the last type column is the displayed type.
    let columns = &parts[..split];
    if let Some(where_at) = columns.iter().position(|column| *column == "where") {
        return generic_conformance_descriptor(merged, name, columns, where_at, module_in);
    }
    if columns.len() < 4 || !is_printed_column(columns[0]) {
        return None;
    }
    let module = columns[0];
    // A file-private context `(Name in HASH)` flattens to `Name_in__HASH`
    // columns; they are not path components.
    let mut cleaned: Vec<&str> = Vec::with_capacity(columns.len());
    let mut at = 0usize;
    while at < columns.len() {
        if let Some(after) = private_context_end(columns, at) {
            at = after;
            continue;
        }
        cleaned.push(columns[at]);
        at += 1;
    }
    if cleaned.len() < 4 {
        return None;
    }
    let body = &cleaned[1..];
    if body.len() < 3 || body.iter().any(|part| !is_printed_type_segment(part)) {
        return None;
    }
    let protocol = body[body.len() - 1];
    let mut type_parts = &body[..body.len() - 1];
    // The protocol is printed qualified (`<ProtocolModule>_<Protocol>`);
    // its module column sits right before the protocol name. Drop it when
    // it names a module (known system modules or the type's own module).
    if type_parts.len() >= 2 {
        let protocol_module = type_parts[type_parts.len() - 1];
        if protocol_module == module || is_known_module_column(protocol_module) {
            type_parts = &type_parts[..type_parts.len() - 1];
        }
    }
    if type_parts.is_empty() {
        return None;
    }
    let type_path: String = type_parts.join(".");
    let protocol_display = strip_known_module_prefix(protocol);
    if protocol_display.is_empty() {
        return None;
    }
    let short_type = type_parts[type_parts.len() - 1];
    let path = format!("{short_type}.{protocol_display}.conformance");
    let owner = format!("{module}.{type_path}");
    let evidence = format!(
        "printed {}protocol conformance descriptor `{name}`: type `{owner}` in `{module}`, protocol `{protocol_display}` in `{module_in}` ({module_in}.{protocol_display})",
        if merged { "merged " } else { "" }
    );
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence,
        module: module.to_owned(),
        extension_module: None,
        owner: Some(owner),
        member: "conformance".to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::WitnessTableAccessor,
        is_static: true,
        is_thunk: false,
        demangled: None,
    })
}

/// A generic conformance descriptor's printed columns:
/// `A_where_A_Swift_Encodable_Swift_Array_A_Swift_Encodable_in_Swift` is
/// `<A where A: Swift.Encodable> [A] : Swift.Encodable in Swift` flattened.
/// The leading signature columns are dropped (their generic parameters and
/// requirement triples), the type before the qualified protocol is rebuilt
/// (`Array<A>`), and the protocol's module column is stripped.
fn generic_conformance_descriptor(
    merged: bool,
    name: &str,
    columns: &[&str],
    where_at: usize,
    module_in: &str,
) -> Option<SwiftCallName> {
    let protocol = *columns.last()?;
    if columns.len() < where_at + 4 {
        return None;
    }
    let mut protocol_idx = columns.len() - 1;
    let mut type_end = protocol_idx;
    if protocol_idx >= 2 && is_known_module_column(columns[protocol_idx - 1]) {
        protocol_idx -= 1;
        type_end = protocol_idx;
    }
    let protocol_display = strip_known_module_prefix(protocol);
    if protocol_display.is_empty() || type_end <= where_at + 1 {
        return None;
    }
    // Skip the requirement columns after `where`: each is
    // `<generic param>_<module>_<Protocol>`.
    let mut start = where_at + 1;
    while start + 2 < type_end {
        let param = columns[start];
        let module = columns[start + 1];
        let requirement = columns[start + 2];
        let param_like = !param.is_empty()
            && param.len() <= 3
            && param.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        if param_like
            && is_known_module_column(module)
            && requirement.starts_with(|c: char| c.is_ascii_uppercase())
            && start + 3 <= type_end
        {
            start += 3;
        } else {
            break;
        }
    }
    if start >= type_end {
        return None;
    }
    let type_columns = &columns[start..type_end];
    let type_display = reconstruct_std_type_columns(type_columns)?;
    let module = module_in.to_owned();
    // A generic parameter column (`A`, `B`, `T`) is a placeholder of the
    // printed signature, not a type the conformance names: the conformance
    // record is without a concrete type, so the path is the protocol's
    // conformance alone and the evidence states the printed type.
    let has_placeholder = type_columns.iter().any(|column| is_generic_parameter_column(column));
    let (path, owner, evidence) = if has_placeholder {
        (
            format!("{protocol_display}.conformance"),
            format!("{module_in}.{protocol_display}"),
            format!(
                "printed {}generic protocol conformance descriptor `{name}`: generic type `{type_display}` in `{module_in}` (generic parameter placeholder, type not concrete), protocol `{protocol_display}` ({module_in}.{protocol_display})",
                if merged { "merged " } else { "" }
            ),
        )
    } else {
        (
            format!("{type_display}.{protocol_display}.conformance"),
            format!("{module_in}.{type_display}"),
            format!(
                "printed {}protocol conformance descriptor `{name}`: generic type `{type_display}` in `{module_in}`, protocol `{protocol_display}` ({module_in}.{protocol_display})",
                if merged { "merged " } else { "" }
            ),
        )
    };
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence,
        module,
        extension_module: None,
        owner: Some(owner),
        member: "conformance".to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::WitnessTableAccessor,
        is_static: true,
        is_thunk: false,
        demangled: None,
    })
}

/// Whether `column` is a printed generic parameter placeholder: a single
/// upper-case letter (`A`, `T`) or a dotted parameter (`A.Element`).
fn is_generic_parameter_column(column: &str) -> bool {
    column
        .split('.')
        .next()
        .is_some_and(|head| head.len() == 1 && head.starts_with(|ch: char| ch.is_ascii_uppercase()))
}

/// The column count of a standard-library generic container.
fn stdlib_container_arity(name: &str) -> Option<usize> {
    Some(match name {
        "Array" | "Set" | "Optional" | "ContiguousArray" | "ArraySlice" | "Range"
        | "ClosedRange" | "CollectionOfOne" | "UnsafeBufferPointer"
        | "UnsafeMutableBufferPointer" => 1,
        "Dictionary" | "Result" | "KeyValuePairs" => 2,
        _ => return None,
    })
}

/// Upper bound on speculative argument-split checks in one printed type
/// expression, so long ambiguous column runs stay bounded work.
const MAX_SPLIT_PROBES: usize = 256;

/// Rebuild a flattened printed type expression from its columns
/// (`Swift_Array_A` → `Array<A>`, `FixtureApp_LayoutEntry` →
/// `FixtureApp.LayoutEntry`).
fn reconstruct_std_type_columns(columns: &[&str]) -> Option<String> {
    let mut index = 0usize;
    let mut probes = MAX_SPLIT_PROBES;
    let text = reconstruct_std_type(columns, &mut index, 0, &mut probes)?;
    (index == columns.len()).then_some(text)
}

/// Parse one printed type from `columns` starting at `*index`.
///
/// `args_after` is how many further type arguments enclosing generic
/// containers still expect after this type. It tells a capitalized column
/// that starts the next argument from a nested component of the current
/// type: `Swift_Dictionary_FixtureApp_Key_FixtureApp_Value` is
/// `Dictionary<FixtureApp.Key, FixtureApp.Value>` (the second `FixtureApp`
/// repeats the module column and starts the second argument), while
/// `Swift_Array_FixtureApp_Outer_Inner` keeps the capitalized columns as
/// one nested path (`Array<FixtureApp.Outer.Inner>`). A single-letter
/// uppercase column (`A`, `T`) is a generic parameter and starts a new
/// argument when the remaining columns can fill the pending arguments.
fn reconstruct_std_type(
    columns: &[&str],
    index: &mut usize,
    args_after: usize,
    probes: &mut usize,
) -> Option<String> {
    let column = *columns.get(*index)?;
    *index += 1;
    if let Some(class) = column.strip_prefix("__C_") {
        if !class.is_empty() && class.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Some(class.to_owned());
        }
        return None;
    }
    if let Some(arity) = stdlib_container_arity(column) {
        let start = *index;
        let mut args: Vec<String> = Vec::with_capacity(arity);
        let mut probe = start;
        for arg_index in 0..arity {
            if probe >= columns.len() {
                break;
            }
            let Some(arg) = reconstruct_std_type(
                columns,
                &mut probe,
                (arity - arg_index - 1) + args_after,
                probes,
            ) else {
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
    if is_known_module_column(column) {
        let name = *columns.get(*index)?;
        *index += 1;
        if let Some(arity) = stdlib_container_arity(name) {
            let start = *index;
            let mut args: Vec<String> = Vec::with_capacity(arity);
            let mut probe = start;
            for arg_index in 0..arity {
                if probe >= columns.len() {
                    break;
                }
                let Some(arg) = reconstruct_std_type(
                    columns,
                    &mut probe,
                    (arity - arg_index - 1) + args_after,
                    probes,
                ) else {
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
    let module_column = column;
    let mut parts = vec![column.to_owned()];
    while let Some(next) = columns.get(*index) {
        if let Some(after) = private_context_end(columns, *index) {
            *index = after;
            continue;
        }
        if !(next.starts_with(|c: char| c.is_ascii_uppercase())
            && !is_known_module_column(next)
            && stdlib_container_arity(next).is_none())
        {
            break;
        }
        let starts_next_arg = args_after > 0
            && (next.len() == 1 || *next == module_column)
            && fills_pending_args(columns, *index, args_after, probes);
        if starts_next_arg {
            break;
        }
        parts.push((*next).to_owned());
        *index += 1;
    }
    Some(parts.join("."))
}

/// Whether `pending` printed type arguments starting at `from` parse and
/// consume every remaining column. A candidate argument split is only kept
/// when the columns after it form exactly the arguments the enclosing
/// containers still need.
fn fills_pending_args(
    columns: &[&str],
    from: usize,
    pending: usize,
    probes: &mut usize,
) -> bool {
    if *probes == 0 {
        return false;
    }
    *probes -= 1;
    let mut probe = from;
    for remaining in (1..=pending).rev() {
        if reconstruct_std_type(columns, &mut probe, remaining - 1, probes).is_none() {
            return false;
        }
    }
    probe == columns.len()
}

/// The column index after a printed file-private context `(Name in HASH)`
/// when `columns[index]` is its `in` column: flattened by `c_identifier`,
/// `(CodingKeys in _HASH)` becomes the columns `CodingKeys`, `in`, `HASH`
/// (`in__HASH`; one or two underscores) and the hash is at least 16 ASCII
/// hex digits. `None` for any other column pair.
fn private_context_end(columns: &[&str], index: usize) -> Option<usize> {
    if columns.get(index) != Some(&"in") {
        return None;
    }
    let hash = *columns.get(index + 1)?;
    (hash.len() >= 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(index + 2)
}

/// Whether `part` is one of the system module columns a printed qualified
/// type or protocol can start with.
fn is_known_module_column(part: &str) -> bool {
    matches!(
        part,
        "Swift" | "Foundation" | "Dispatch" | "CoreGraphics" | "ObjectiveC" | "os" | "Darwin"
            | "_Concurrency"
    )
}

/// The module of a demangled witness/conformance type text: the leading
/// `__C.` pseudo-module is ignored, brackets around an array type are
/// skipped, and the first column before `.` or `<` names the module.
fn module_of_witness_type(type_text: &str) -> String {
    let stripped = strip_objc_module(type_text);
    let trimmed = stripped.trim_start_matches('[');
    if let Some(first) = trimmed.split(['.', '<', ' ']).next()
        && is_printed_column(first)
    {
        return first.to_owned();
    }
    module_of_type_path(trimmed)
}

/// Split a printed type path at `_` outside `<...>` bracket pairs
/// (`Swift.Set<Swift.String>` stays one part). Empty parts are dropped;
/// characters outside identifier letters and brackets make the split fail.
fn split_top_level_underscores(text: &str) -> Option<Vec<&str>> {
    if text.is_empty() || text.len() > MAX_DESCRIPTIVE {
        return None;
    }
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'<' => depth = depth.saturating_add(1),
            b'>' => depth = depth.checked_sub(1)?,
            b'_' if depth == 0 => {
                if index > start {
                    parts.push(&text[start..index]);
                }
                start = index + 1;
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'_' => {}
            _ => return None,
        }
    }
    if depth != 0 {
        return None;
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    (!parts.is_empty()).then_some(parts)
}

/// Whether a printed column is a non-empty identifier run.
fn is_printed_column(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 256
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Whether a printed column names a nominal type or protocol (starts with an
/// uppercase letter after any literal leading underscores).
fn is_printed_type_segment(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 256
        && part
            .trim_start_matches('_')
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
}

/// Remove a Swift or known-module column run from the front of a printed
/// protocol column (`SwiftEncodable` -> `Encodable`).
fn strip_known_module_prefix(part: &str) -> &str {
    for module in [
        "Swift",
        "Foundation",
        "Dispatch",
        "CoreGraphics",
        "ObjectiveC",
        "Darwin",
        "_Concurrency",
    ] {
        if let Some(rest) = part.strip_prefix(module)
            && rest.starts_with(|ch: char| ch.is_ascii_uppercase())
        {
            return rest;
        }
    }
    part
}

/// The conformance protocol path of a printed witness table accessor
/// (`Swift.Encodable` from `FixtureApp_LaunchLayout_Swift_Encodable_in_FixtureApp`).
///
/// The printed conformance is `<type columns>_<protocol>_in_<Module>`
/// (`<type> : <protocol> in <Module>` through `c_identifier`). The repeated
/// type columns are dropped when they match `type_part`, the trailing
/// `_in_<Module>` separator is removed, and a file-private context
/// `(Name in HASH)` (`Name_in__HASH` after flattening) is dropped from the
/// protocol columns before the path is rebuilt.
fn conformance_text(type_part: &str, conformance_part: &str) -> Option<String> {
    let rest = conformance_part
        .strip_prefix(type_part)
        .and_then(|rest| rest.strip_prefix('_'))
        .unwrap_or(conformance_part);
    let protocol = match rest.rsplit_once("_in_") {
        Some((protocol, _module)) => protocol,
        None => rest,
    };
    let columns = split_top_level_underscores(protocol)?;
    let mut cleaned: Vec<&str> = Vec::with_capacity(columns.len());
    let mut index = 0usize;
    while index < columns.len() {
        if let Some(after) = private_context_end(&columns, index) {
            index = after;
            continue;
        }
        cleaned.push(columns[index]);
        index += 1;
    }
    if cleaned.is_empty() {
        return None;
    }
    printed_type_path(&cleaned.join("_"))
}

/// Decode a printed enum case constructor identifier: the `c_identifier`
/// of a `WC` witness' demangled text,
/// `enum_case_for_FixtureApp_FixtureQoS_QoSClass_userInitiated_FixtureApp_FixtureQoS_QoSClass_Type_FixtureApp_FixtureQoS_QoSClass`
/// → `FixtureQoS.QoSClass.userInitiated` (a static enum case reference;
/// the name layer's `printed_enum_case_path` recovers the path from the
/// repeated type columns). Labels stay unknown.
fn printed_enum_case_call(name: &str) -> Option<SwiftCallName> {
    if !name.starts_with("enum_case_for_") {
        return None;
    }
    let path = swift_names::printed_enum_case_path(name)?;
    let (owner, member) = path.rsplit_once('.')?;
    let owner = owner.to_owned();
    let member = member.to_owned();
    let evidence = format!(
        "printed enum case constructor identifier `{name}` (c_identifier of `enum case for ...` demangled text): case `{owner}.{member}`"
    );
    // The printed identifier dropped the module column; the readable path
    // starts at the outer type (`FixtureQoS.QoSClass.userInitiated`).
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence,
        module: String::new(),
        extension_module: None,
        owner: Some(owner),
        member,
        labels: Vec::new(),
        kind: SwiftCallKind::Function,
        is_static: true,
        is_thunk: false,
        demangled: None,
    })
}

/// Decode a printed closure or partial apply forwarder identifier
/// (`partial_apply_forwarder_for_closure_1_in_FixtureApp_AppDelegate_setupPanel_in__HASH`,
/// `closure_1_in_FixtureApp_topLevel`) through the name layer's
/// `printed_closure`: `AppDelegate.setupPanel.closure1.forwarder`,
/// `topLevel.closure1`. A forwarder is a thunk; a closure body is an
/// instance-like function value.
fn printed_closure_call(name: &str) -> Option<SwiftCallName> {
    let looks_like_closure = name.strip_prefix('_').unwrap_or(name);
    if !(looks_like_closure.starts_with("closure_")
        || looks_like_closure.starts_with("partial_apply_forwarder_for_closure_")
        || looks_like_closure.starts_with("partial_apply_ObjC_forwarder_for_closure_")
        || looks_like_closure.starts_with("partial_apply_objc_forwarder_for_closure_"))
    {
        return None;
    }
    let closure = swift_names::printed_closure(name)?;
    let mut owner_parts = closure.context.clone();
    owner_parts.push(closure.method.clone());
    let owner = (closure.context.iter().any(|part| !part.is_empty()))
        .then(|| owner_parts.join("."));
    let member = if closure.forwarder {
        format!("closure{}.forwarder", closure.number)
    } else {
        format!("closure{}", closure.number)
    };
    let evidence = format!(
        "printed {}{} identifier `{name}` (c_identifier of demangled text): `{}{}`",
        if closure.forwarder {
            "partial apply forwarder for closure"
        } else {
            "closure"
        },
        format!(" #{}", closure.number),
        closure.path,
        if closure.forwarder { " (thunk)" } else { "" }
    );
    Some(SwiftCallName {
        receiver_kind: if owner.is_some() {
            ReceiverKind::Instance
        } else {
            ReceiverKind::StdlibFunction
        },
        path: closure.path.clone(),
        call_display: closure.path.clone(),
        evidence,
        module: closure.module.clone(),
        extension_module: None,
        owner,
        member,
        labels: Vec::new(),
        kind: if closure.forwarder {
            SwiftCallKind::Thunk
        } else {
            SwiftCallKind::Function
        },
        is_static: false,
        is_thunk: closure.forwarder,
        demangled: None,
    })
}

/// One alphanumeric run of a printed descriptive identifier and the number
/// of underscores immediately before it.
struct DescrPart<'a> {
    underscores: usize,
    text: &'a str,
}

fn descriptive_parts(text: &str) -> Option<Vec<DescrPart<'_>>> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0usize;
    let mut underscores = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'_' {
            underscores += 1;
            index += 1;
            continue;
        }
        if byte.is_ascii_alphanumeric() {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
                index += 1;
            }
            parts.push(DescrPart {
                underscores,
                text: &text[start..index],
            });
            underscores = 0;
            continue;
        }
        return None;
    }
    // A trailing underscore run is a suffix of the demangled text that
    // `c_identifier` kept; it carries no column.
    if parts.is_empty() || parts.len() > 512 {
        return None;
    }
    Some(parts)
}

/// Whether a printed component names a type: it starts with an uppercase
/// letter after any literal leading underscores (`String`, `_Variant`,
/// `__RawDictionaryStorage`).
fn is_type_component(component: &str) -> bool {
    component
        .trim_start_matches('_')
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_uppercase())
}

const KNOWN_DESCRIPTIVE_MODULES: &[&str] = &[
    "Swift",
    "Foundation",
    "Dispatch",
    "CoreGraphics",
    "ObjectiveC",
    "os",
    "Darwin",
    "_Concurrency",
];

const ACCESSOR_GETTER_TAGS: &[&str] = &[
    "getter",
    "read",
    "unsafeAddressor",
    "owningAddressor",
    "nativeOwningAddressor",
    "unsafeMutableAddressor",
    "owningMutableAddressor",
    "nativeOwningMutableAddressor",
];
const ACCESSOR_SETTER_TAGS: &[&str] = &["setter", "willset", "didset"];
const ACCESSOR_MODIFY_TAGS: &[&str] = &["modify", "materializeForSet"];

fn format_labels(labels: &[String]) -> String {
    let mut out = String::new();
    for label in labels {
        if label == "_" {
            out.push_str("_:");
        } else {
            out.push_str(label);
            out.push(':');
        }
    }
    out
}

/// Verified argument labels of standard-library and Foundation members when
/// only the printed descriptive identifier is available. The printed form
/// is the demangled text through `c_identifier`, which loses the colon and
/// comma punctuation that carries labels; these labels come from the same
/// demangled signatures (each row is checked against its raw symbol in
/// `swift_runtime_tests`). A member not listed here keeps unknown labels
/// (empty `labels` and `call_display == path`) rather than a guess.
fn descriptive_labels(module: &str, owner: &str, member: &str) -> Option<&'static [&'static str]> {
    const TABLE: &[((&str, &str, &str), &[&str])] = &[
        (("Swift", "String", "hasPrefix"), &["_"]),
        (("Swift", "String", "_fromSubstring"), &["_"]),
        (("Swift", "String", "_bridgeToObjectiveC"), &[]),
        (
            ("Swift", "String", "_unconditionallyBridgeFromObjectiveC"),
            &["_"],
        ),
        (
            ("Swift", "String", "_conditionallyBridgeFromObjectiveC"),
            &["_", "result"],
        ),
        (
            ("Swift", "String", "_forceBridgeFromObjectiveC"),
            &["_", "result"],
        ),
        (("Swift", "String", "lowercased"), &[]),
        (("Swift", "String", "append"), &["_"]),
        (("Swift", "Double", "_bridgeToObjectiveC"), &[]),
        (("Swift", "Array", "_bridgeToObjectiveC"), &[]),
        (("Swift", "Dictionary", "_bridgeToObjectiveC"), &[]),
        (("Swift", "Dictionary", "init"), &["dictionaryLiteral"]),
        (("Swift", "Dictionary._Variant", "removeValue"), &["forKey"]),
        (("Swift", "Collection", "dropFirst"), &["_"]),
        (
            ("Swift", "Sequence", "_copySequenceContents"),
            &["initializing"],
        ),
        (("Swift", "Array", "replaceSubrange"), &["_", "with"]),
        (
            ("Swift", "Array", "_makeUniqueAndReserveCapacityIfNotUnique"),
            &[],
        ),
        (
            ("Swift", "Array", "_createNewBuffer"),
            &["bufferIsUnique", "minimumCapacity", "growForAppend"],
        ),
        (
            ("Swift", "Array", "_appendElementAssumeUniqueAndCapacity"),
            &["_", "newElement"],
        ),
        (("Swift", "__RawDictionaryStorage", "find"), &["_"]),
        (
            ("Swift", "_NativeDictionary", "setValue"),
            &["_", "forKey", "isUnique"],
        ),
        (
            ("Swift", "_ContiguousArrayBuffer", "init"),
            &["_uninitializedCount", "minimumCapacity"],
        ),
        (
            ("Swift", "_SetStorage", "resize"),
            &["original", "capacity", "move"],
        ),
        (
            ("Swift", "", "_stringCompareWithSmolCheck"),
            &["_", "_", "expecting"],
        ),
        (("Swift", "", "_bridgeAnythingToObjectiveC"), &["_"]),
        (("Foundation", "JSONEncoder", "encode"), &["_"]),
        (("Foundation", "JSONDecoder", "decode"), &["_", "from"]),
        (("Foundation", "Data", "write"), &["to", "options"]),
        (("Foundation", "Data", "init"), &["contentsOf", "options"]),
        (("Foundation", "URL", "deletingPathExtension"), &[]),
        (("Foundation", "URL", "path"), &[]),
        (("Foundation", "JSONEncoder", "init"), &[]),
        (("Foundation", "JSONDecoder", "init"), &[]),
        (("CoreGraphics", "CGFloat", "_bridgeToObjectiveC"), &[]),
    ];
    TABLE
        .iter()
        .find(|((m, o, name), _)| *m == module && *o == owner && *name == member)
        .map(|(_, labels)| *labels)
}

/// Decode the decompiler's printed descriptive identifier (`c_identifier`
/// of demangled Swift text). Only the standard-library/Foundation modules
/// and extension forms are decoded; application identifiers keep their
/// existing naming layer. Metadata/thunk prefixes are recognised inside the
/// printed spelling (`dispatch_thunk_of_...`, `static_...`,
/// `_extension_in_<Module>_...`).
fn descriptive_call_name(name: &str) -> Option<SwiftCallName> {
    if name.len() > MAX_DESCRIPTIVE {
        return None;
    }
    if let Some(call) = printed_enum_case_call(name) {
        return Some(call);
    }
    if let Some(call) = printed_closure_call(name) {
        return Some(call);
    }
    let mut rest = name;
    let mut is_static = false;
    let mut is_thunk = false;
    let mut method_descriptor = false;
    let mut extension_module: Option<String> = None;
    loop {
        if let Some(next) = rest.strip_prefix("static_") {
            is_static = true;
            rest = next;
            continue;
        }
        if let Some(next) = rest.strip_prefix("dispatch_thunk_of_") {
            is_thunk = true;
            rest = next;
            continue;
        }
        if let Some(next) = rest.strip_prefix("method_descriptor_for_") {
            is_thunk = true;
            method_descriptor = true;
            rest = next;
            continue;
        }
        if let Some(next) = rest
            .strip_prefix("partial_apply_forwarder_for_")
            .or_else(|| rest.strip_prefix("partial_apply_objc_forwarder_for_"))
        {
            is_thunk = true;
            rest = next;
            continue;
        }
        let extension = rest
            .strip_prefix("_extension_in_")
            .or_else(|| rest.strip_prefix("extension_in_"));
        if let Some(after) = extension {
            let (module, tail) = after.split_once('_')?;
            if module.is_empty()
                || module.len() > 64
                || !module
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return None;
            }
            extension_module = Some(module.to_owned());
            rest = tail;
            // `(extension in M):__C.Class` becomes `..._M___C_Class`. The
            // printed columns of a Clang class name may contain underscores
            // that `c_identifier` cannot tell apart from column separators:
            // `__C_OS_dispatch_queue_async` could be the class
            // `OS_dispatch_queue` with member `async` or the class `OS`
            // with member `dispatch_queue_async`. The class length is only
            // in the raw mangling (`So17OS_dispatch_queueC`), so printed
            // extension names on Clang classes are left to the raw-symbol
            // path rather than guessed here.
            if rest.starts_with("__C_") {
                return None;
            }
            continue;
        }
        break;
    }
    let parts = descriptive_parts(rest)?;
    if parts[0].underscores != 0 {
        return None;
    }
    let first = parts[0].text;
    let mut components: Vec<String> = Vec::with_capacity(parts.len().saturating_sub(1));
    for part in &parts[1..] {
        let lead = "_".repeat(part.underscores.saturating_sub(1));
        components.push(format!("{lead}{}", part.text));
    }
    let known_module = KNOWN_DESCRIPTIVE_MODULES.contains(&first);
    let (module, context, member_index) = if known_module {
        let mut context = Vec::new();
        let mut index = 0usize;
        while index < components.len() && is_type_component(&components[index]) {
            context.push(components[index].clone());
            index += 1;
        }
        if index >= components.len() {
            return None;
        }
        (first.to_owned(), context, index)
    } else {
        // An application or framework descriptive identifier
        // (`FixtureApp_HotKeyManager_register...`) or a readable name-layer
        // identifier (`AppDelegate_showPanel[_specialized]`). Both come from
        // Swift demangled text; the columns after the member carry the
        // parameter types and labels, which a printed identifier cannot
        // recover reliably, so labels stay unknown.
        if !first.starts_with(|ch: char| ch.is_ascii_uppercase()) {
            return None;
        }
        if components
            .first()
            .is_some_and(|component| is_type_component(component))
        {
            // `Module.Type...member...`: the second column starts the type
            // path, which needs at least one type and a following member.
            if components.len() < 2 {
                return None;
            }
            let mut context = Vec::new();
            let mut index = 0usize;
            while index < components.len() && is_type_component(&components[index]) {
                context.push(components[index].clone());
                index += 1;
            }
            if index >= components.len() {
                return None;
            }
            (first.to_owned(), context, index)
        } else {
            // `Owner_member...`: the first column is the owner type.
            if components.is_empty() {
                return None;
            }
            (String::new(), vec![first.to_owned()], 0)
        }
    };
    let mut member = components[member_index].clone();
    let mut index = member_index + 1;
    // An identifier with a doubled leading underscore (`__allocating_init`)
    // keeps its internal underscore as a separate column.
    if matches!(
        member.as_str(),
        "__allocating" | "__deallocating" | "allocating"
    ) && components.get(index).is_some_and(|next| next == "init")
    {
        member.push_str("_init");
        index += 1;
    }
    if member.is_empty()
        || member.len() > 200
        || member.starts_with(|ch: char| ch.is_ascii_digit())
        || member.starts_with(|ch: char| ch.is_ascii_uppercase())
        || !member
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let mut kind = if context.is_empty() {
        SwiftCallKind::Function
    } else {
        SwiftCallKind::Method
    };
    let next = components.get(index).map(String::as_str);
    let mut suffix_tag: Option<&str> = None;
    if next.is_some_and(|tag| ACCESSOR_GETTER_TAGS.contains(&tag)) {
        kind = SwiftCallKind::PropertyGetter;
    } else if next.is_some_and(|tag| ACCESSOR_SETTER_TAGS.contains(&tag)) {
        kind = SwiftCallKind::PropertySetter;
    } else if next.is_some_and(|tag| ACCESSOR_MODIFY_TAGS.contains(&tag)) {
        kind = SwiftCallKind::PropertyModify;
    } else if next
        .is_some_and(|tag| matches!(tag, "specialized" | "outlined" | "merged" | "forwarder"))
    {
        is_thunk = true;
        suffix_tag = next;
    } else if next == Some("methodDescriptor") {
        is_thunk = true;
        method_descriptor = true;
        suffix_tag = next;
    }
    let is_accessor = matches!(
        kind,
        SwiftCallKind::PropertyGetter
            | SwiftCallKind::PropertySetter
            | SwiftCallKind::PropertyModify
    );
    if !is_accessor {
        if same_initializer(&member) {
            member = "init".to_owned();
            kind = SwiftCallKind::Initializer;
        } else if method_descriptor {
            kind = SwiftCallKind::MethodDescriptor;
        } else if is_thunk {
            kind = SwiftCallKind::Thunk;
        }
    } else if method_descriptor {
        kind = SwiftCallKind::MethodDescriptor;
    }
    if matches!(kind, SwiftCallKind::Initializer) {
        is_static = true;
    }
    let owner = (!context.is_empty()).then(|| {
        let columns: Vec<&str> = context.iter().map(String::as_str).collect();
        reconstruct_std_type_columns(&columns).unwrap_or_else(|| context.join("."))
    });
    let owner_key = owner.as_deref().unwrap_or("");
    let path = match &owner {
        Some(owner) => format!("{owner}.{member}"),
        None => member.clone(),
    };
    let (labels, labels_known) = if is_accessor {
        (Vec::new(), true)
    } else {
        match descriptive_labels(&module, owner_key, &member) {
            Some(labels) => (
                labels.iter().map(|label| (*label).to_owned()).collect(),
                true,
            ),
            None => (Vec::new(), false),
        }
    };
    let call_display = if is_accessor {
        path.clone()
    } else if labels_known {
        format!("{path}({})", format_labels(&labels))
    } else {
        path.clone()
    };
    let receiver_kind = if owner.is_none() {
        ReceiverKind::StdlibFunction
    } else if is_static {
        ReceiverKind::Static
    } else {
        ReceiverKind::Instance
    };
    let mut evidence =
        format!("printed descriptive identifier `{name}` (c_identifier of demangled Swift text)");
    if !module.is_empty() {
        evidence.push_str(&format!(": module `{module}`"));
    }
    if let Some(owner) = &owner {
        evidence.push_str(&format!(", owner `{owner}`"));
    }
    evidence.push_str(&format!(", member `{member}`"));
    if let Some(tag) = suffix_tag {
        evidence.push_str(&format!(", suffix `{tag}`"));
    }
    if let Some(ext) = &extension_module {
        evidence.push_str(&format!(", extension in `{ext}`"));
    }
    if is_thunk {
        evidence.push_str(", thunk prefix");
    }
    if method_descriptor {
        evidence.push_str(", method descriptor");
    }
    if is_static {
        evidence.push_str(", static");
    }
    if !labels_known {
        evidence.push_str("; argument labels are not recoverable from the printed spelling");
    }
    let module = if module.is_empty() {
        extension_module.clone().unwrap_or_default()
    } else {
        module
    };
    Some(SwiftCallName {
        receiver_kind,
        path,
        call_display,
        evidence,
        module,
        extension_module,
        owner,
        member,
        labels,
        kind,
        is_static,
        is_thunk,
        demangled: None,
    })
}

// ---------------------------------------------------------------------------
// Raw Swift manglings
// ---------------------------------------------------------------------------

/// Decode a raw Swift symbol or the printed form of one.
fn mangled_call_name(raw: &str, shown: &str) -> Option<SwiftCallName> {
    if let Some(call) = outlined_call_name(raw, shown) {
        return Some(call);
    }
    if let Some(call) = metadata_record_call(raw, shown) {
        return Some(call);
    }
    match demangle_swift::demangle(raw) {
        Demangled::Full(text) => {
            if let Some(call) = witness_text_call(&text, raw, shown) {
                return Some(call);
            }
            if let Some(call) = call_from_demangled_text(&text, raw, shown, None) {
                return Some(call);
            }
            if is_metadata_demangled(&text) {
                return swift_names::symbol(raw).and_then(|symbol| {
                    convert_symbol_with_evidence(
                        symbol,
                        None,
                        raw,
                        Some(text.as_str()),
                        shown,
                        false,
                        None,
                    )
                });
            }
            None
        }
        Demangled::Partial { reason, .. } => {
            if let Some(call) = base_outside_partial(raw, shown, &reason) {
                return Some(call);
            }
            swift_names::symbol(raw).and_then(|symbol| {
                convert_symbol_with_evidence(symbol, None, raw, None, shown, true, None)
            })
        }
        Demangled::NotSwift => None,
    }
}

/// A metadata record suffix: `Md` is the demangling cache variable holding
/// a nominal type's metadata value, `MR` is the reference to that type's
/// mangled name (the data a metadata accessor passes to
/// `swift_getTypeByMangledNameInContext`). Both name the type's metadata in
/// Swift (`Type.self`).
#[derive(Clone, Copy)]
enum MetadataRecord {
    LazyCache,
    MangledNameRef,
}

/// Decode a mangled metadata record (`...Md`, `...MR`, and their `Tm`
/// merged forms) whose type prefix is a type spelling
/// (`_$sShySSGMd`: `Set<String>`'s demangling cache variable;
/// `_$sSDySSSiGMR`: `Dictionary<String, Int>`'s mangled name reference).
///
/// The in-tree demangler stops at these suffixes, so the record is read
/// here: the demangler decodes the type prefix before the suffix, and the
/// suffix names which metadata record it is. Only a prefix that demangles
/// completely to one type (`looks_like_metadata_type`) is accepted, so a
/// suffix on anything that is not a type returns `None` and leaves the
/// partial-symbol handling in place.
fn metadata_record_call(raw: &str, shown: &str) -> Option<SwiftCallName> {
    let (core, merged) = match raw.strip_suffix("Tm") {
        Some(core) => (core, true),
        None => (raw, false),
    };
    let (prefix, record) = if let Some(prefix) = core.strip_suffix("Md") {
        (prefix, MetadataRecord::LazyCache)
    } else if let Some(prefix) = core.strip_suffix("MR") {
        (prefix, MetadataRecord::MangledNameRef)
    } else {
        return None;
    };
    if prefix.len() < 4 || prefix.len() > MAX_INPUT {
        return None;
    }
    let Demangled::Full(text) = demangle_swift::demangle(prefix) else {
        return None;
    };
    let text = strip_unmangled_suffix(&text);
    if !looks_like_metadata_type(text) {
        return None;
    }
    let owner = witness_type_display(&strip_objc_module(text));
    let module = module_of_witness_type(text);
    let path = format!("{owner}.self");
    let (suffix, word) = match record {
        MetadataRecord::LazyCache => ("Md", "demangling cache variable for type metadata"),
        MetadataRecord::MangledNameRef => ("MR", "mangled name ref for type metadata"),
    };
    let mut evidence = format!(
        "raw Swift symbol `{shown}`: metadata record suffix `{suffix}`{}; type prefix demangles to `{text}` ({}{word})",
        if merged { " (merged Tm)" } else { "" },
        if merged { "merged " } else { "" }
    );
    if shown != raw {
        evidence.push_str(&format!(" (printed `$` as `_`: `{raw}`)"));
    }
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence,
        module,
        extension_module: None,
        owner: Some(owner),
        member: "self".to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::TypeMetadata,
        is_static: true,
        is_thunk: false,
        demangled: Some(format!(
            "{}{word} for {text}",
            if merged { "merged " } else { "" }
        )),
    })
}

/// Whether demangled text is a type a metadata record names: one nominal
/// path, a bound generic (`Swift.Set<Swift.String>`), a sugar collection
/// spelling (`[Swift.String : Swift.Int]`, `[Swift.Int]`,
/// `Swift.String?`) or a Clang class path (`__C.NSView`). Anything with an
/// entity signature (`(...)`, `->`), an attribute/thunk word or an
/// unmangled suffix is not a type record.
fn looks_like_metadata_type(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_INPUT {
        return false;
    }
    if text.contains(" -> ")
        || text.contains(" : ")
        || text.contains(" in ")
        || text.contains('(')
        || text.contains(')')
        || text.contains('"')
    {
        return false;
    }
    if [
        "static ",
        "merged ",
        "dispatch thunk",
        "method descriptor",
        "dynamic ",
        "super ",
        "type metadata",
        "protocol ",
    ]
    .iter()
    .any(|word| text.starts_with(word))
    {
        return false;
    }
    let first = text.chars().next();
    let boundary = first.is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_' || ch == '[');
    let shape = text.contains('.') || text.contains('[') || text.ends_with('?');
    boundary && shape
}

/// Which witness/conformance record a demangled record prefix names.
#[derive(Clone, Copy)]
enum WitnessText {
    /// `lazy protocol witness table accessor for type ... and conformance ...`
    Accessor,
    /// `lazy protocol witness table cache variable for type ... and conformance ...`
    Cache,
    /// `protocol witness table for Type : Protocol in Module`
    Table,
    /// `protocol conformance descriptor for Type : Protocol in Module`
    Conformance,
}

/// Decode demangled witness-table, witness-table cache and protocol
/// conformance record text (optionally prefixed `merged ` / `static `),
/// including generic types and conformances
/// (`merged lazy protocol witness table accessor for type [FixtureApp.Entry]
/// and conformance [FixtureApp.Entry] : Swift.Encodable in Swift`). The
/// result is `<Type>.witnessTable` or `<Type>.<Protocol>.conformance`;
/// `None` for any other text, so the general callable parsing handles it.
pub(crate) fn witness_text_call(text: &str, raw: &str, shown: &str) -> Option<SwiftCallName> {
    let text = strip_unmangled_suffix(text.trim());
    let mut merged = false;
    let mut rest = text;
    loop {
        if let Some(after) = rest.strip_prefix("merged ") {
            merged = true;
            rest = after.trim_start();
        } else if let Some(after) = rest.strip_prefix("static ") {
            rest = after.trim_start();
        } else {
            break;
        }
    }
    if let Some(after) = rest.strip_prefix("protocol witness for ") {
        return demangled_protocol_witness_call(after, merged, text, raw, shown);
    }
    let prefixes = [
        (
            WitnessText::Accessor,
            "lazy protocol witness table accessor for type ",
        ),
        (
            WitnessText::Cache,
            "lazy protocol witness table cache variable for type ",
        ),
        (WitnessText::Accessor, "protocol witness table accessor for "),
        (WitnessText::Table, "protocol witness table for "),
        (
            WitnessText::Conformance,
            "protocol conformance descriptor for ",
        ),
    ];
    let (record, after) = prefixes
        .iter()
        .find_map(|(kind, prefix)| rest.strip_prefix(prefix).map(|after| (*kind, after)))?;
    // Generic conformance records open with their signature:
    // `<A where ...> Type : Protocol in Module`.
    let after = match after.strip_prefix('<') {
        Some(_) => {
            let close = matching_close(after, 0)?;
            after[close + 1..].trim_start()
        }
        None => after,
    };
    let (type_text, conformance) = match record {
        WitnessText::Accessor | WitnessText::Cache => {
            // The type is the bracket-balanced run before ` and conformance `.
            match top_level_word(after, " and conformance ") {
                Some(split) => (
                    after[..split].trim(),
                    Some(after[split + " and conformance ".len()..].trim()),
                ),
                None => (after.trim(), None),
            }
        }
        WitnessText::Table | WitnessText::Conformance => match after.rsplit_once(" : ") {
            Some((head, _)) => (head.trim(), Some(after.trim())),
            None => (after.trim(), None),
        },
    };
    if type_text.is_empty() {
        return None;
    }
    let owner_text = strip_objc_module(type_text);
    let owner = witness_type_display(&owner_text);
    let module = module_of_witness_type(type_text);
    let conformance_parts = conformance.and_then(conformance_protocol_name);
    // A conformance descriptor whose own type carries a generic parameter
    // placeholder (`Swift.Array<A>`) does not name a concrete conformance:
    // the path is the protocol's conformance alone and the printed type is
    // stated in the evidence.
    let generic_placeholder = matches!(record, WitnessText::Conformance)
        && type_text_has_generic_placeholder(owner_text.as_str());
    let (path, owner_field, member, detail) = if matches!(record, WitnessText::Conformance) {
        let (protocol, declaring) = conformance_parts?;
        let detail = format!(
            ", protocol `{protocol}`{}",
            declaring
                .map(|module| format!(" in `{module}`"))
                .unwrap_or_default()
        );
        if generic_placeholder {
            (
                format!("{protocol}.conformance"),
                protocol.clone(),
                "conformance",
                Some(format!(
                    "{detail}; generic type `{owner}` is a generic parameter placeholder, not a concrete conformance"
                )),
            )
        } else {
            (
                format!("{owner}.{protocol}.conformance"),
                owner.clone(),
                "conformance",
                Some(detail),
            )
        }
    } else {
        let detail = conformance_parts.map(|(protocol, declaring)| {
            format!(
                ", protocol `{protocol}`{}",
                declaring
                    .map(|module| format!(" in `{module}`"))
                    .unwrap_or_default()
            )
        });
        (
            format!("{owner}.witnessTable"),
            owner.clone(),
            "witnessTable",
            detail,
        )
    };
    let mut evidence = format!(
        "raw Swift symbol `{shown}`: demangled to `{text}` ({}witness {})",
        if merged { "merged " } else { "" },
        match record {
            WitnessText::Accessor => "table accessor",
            WitnessText::Cache => "table cache variable",
            WitnessText::Table => "table",
            WitnessText::Conformance => "conformance descriptor",
        }
    );
    if let Some(detail) = detail {
        evidence.push_str(&detail);
    }
    if shown != raw {
        evidence.push_str(&format!(" (printed `$` as `_`: `{raw}`)"));
    }
    Some(SwiftCallName {
        receiver_kind: ReceiverKind::Static,
        call_display: path.clone(),
        path,
        evidence,
        module,
        extension_module: None,
        owner: Some(owner_field),
        member: member.to_owned(),
        labels: Vec::new(),
        kind: SwiftCallKind::WitnessTableAccessor,
        is_static: true,
        is_thunk: false,
        demangled: Some(text.to_owned()),
    })
}

/// Protocol and declaring module of demangled conformance text
/// (`[FixtureApp.Entry] : Swift.Encodable in Swift` -> `Encodable`, `Swift`).
fn conformance_protocol_name(text: &str) -> Option<(String, Option<String>)> {
    let (head, tail) = text.split_once(" : ")?;
    if head.trim().is_empty() {
        return None;
    }
    let tail = tail.trim();
    let (protocol_text, declaring) = match top_level_word(tail, " in ") {
        Some(at) => (&tail[..at], Some(tail[at + " in ".len()..].trim())),
        None => (tail, None),
    };
    let protocol_text = protocol_text.trim();
    if protocol_text.is_empty() {
        return None;
    }
    let display = witness_type_display(&strip_objc_module(protocol_text));
    let declaring = declaring.filter(|module| is_printed_column(module)).map(str::to_owned);
    Some((display, declaring))
}

/// Decode the demangled text of a protocol witness thunk: `[merged ]protocol
/// witness for <Requirement> in conformance <Type> : <Protocol> in <Module>`
/// (the `merged ` / `static ` prefix is stripped by the caller).
/// `FixtureKit.Thing.doThing() -> () in conformance FixtureKit.Panel :
/// FixtureKit.Thing in FixtureKit` → `Panel.doThing` (the conforming type
/// `FixtureKit.Panel` without its module column and the witnessed member
/// `doThing`).
///
/// The requirement is either a function (`Module.Proto.member(types) ->
/// result`) or a typed accessor (`Module.Proto.member.getter : Type`);
/// trailing accessor tags (`.getter`, `.setter`, ...) are dropped and
/// `__allocating_init` / `allocating_init` is normalized to `init`.
fn demangled_protocol_witness_call(
    rest: &str,
    merged: bool,
    text: &str,
    raw: &str,
    shown: &str,
) -> Option<SwiftCallName> {
    let split = top_level_word(rest, " in conformance ")?;
    let entity_text = rest[..split].trim();
    let conformance_text = rest[split + " in conformance ".len()..].trim();
    let (entity_core, declared_tail) = match top_level_word(entity_text, " : ") {
        Some(at) => (
            entity_text[..at].trim(),
            Some(entity_text[at + " : ".len()..].trim()),
        ),
        None => (entity_text, None),
    };
    let (qualified, mut signature) = match parameter_list_open(entity_core) {
        Some(open) => (
            entity_core[..open].trim(),
            entity_core[open..].trim().to_owned(),
        ),
        None => (entity_core.trim(), String::new()),
    };
    if let Some(tail) = declared_tail {
        if signature.is_empty() {
            signature = format!(": {tail}");
        } else {
            signature.push_str(&format!(" : {tail}"));
        }
    }
    let mut parts: Vec<&str> = qualified.split('.').collect();
    if parts.len() < 2
        || parts
            .iter()
            .any(|part| part.is_empty() || !is_printed_column(part))
    {
        return None;
    }
    while parts.len() >= 2
        && parts.last().is_some_and(|tag| {
            ACCESSOR_GETTER_TAGS.contains(tag)
                || ACCESSOR_SETTER_TAGS.contains(tag)
                || ACCESSOR_MODIFY_TAGS.contains(tag)
        })
    {
        parts.pop();
    }
    if parts.len() < 2 {
        return None;
    }
    let raw_member = *parts.last()?;
    let member = if same_initializer(raw_member) {
        "init".to_owned()
    } else if raw_member.starts_with(|ch: char| ch.is_ascii_lowercase())
        && raw_member
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        raw_member.to_owned()
    } else {
        return None;
    };
    let (module, requirement_owner) = if parts.len() >= 3 {
        (parts[0].to_owned(), parts[1..parts.len() - 1].join("."))
    } else {
        (String::new(), parts[0].to_owned())
    };
    let requirement = format!("{requirement_owner}.{member}");
    let conformance = demangled_conformance(conformance_text);
    let mut evidence = format!(
        "raw Swift symbol `{shown}`: demangled {}protocol witness thunk `{text}`: requirement `{requirement}`",
        if merged { "merged " } else { "" }
    );
    if !signature.is_empty() {
        evidence.push_str(&format!(", signature `{signature}`"));
    }
    if let Some(conformance) = &conformance {
        evidence.push_str(&format!(", conformance `{}`", conformance.note()));
    }
    if shown != raw {
        evidence.push_str(&format!(" (printed `$` as `_`: `{raw}`)"));
    }
    protocol_witness_name(
        &requirement_owner,
        &member,
        &module,
        conformance.as_ref(),
        &evidence,
        Some(text.to_owned()),
    )
}

/// The conformance of a demangled protocol witness thunk
/// (`FixtureApp.Entry : FixtureApp.FixtureProto in FixtureApp`) read into
/// its concrete type, protocol and declaring module.
fn demangled_conformance(text: &str) -> Option<WitnessConformance> {
    let (head, tail) = text.split_once(" : ")?;
    let concrete_type = witness_type_display(&strip_objc_module(head.trim()));
    if concrete_type.is_empty() {
        return None;
    }
    let tail = tail.trim();
    let (protocol_text, declaring) = match top_level_word(tail, " in ") {
        Some(at) => (&tail[..at], Some(tail[at + " in ".len()..].trim())),
        None => (tail, None),
    };
    let protocol = witness_type_display(&strip_objc_module(protocol_text.trim()));
    let protocol = (!protocol.is_empty()).then_some(protocol);
    let module = declaring
        .filter(|module| is_printed_column(module))
        .map(str::to_owned);
    Some(WitnessConformance {
        concrete_type,
        protocol,
        module,
    })
}

/// Whether a demangled type text spells one of its generic arguments with
/// a single-letter generic parameter placeholder (`Swift.Array<A>`,
/// `Swift.Array<Swift.Array<A>>`). A concrete instantiation uses type names
/// (`Swift.Array<Swift.String>`, `[FixtureApp.Entry]`).
fn type_text_has_generic_placeholder(text: &str) -> bool {
    let trimmed = text.trim();
    // Collection sugar `[A]` / `[A : B]` / `[Key : A]`: each top-level
    // element is a generic argument.
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        let mut depth = 0usize;
        let mut start = 0usize;
        let mut segments: Vec<&str> = Vec::new();
        for (index, ch) in inner.char_indices() {
            match ch {
                '<' | '[' | '(' => depth += 1,
                '>' | ']' | ')' => depth = depth.saturating_sub(1),
                ':' | ',' if depth == 0 => {
                    segments.push(&inner[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
        segments.push(&inner[start..]);
        if segments
            .iter()
            .any(|segment| is_generic_parameter_column(segment.trim()))
        {
            return true;
        }
    }
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let start = index + 1;
        let mut depth = 1usize;
        let mut cursor = start;
        let mut argument_start = start;
        while cursor < bytes.len() && depth > 0 {
            match bytes[cursor] {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        let argument = text[argument_start..cursor].trim();
                        if is_generic_parameter_column(argument) {
                            return true;
                        }
                    }
                }
                b',' if depth == 1 => {
                    let argument = text[argument_start..cursor].trim();
                    if is_generic_parameter_column(argument) {
                        return true;
                    }
                    argument_start = cursor + 1;
                }
                _ => {}
            }
            cursor += 1;
        }
        if depth > 0 {
            return false;
        }
        // Continue inside the group so nested arguments
        // (`Swift.Array<Swift.Array<A>>`) are scanned too.
        index += 1;
    }
    false
}

/// Display path of a type named in a demangled witness/conformance record:
/// `__C.` and Swift/known-module qualifiers of plain paths are dropped;
/// generic spellings (`[FixtureApp.Entry]`, `Swift.Set<A>`) stay as printed.
fn witness_type_display(text: &str) -> String {
    swift_display_type(text)
}

/// Remove the demangler's Clang pseudo-module `__C.` from a type path
/// (`__C.NSObject` -> `NSObject`).
fn strip_objc_module(text: &str) -> String {
    text.trim()
        .strip_prefix("__C.")
        .unwrap_or(text.trim())
        .to_owned()
}

/// Whether demangled text is a metadata/descriptor record rather than a
/// callable entity (which would otherwise be rejected by the callable-shape
/// guard).
fn is_metadata_demangled(text: &str) -> bool {
    let text = strip_unmangled_suffix(text.trim());
    let text = text
        .strip_prefix("static ")
        .or_else(|| text.strip_prefix("merged "))
        .map(str::trim)
        .unwrap_or(text);
    const PREFIXES: &[&str] = &[
        "type metadata accessor for ",
        "type metadata for ",
        "nominal type descriptor for ",
        "metaclass for ",
        "full type metadata for ",
        "lazy protocol witness table accessor for type ",
        "lazy protocol witness table cache variable for type ",
        "protocol witness table accessor for ",
        "protocol witness table for ",
        "protocol conformance descriptor for ",
        "value witness table for ",
        "method descriptor for ",
    ];
    PREFIXES.iter().any(|prefix| text.starts_with(prefix))
}

/// Attributes stripped from the front of demangled Swift text before the
/// name layer parses the entity.
#[derive(Debug, Default, Clone)]
struct TextFlags {
    is_static: bool,
    is_thunk: bool,
    method_descriptor: bool,
    extension_module: Option<String>,
}

/// Strip leading thunk/attribute words and a retroactive extension prefix
/// (`static`, `dispatch thunk of`, `method descriptor for`,
/// `(extension in Foundation):`), which `swift_names::parse_function_name`
/// does not all accept in one string.
fn preprocess_demangled(text: &str) -> Option<(TextFlags, String)> {
    let mut rest = text.trim();
    let mut flags = TextFlags::default();
    loop {
        if let Some(next) = rest.strip_prefix("static ") {
            flags.is_static = true;
            rest = next.trim_start();
            continue;
        }
        if let Some(next) = rest.strip_prefix("dispatch thunk of ") {
            flags.is_thunk = true;
            rest = next.trim_start();
            continue;
        }
        if let Some(next) = rest.strip_prefix("method descriptor for ") {
            flags.is_thunk = true;
            flags.method_descriptor = true;
            rest = next.trim_start();
            continue;
        }
        if let Some(next) = rest
            .strip_prefix("partial apply forwarder for ")
            .or_else(|| rest.strip_prefix("partial apply ObjC forwarder for "))
            .or_else(|| rest.strip_prefix("merged "))
            .or_else(|| rest.strip_prefix("@objc "))
            .or_else(|| rest.strip_prefix("@nonobjc "))
            .or_else(|| rest.strip_prefix("dynamic "))
            .or_else(|| rest.strip_prefix("super "))
        {
            flags.is_thunk = true;
            rest = next.trim_start();
            continue;
        }
        if let Some(next) = rest.strip_prefix("(extension in ") {
            let close = next.find("):")?;
            let module = next[..close].trim();
            if module.is_empty()
                || !module
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return None;
            }
            flags.extension_module = Some(module.to_owned());
            rest = next[close + 2..].trim_start();
            continue;
        }
        break;
    }
    (!rest.is_empty()).then(|| (flags, rest.to_owned()))
}

/// Find the top-level parameter list open parenthesis of a demangled entity,
/// skipping private context parentheses (`(setupPanel in _HASH)`) and
/// brackets. Returns `None` when the text has no parameter list.
fn parameter_list_open(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'<' => stack.push(b'>'),
            b'(' if stack.is_empty() => {
                let close = matching_close(text, index)?;
                let inner = &text[index + 1..close];
                if top_level_word(inner, " in ").is_some() {
                    index = close + 1;
                    continue;
                }
                return Some(index);
            }
            b'(' | b'[' => stack.push(if byte == b'(' { b')' } else { b']' }),
            b'>' if index > 0 && bytes[index - 1] == b'-' => {}
            b'>' | b')' | b']' => {
                if stack.pop() != Some(byte) {
                    return None;
                }
            }
            _ => {}
        }
        index += 1;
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

fn top_level_word(text: &str, word: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = 0usize;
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
            }
            _ if stack.is_empty() && text[index..].starts_with(word) => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

/// Whether preprocessed demangled text names a callable entity (a parameter
/// list after a qualified name, or a property accessor entity with ` : Type`).
/// Bare types (`Module.Type`) return `false`; `swift_names::parse_function_name`
/// would otherwise read a no-argument type as a function.
fn has_callable_shape(text: &str) -> bool {
    if let Some(open) = parameter_list_open(text) {
        return open > 0;
    }
    if let Some((entity, _ty)) = text.split_once(" : ") {
        let last = entity.rsplit('.').next().unwrap_or("").trim();
        return ACCESSOR_GETTER_TAGS.contains(&last)
            || ACCESSOR_SETTER_TAGS.contains(&last)
            || ACCESSOR_MODIFY_TAGS.contains(&last);
    }
    false
}

/// A lighter parameter scan used only when `swift_names::parse_function_name`
/// declines a callable shape (for example a parameter with a closure type
/// such as `@convention(block) () -> ()`). It extracts the qualified path
/// and argument labels from the already demangled text, checked by the same
/// callable-shape guard.
struct LiteCall {
    /// Every dotted component before the member, including the leading
    /// module when the text had one.
    context: Vec<String>,
    member: String,
    labels: Vec<String>,
    is_accessor: bool,
    accessor_tag: Option<String>,
}

fn light_call_parse(text: &str) -> Option<LiteCall> {
    // A specialization prefix (`generic specialization <...> of ...`,
    // `function signature specialization <...> of ...`): the parameters are
    // not part of the name; parse the specialized entity after ` of `.
    if text.starts_with("generic specialization <")
        || text.starts_with("function signature specialization <")
    {
        let open = text.find('<')?;
        let mut depth = 1usize;
        let mut close = None;
        for (offset, ch) in text[open + 1..].char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + 1 + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close?;
        let after = text[close + 1..].trim_start().strip_prefix("of ")?;
        return light_call_parse(after.trim_start());
    }
    if let Some(after) = text.strip_prefix("(extension in ")
        && let Some(close) = after.find("):")
    {
        return light_call_parse(after[close + 2..].trim_start());
    }
    if let Some((entity, _result)) = text.split_once(" : ") {
        let parts = split_qualified_entity(entity)?;
        let last = parts.last()?.clone();
        if !(ACCESSOR_GETTER_TAGS.contains(&last.as_str())
            || ACCESSOR_SETTER_TAGS.contains(&last.as_str())
            || ACCESSOR_MODIFY_TAGS.contains(&last.as_str()))
        {
            return None;
        }
        let member = parts.get(parts.len().wrapping_sub(2))?.clone();
        let context = parts[..parts.len().saturating_sub(2)].to_vec();
        return Some(LiteCall {
            context,
            member,
            labels: Vec::new(),
            is_accessor: true,
            accessor_tag: Some(last),
        });
    }
    let open = parameter_list_open(text)?;
    let close = matching_close(text, open)?;
    let mut qualified = text[..open].trim();
    // Drop a trailing generic signature (`encode<A where ...>`).
    if qualified.ends_with('>') {
        let mut depth = 0i32;
        let bytes = qualified.as_bytes();
        let mut start = None;
        for index in (0..bytes.len()).rev() {
            match bytes[index] {
                b'>' if !(index > 0 && bytes[index - 1] == b'-') => depth += 1,
                b'<' => {
                    depth -= 1;
                    if depth == 0 {
                        start = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(start) = start {
            qualified = qualified[..start].trim_end();
        }
    }
    let parts = split_qualified_entity(qualified)?;
    let member = parts.last()?.clone();
    let context = parts[..parts.len().saturating_sub(1)].to_vec();
    let params = &text[open + 1..close];
    let labels = parse_labels(params)?;
    Some(LiteCall {
        context,
        member,
        labels,
        is_accessor: false,
        accessor_tag: None,
    })
}

fn split_qualified_entity(text: &str) -> Option<Vec<String>> {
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
    if last.is_empty() || parts.len() > 64 {
        return None;
    }
    parts.push(last.to_owned());
    Some(parts)
}

fn parse_labels(params: &str) -> Option<Vec<String>> {
    let params = params.trim();
    if params.is_empty() {
        return Some(Vec::new());
    }
    let mut stack: Vec<char> = Vec::new();
    let mut start = 0usize;
    let mut previous: Option<char> = None;
    let mut pieces: Vec<&str> = Vec::new();
    for (index, ch) in params.char_indices() {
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
            ',' if stack.is_empty() => {
                pieces.push(&params[start..index]);
                start = index + 1;
            }
            _ => {}
        }
        previous = Some(ch);
    }
    if !stack.is_empty() {
        return None;
    }
    pieces.push(&params[start..]);
    let mut labels = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let piece = piece.trim();
        if piece.is_empty() {
            return None;
        }
        let mut stack: Vec<char> = Vec::new();
        let mut previous: Option<char> = None;
        let mut colon = None;
        for (index, ch) in piece.char_indices() {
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
                ':' if stack.is_empty() => {
                    colon = Some(index);
                    break;
                }
                _ => {}
            }
            previous = Some(ch);
        }
        match colon {
            None => labels.push("_".to_owned()),
            Some(index) => {
                let label = piece[..index].trim();
                if label == "_" {
                    labels.push("_".to_owned());
                } else if !label.is_empty()
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    labels.push(label.to_owned());
                } else {
                    return None;
                }
            }
        }
    }
    Some(labels)
}

/// Turn demangled Swift text into a call name. `base_note` is set when the
/// text came from the complete prefix of a partially decoded symbol.
fn call_from_demangled_text(
    text: &str,
    raw: &str,
    shown: &str,
    base_note: Option<&str>,
) -> Option<SwiftCallName> {
    let text = strip_unmangled_suffix(text.trim());
    let (mut flags, rest) = preprocess_demangled(text)?;
    if !has_callable_shape(&rest) {
        return None;
    }
    let mut evidence = match base_note {
        Some(note) => format!("raw Swift symbol `{shown}`: {note}; base demangles to `{text}`"),
        None => format!("raw Swift symbol `{shown}`: demangled to `{text}`"),
    };
    if shown != raw {
        evidence.push_str(&format!(" (printed `$` as `_`: `{raw}`)"));
    }
    if let Some(extension) = &flags.extension_module {
        evidence.push_str(&format!("; extension in `{extension}`"));
    }
    if let Some(symbol) = swift_names::parse_function_name(&rest) {
        if let Some(call) = convert_symbol_with_evidence(
            symbol,
            Some(&flags),
            raw,
            Some(text),
            shown,
            false,
            Some(evidence.clone()),
        ) {
            return Some(call);
        }
    }
    // A retroactive extension prefix (`(extension in Swift):...`) may sit
    // after a specialization prefix; the light parser drops both and the
    // extension module is kept in the flags.
    if flags.extension_module.is_none() {
        flags.extension_module = extension_in_text(text);
    }
    let lite = light_call_parse(&rest)?;
    let (module, context) = split_module_and_context(lite.context);
    if module.is_empty() {
        return None;
    }
    let owner = (!context.is_empty()).then(|| context.join("."));
    let is_accessor = lite.is_accessor;
    let kind = match lite.accessor_tag.as_deref() {
        Some(tag) if ACCESSOR_SETTER_TAGS.contains(&tag) => SwiftCallKind::PropertySetter,
        Some(tag) if ACCESSOR_MODIFY_TAGS.contains(&tag) => SwiftCallKind::PropertyModify,
        Some(_) => SwiftCallKind::PropertyGetter,
        None if same_initializer(&lite.member) => SwiftCallKind::Initializer,
        None if flags.method_descriptor => SwiftCallKind::MethodDescriptor,
        None if flags.is_thunk => SwiftCallKind::Thunk,
        None if owner.is_none() => SwiftCallKind::Function,
        None => SwiftCallKind::Method,
    };
    let member = if same_initializer(&lite.member) {
        "init".to_owned()
    } else {
        lite.member
    };
    let is_static = flags.is_static || matches!(kind, SwiftCallKind::Initializer);
    let path = match &owner {
        Some(owner) => format!("{owner}.{member}"),
        None => member.clone(),
    };
    let labels = if is_accessor { Vec::new() } else { lite.labels };
    let call_display = if is_accessor {
        path.clone()
    } else {
        format!("{path}({})", format_labels(&labels))
    };
    let receiver_kind = if owner.is_none() {
        ReceiverKind::StdlibFunction
    } else if is_static {
        ReceiverKind::Static
    } else {
        ReceiverKind::Instance
    };
    Some(SwiftCallName {
        receiver_kind,
        path,
        call_display,
        evidence,
        module,
        extension_module: flags.extension_module,
        owner,
        member,
        labels,
        kind,
        is_static,
        is_thunk: flags.is_thunk || flags.method_descriptor,
        demangled: Some(text.to_owned()),
    })
}

fn same_initializer(member: &str) -> bool {
    matches!(member, "__allocating_init" | "allocating_init" | "init")
}

/// Split the leading module column out of lighter-parser components.
fn split_module_and_context(mut components: Vec<String>) -> (String, Vec<String>) {
    if components.is_empty() {
        return (String::new(), components);
    }
    let first = components.remove(0);
    (first, components)
}

/// Split extension wrappers out of a `SwiftSymbol` module field when the
/// name layer kept them in the module (`(extension in Foundation):Swift`).
fn split_extension_module(module: &str) -> (Option<String>, String) {
    if let Some(rest) = module.strip_prefix("(extension in ")
        && let Some(close) = rest.find("):")
    {
        let extension = rest[..close].trim();
        let inner = rest[close + 2..].trim();
        if !extension.is_empty() {
            return (Some(extension.to_owned()), inner.to_owned());
        }
    }
    (None, module.to_owned())
}

/// The module of a retroactive extension prefix in demangled text
/// (`(extension in Foundation):...`), without the surrounding punctuation.
fn extension_in_text(text: &str) -> Option<String> {
    let rest = text.strip_prefix("(extension in ").or_else(|| {
        text.find(" of (extension in ")
            .map(|at| &text[at + " of (extension in ".len()..])
    })?;
    let close = rest.find("):")?;
    let module = rest[..close].trim();
    (!module.is_empty()
        && module
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    .then(|| module.to_owned())
}

/// Convert a name-layer [`SwiftSymbol`] into a [`SwiftCallName`].
fn convert_symbol_with_evidence(
    symbol: SwiftSymbol,
    flags: Option<&TextFlags>,
    raw: &str,
    demangled: Option<&str>,
    shown: &str,
    from_partial: bool,
    evidence_override: Option<String>,
) -> Option<SwiftCallName> {
    let (mut extension_module, module) = split_extension_module(&symbol.module);
    if extension_module.is_none() {
        extension_module = flags.and_then(|flags| flags.extension_module.clone());
    }
    if extension_module.is_none() {
        extension_module = demangled.and_then(extension_in_text);
    }
    let mut evidence = evidence_override.unwrap_or_else(|| match demangled {
        Some(text) => format!("raw Swift symbol `{shown}`: demangled to `{text}`"),
        None if from_partial => format!(
            "raw Swift symbol `{shown}`: name layer partially decoded it as `{}`",
            symbol.display
        ),
        None => format!(
            "raw Swift symbol `{shown}`: name layer decoded it as `{}`",
            symbol.display
        ),
    });
    if let Some(extension) = &extension_module {
        evidence.push_str(&format!("; extension in `{extension}`"));
    }
    // Metadata records the name layer recognises.
    match symbol.kind {
        SwiftNameKind::TypeMetadataAccessor => {
            let type_path = swift_names::metadata_accessor(raw)
                .map(|meta| meta.type_path)
                .or_else(|| symbol.result.clone())
                .filter(|path| !path.is_empty())?;
            let path = format!("{type_path}.self");
            return Some(SwiftCallName {
                receiver_kind: ReceiverKind::Static,
                path: path.clone(),
                call_display: path,
                evidence,
                module: type_path.split('.').next().unwrap_or("").to_owned(),
                extension_module: None,
                owner: Some(type_path),
                member: "self".to_owned(),
                labels: Vec::new(),
                kind: SwiftCallKind::TypeMetadataAccessor,
                is_static: true,
                is_thunk: false,
                demangled: demangled.map(str::to_owned),
            });
        }
        SwiftNameKind::TypeDescriptor if symbol.name == "typeMetadata" => {
            let type_path = symbol.result.clone().filter(|path| !path.is_empty())?;
            let path = format!("{type_path}.self");
            return Some(SwiftCallName {
                receiver_kind: ReceiverKind::Static,
                path: path.clone(),
                call_display: path,
                evidence,
                module: type_path.split('.').next().unwrap_or("").to_owned(),
                extension_module: None,
                owner: Some(type_path),
                member: "self".to_owned(),
                labels: Vec::new(),
                kind: SwiftCallKind::TypeMetadata,
                is_static: true,
                is_thunk: false,
                demangled: demangled.map(str::to_owned),
            });
        }
        SwiftNameKind::Function
        | SwiftNameKind::Accessor
        | SwiftNameKind::Initializer
        | SwiftNameKind::Deinitializer
        | SwiftNameKind::Closure
        | SwiftNameKind::Thunk => {}
        _ => return None,
    }
    let mut member = symbol.name.clone();
    let mut kind = match symbol.kind {
        SwiftNameKind::Accessor => SwiftCallKind::PropertyGetter,
        SwiftNameKind::Initializer => SwiftCallKind::Initializer,
        SwiftNameKind::Deinitializer => SwiftCallKind::Other,
        SwiftNameKind::Closure => SwiftCallKind::Function,
        SwiftNameKind::Thunk => SwiftCallKind::Thunk,
        _ => SwiftCallKind::Function,
    };
    let mut is_accessor = false;
    if symbol.kind == SwiftNameKind::Accessor {
        let (base, tag) = match member.rsplit_once('.') {
            Some((base, tag)) => (base.to_owned(), Some(tag.to_owned())),
            None => (member.clone(), None),
        };
        if let Some(tag) = &tag {
            if ACCESSOR_GETTER_TAGS.contains(&tag.as_str()) {
                kind = SwiftCallKind::PropertyGetter;
            } else if ACCESSOR_SETTER_TAGS.contains(&tag.as_str()) {
                kind = SwiftCallKind::PropertySetter;
            } else if ACCESSOR_MODIFY_TAGS.contains(&tag.as_str()) {
                kind = SwiftCallKind::PropertyModify;
            }
        }
        member = base;
        is_accessor = true;
    }
    // Tags the name layer appends for specialized/thunk entities
    // (`action.specialized`, `showPanel.methodDescriptor`,
    // `closure.forwarder`).
    let mut flagged_thunk = flags.is_some_and(|flags| flags.is_thunk);
    let mut flagged_descriptor = flags.is_some_and(|flags| flags.method_descriptor);
    for (suffix, descriptor) in [
        (".methodDescriptor", true),
        (".specialized", false),
        (".outlined", false),
        (".merged", false),
        (".forwarder", false),
    ] {
        if let Some(base) = member.strip_suffix(suffix) {
            member = base.to_owned();
            flagged_thunk = true;
            if descriptor {
                flagged_descriptor = true;
            }
            break;
        }
    }
    if member.is_empty()
        || member.len() > 200
        || member.contains(char::is_control)
        || (member.contains(char::is_whitespace) && !member.contains("infix"))
    {
        return None;
    }
    let initializer = symbol.kind == SwiftNameKind::Initializer || same_initializer(&member);
    if !is_accessor {
        if initializer {
            member = "init".to_owned();
            kind = SwiftCallKind::Initializer;
        } else if flagged_descriptor {
            kind = SwiftCallKind::MethodDescriptor;
        } else if flagged_thunk || symbol.kind == SwiftNameKind::Thunk {
            kind = SwiftCallKind::Thunk;
        } else if symbol.context.is_empty() {
            kind = SwiftCallKind::Function;
        } else {
            kind = SwiftCallKind::Method;
        }
    } else if flagged_descriptor {
        kind = SwiftCallKind::MethodDescriptor;
    }
    let owner = (!symbol.context.is_empty()).then(|| symbol.context.join("."));
    let is_static = flags.is_some_and(|flags| flags.is_static) || symbol.is_static || initializer;
    let path = match &owner {
        Some(owner) => format!("{owner}.{member}"),
        None => member.clone(),
    };
    let labels: Vec<String> = if is_accessor {
        Vec::new()
    } else {
        symbol
            .parameters
            .iter()
            .map(|parameter| parameter.label_text().to_owned())
            .collect()
    };
    let call_display = if is_accessor {
        path.clone()
    } else {
        format!("{path}({})", format_labels(&labels))
    };
    let receiver_kind = if owner.is_none() {
        ReceiverKind::StdlibFunction
    } else if is_static {
        ReceiverKind::Static
    } else {
        ReceiverKind::Instance
    };
    Some(SwiftCallName {
        receiver_kind,
        path,
        call_display,
        evidence,
        module,
        extension_module,
        owner,
        member,
        labels,
        kind,
        is_static,
        is_thunk: flagged_thunk || flagged_descriptor || symbol.kind == SwiftNameKind::Thunk,
        demangled: demangled.map(str::to_owned),
    })
}

/// The marker letter of a specialization thunk the demangler refused
/// (`thunk Tg is not decoded` -> `Tg`).
fn thunk_marker(reason: &str) -> Option<String> {
    let rest = reason.strip_prefix("thunk T")?;
    let ch = rest.chars().next()?;
    ch.is_ascii_alphabetic().then(|| format!("T{ch}"))
}

/// Find the complete callable prefix before a specialization/truncation
/// suffix the demangler did not decode. The suffix is never guessed: the
/// chosen prefix must demangle to exactly one callable entity and the
/// remaining bytes must be a valid mangling tail.
fn base_outside_partial(raw: &str, shown: &str, reason: &str) -> Option<SwiftCallName> {
    if let Some(marker) = thunk_marker(reason) {
        let mut search_end = raw.len();
        while let Some(position) = raw[..search_end].rfind(&marker) {
            if let Some(call) = scan_prefix(position, raw, shown, reason) {
                return Some(call);
            }
            if position == 0 {
                break;
            }
            search_end = position;
        }
    }
    if raw.len() >= 4 && raw.len() <= MAX_PREFIX_SCAN {
        scan_prefix(raw.len(), raw, shown, reason)
    } else {
        None
    }
}

/// Scan candidate prefix lengths from `limit` down to four, returning the
/// first prefix that demangles to one callable entity and leaves only
/// alphanumeric/underscore mangling tail bytes.
fn scan_prefix(limit: usize, raw: &str, shown: &str, reason: &str) -> Option<SwiftCallName> {
    let limit = limit.min(raw.len());
    let mut position = limit;
    while position > 4 {
        position -= 1;
        if !raw.is_char_boundary(position) {
            continue;
        }
        let tail = &raw[position..];
        if tail.is_empty()
            || tail.len() > 320
            || !tail
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            continue;
        }
        let prefix = &raw[..position];
        let Demangled::Full(text) = demangle_swift::demangle(prefix) else {
            continue;
        };
        let note = if reason.starts_with("thunk T") {
            format!(
                "complete callable prefix `{prefix}` before undecoded suffix `{tail}` (demangler: {reason})"
            )
        } else if shown.len() == 160 || raw.len() >= 160 {
            format!(
                "printed identifier reaches the 160-byte bound (truncated); complete callable prefix `{prefix}` before undecoded tail `{tail}`"
            )
        } else {
            format!(
                "complete callable prefix `{prefix}` before undecoded suffix `{tail}` (demangler: {reason})"
            )
        };
        if let Some(mut call) = call_from_demangled_text(&text, raw, shown, Some(&note)) {
            if reason.starts_with("thunk T") {
                call.is_thunk = true;
            }
            return Some(call);
        }
    }
    None
}
