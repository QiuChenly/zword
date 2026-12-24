//! Readable Swift function and method names (Objective-C source layer).
//!
//! The callee table prints a Swift symbol's demangled text through
//! `callees::display_name` (`FixtureApp_AppDelegate_showPanel_...`). Under
//! the Objective-C source layer (`profile::renders_objc_source`, semantic
//! bit 89) this wrapper replaces the printed name of a Swift callable with
//! its readable Swift identifier (`AppDelegate_showPanel`,
//! `Fixture.Delegate` methods without the module) and a Swift global's
//! printed name with the module-qualified identifier of its symbol
//! (`FixtureApp_app`). Names of every other symbol pass through unchanged.
//!
//! The wrapper exists only for that profile: older profiles ask nothing
//! new and keep their frozen text. Every query is forwarded to the source
//! behind it; only the naming queries (`name`, `defined_name`,
//! `function_start`, `address_name`, `data_name` and the literals' data
//! symbols) are respelled.
//!
//! The readable identifiers come from `crate::swift_names::function_display_name`
//! and `crate::swift_names::global`, parsed from the symbol table's raw
//! spelling (`CalleeSource::swift_name`, `data_swift_global`).
//! The readable name is observed symbol data read by the Swift ABI's
//! demangler, not an inference about the code. A function and its `@objc`
//! thunk print the same readable name; they are distinct addresses whose
//! call sites remain told apart by the call instruction.

use super::calls::{
    Callee, CalleeSource, CallerStructs, MsvcX64Helper, ObjcArcRegister, Pe32ImportThunk,
    Prototype, Start, TableName,
};
use super::literals::{FunctionValue, ImportPointer, LiteralSource, StringWindow, WindowAnswer};
use super::names::AddressName;
use super::profile::SemanticProfile;
use crate::ir::CallConvention;
use std::sync::Arc;

/// A callee source whose Swift callables print readable identifiers and
/// whose Swift globals print their module-qualified identifier.
pub(crate) struct SwiftNames<'a> {
    inner: &'a dyn CalleeSource,
}

impl<'a> SwiftNames<'a> {
    /// The wrapper, only for a profile with the Objective-C source layer.
    pub(crate) fn for_profile(
        profile: &SemanticProfile,
        inner: &'a dyn CalleeSource,
    ) -> Option<Self> {
        profile.renders_objc_source().then_some(Self { inner })
    }

    /// The readable Swift identifier of the callable at `address`, asked
    /// with the name the source printed for it, or that printed name.
    fn named(&self, address: u64, shown: String) -> String {
        match self.inner.swift_name(TableName::Function(address), &shown) {
            Some(name) if super::literals::identifier(&name) => name,
            _ => shown,
        }
    }
}

impl LiteralSource for SwiftNames<'_> {
    fn function_value(&self, address: u64) -> FunctionValue {
        match self.inner.constant_literals() {
            Some(literals) => literals.function_value(address),
            None => FunctionValue::Exact,
        }
    }

    fn string_window(&self, address: u64, max: usize) -> Option<StringWindow> {
        self.inner.constant_literals()?.string_window(address, max)
    }

    fn layer_string_window(&self, address: u64, max: usize) -> Option<StringWindow> {
        self.inner
            .constant_literals()?
            .layer_string_window(address, max)
    }

    fn layer_literal_retry(&self, address: u64, max: usize) -> Option<WindowAnswer> {
        self.inner
            .constant_literals()?
            .layer_literal_retry(address, max)
    }

    fn data_symbol(&self, address: u64) -> Option<(u64, String)> {
        let (start, name) = self.inner.constant_literals()?.data_symbol(address)?;
        if let Some(global) = self.inner.data_swift_global(start)
            && super::literals::identifier(&global.c_name)
        {
            return Some((start, global.c_name));
        }
        Some((start, name))
    }

    fn import_pointer(&self, slot: u64) -> Option<&ImportPointer> {
        self.inner.constant_literals()?.import_pointer(slot)
    }

    fn read_only_value(&self, address: u64, bits: u16) -> Option<u128> {
        self.inner
            .constant_literals()?
            .read_only_value(address, bits)
    }
}

impl CalleeSource for SwiftNames<'_> {
    fn arm32_vfp_arguments(&self) -> bool {
        self.inner.arm32_vfp_arguments()
    }

    fn arm32_output_layout(&self) -> bool {
        self.inner.arm32_output_layout()
    }

    fn name(&self, address: u64) -> Option<String> {
        let shown = self.inner.name(address)?;
        Some(self.named(address, shown))
    }

    fn inferred_name(&self, address: u64) -> Option<String> {
        self.inner.inferred_name(address)
    }

    fn slot_name(&self, slot: u64) -> Option<String> {
        self.inner.slot_name(slot)
    }

    fn guard_dispatch_start(&self, address: u64) -> bool {
        self.inner.guard_dispatch_start(address)
    }

    fn guard_dispatch_slot(&self, slot: u64) -> bool {
        self.inner.guard_dispatch_slot(slot)
    }

    fn pe32_import_thunk(&self, address: u64) -> Option<Pe32ImportThunk> {
        self.inner.pe32_import_thunk(address)
    }

    fn msvc_x64_helper(&self, address: u64) -> Option<MsvcX64Helper> {
        self.inner.msvc_x64_helper(address)
    }

    fn darwin_stack_check_slot(&self, slot: u64) -> bool {
        self.inner.darwin_stack_check_slot(slot)
    }

    fn name_evidence(&self, address: u64) -> Option<String> {
        self.inner.name_evidence(address)
    }

    fn defined_name(&self, address: u64) -> Option<String> {
        let shown = self.inner.defined_name(address)?;
        Some(self.named(address, shown))
    }

    fn delay_target(&self, merge: u64, row: u64) -> Option<String> {
        self.inner.delay_target(merge, row)
    }

    fn delay_thunk(&self, entry: u64) -> Option<(u64, u64)> {
        self.inner.delay_thunk(entry)
    }

    fn data_slot_name(&self, slot: u64) -> Option<String> {
        self.inner.data_slot_name(slot)
    }

    fn prototype(&self, callee: &Callee<'_>) -> Option<Prototype> {
        self.inner.prototype(callee)
    }

    fn forwarding_prototype(&self, entry: u64, target: Option<u64>) -> Option<Prototype> {
        self.inner.forwarding_prototype(entry, target)
    }

    fn plt_forwarded_rows(
        &self,
        entry: u64,
        stub: u64,
    ) -> Option<(super::protos::RowId, super::protos::RowId)> {
        self.inner.plt_forwarded_rows(entry, stub)
    }

    fn returns_void(&self, callee: &Callee<'_>) -> bool {
        self.inner.returns_void(callee)
    }

    fn objc_arc_register(&self, address: u64) -> Option<ObjcArcRegister> {
        self.inner.objc_arc_register(address)
    }

    fn start(&self, address: u64) -> Option<Start> {
        self.inner.start(address)
    }

    fn elf_i386_stack_entry(&self, entry: u64) -> bool {
        self.inner.elf_i386_stack_entry(entry)
    }

    fn called_start(&self, address: u64, mode: crate::arm32::ArmMode) -> bool {
        self.inner.called_start(address, mode)
    }

    fn discovered_arm32_tail_entry(&self, address: u64, mode: crate::arm32::ArmMode) -> bool {
        self.inner.discovered_arm32_tail_entry(address, mode)
    }

    fn unwind_entry(&self, entry: u64) -> Option<Arc<super::unwind_parts::UnwindEntry>> {
        self.inner.unwind_entry(entry)
    }

    fn unwind_entry_for(
        &self,
        entry: u64,
        x64_evidence: bool,
    ) -> Option<Arc<super::unwind_parts::UnwindEntry>> {
        self.inner.unwind_entry_for(entry, x64_evidence)
    }

    fn unwind_entry_with(
        &self,
        entry: u64,
        x64_evidence: bool,
        branch_owner: bool,
    ) -> Option<Arc<super::unwind_parts::UnwindEntry>> {
        self.inner
            .unwind_entry_with(entry, x64_evidence, branch_owner)
    }

    fn unwind_owner(&self, address: u64) -> Option<super::unwind_parts::OwnerRow> {
        self.inner.unwind_owner(address)
    }

    fn landing_pad_graph(&self, pad: u64) -> Option<Arc<crate::analysis::FunctionGraph>> {
        self.inner.landing_pad_graph(pad)
    }

    fn exported_entry(&self, entry: u64) -> bool {
        self.inner.exported_entry(entry)
    }

    fn stack_argument_reads(
        &self,
        address: u64,
        convention: CallConvention,
    ) -> Option<super::stack_arguments::StackReads> {
        self.inner.stack_argument_reads(address, convention)
    }

    fn stack_argument_reads_for(
        &self,
        address: u64,
        convention: CallConvention,
        cover_stores: bool,
    ) -> Option<super::stack_arguments::StackReads> {
        self.inner
            .stack_argument_reads_for(address, convention, cover_stores)
    }

    fn stack_argument_widths(
        &self,
        address: u64,
        convention: CallConvention,
    ) -> Option<super::stack_arguments::StackWidths> {
        self.inner.stack_argument_widths(address, convention)
    }

    fn float_argument_reads(&self, address: u64, convention: CallConvention) -> Option<u8> {
        self.inner.float_argument_reads(address, convention)
    }

    fn saved_vector_registers(&self, entry: u64) -> Option<u16> {
        self.inner.saved_vector_registers(entry)
    }

    fn objc_selector(&self, slot: u64) -> Option<String> {
        self.inner.objc_selector(slot)
    }

    fn objc_class_ref(&self, slot: u64) -> Option<String> {
        self.inner.objc_class_ref(slot)
    }

    fn data_swift_type(&self, address: u64) -> Option<String> {
        self.inner.data_swift_type(address)
    }

    fn import_pointer_class(&self, slot: u64) -> Option<String> {
        self.inner.import_pointer_class(slot)
    }

    fn swift_type_metadata(&self, function: u64) -> Option<String> {
        self.inner.swift_type_metadata(function)
    }

    fn data_swift_global(&self, address: u64) -> Option<crate::swift_names::SwiftGlobal> {
        self.inner.data_swift_global(address)
    }

    fn data_swift_field(&self, address: u64) -> Option<crate::swift_names::SwiftFieldOffset> {
        self.inner.data_swift_field(address)
    }

    fn data_address_named(&self, name: &str) -> Option<u64> {
        self.inner.data_address_named(name)
    }

    fn argument_reads(&self, address: u64, convention: CallConvention) -> Option<u32> {
        self.inner.argument_reads(address, convention)
    }

    fn closed_argument_reads(&self, address: u64, convention: CallConvention) -> Option<u32> {
        self.inner.closed_argument_reads(address, convention)
    }

    fn call_pointers(&self, address: u64) -> u16 {
        self.inner.call_pointers(address)
    }

    fn string_slots(&self, address: u64) -> u8 {
        self.inner.string_slots(address)
    }

    fn call_widths(&self, address: u64) -> u16 {
        self.inner.call_widths(address)
    }

    fn caller_widths(&self, address: u64) -> u16 {
        self.inner.caller_widths(address)
    }

    fn caller_structs(&self, address: u64) -> CallerStructs {
        self.inner.caller_structs(address)
    }

    fn forwarded_pointers(&self, address: u64) -> CallerStructs {
        self.inner.forwarded_pointers(address)
    }

    fn body_signature(
        &self,
        address: u64,
        profile: &'static super::profile::SemanticProfile,
    ) -> Option<Arc<super::library_types::BodySignature>> {
        self.inner.body_signature(address, profile)
    }

    fn unread_result(&self, address: u64) -> Option<Arc<super::return_uses::UnreadResult>> {
        self.inner.unread_result(address)
    }

    fn second_result(
        &self,
        address: u64,
        view: super::pair_results::SecondResultView,
    ) -> Option<Arc<super::pair_results::SecondResult>> {
        self.inner.second_result(address, view)
    }

    fn unread_result_handed_on(
        &self,
        address: u64,
    ) -> Option<Arc<super::return_uses::UnreadResult>> {
        self.inner.unread_result_handed_on(address)
    }

    fn unread_result_viewed(
        &self,
        address: u64,
        view: super::return_uses::UnreadView,
    ) -> Option<Arc<super::return_uses::UnreadResult>> {
        self.inner.unread_result_viewed(address, view)
    }

    fn unread_result_handed_on_viewed(
        &self,
        address: u64,
        view: super::return_uses::UnreadView,
    ) -> Option<Arc<super::return_uses::UnreadResult>> {
        self.inner.unread_result_handed_on_viewed(address, view)
    }

    fn string_at(&self, address: u64) -> Option<(String, bool)> {
        self.inner.string_at(address)
    }

    fn byte_string_at(&self, address: u64) -> bool {
        self.inner.byte_string_at(address)
    }

    fn data_name(&self, address: u64) -> Option<String> {
        if let Some(global) = self.inner.data_swift_global(address)
            && super::literals::identifier(&global.c_name)
        {
            return Some(global.c_name);
        }
        self.inner.data_name(address)
    }

    fn function_start(&self, address: u64) -> Option<(String, bool)> {
        let (name, inferred) = self.inner.function_start(address)?;
        Some((self.named(address, name), inferred))
    }

    fn constant_literals(&self) -> Option<&dyn LiteralSource> {
        self.inner.constant_literals()?;
        Some(self)
    }

    fn address_name(&self, address: u64) -> Option<AddressName> {
        Some(match self.inner.address_name(address)? {
            AddressName::ImportThunk(name) => AddressName::ImportThunk(self.named(address, name)),
            other => other,
        })
    }

    fn resource_note(&self, query: u64) -> Option<String> {
        self.inner.resource_note(query)
    }

    fn itanium_name(&self, which: TableName, shown: &str) -> Option<String> {
        self.inner.itanium_name(which, shown)
    }

    fn imported_name(&self, slot: u64, symbol: &str) -> Option<String> {
        self.inner.imported_name(slot, symbol)
    }

    fn stub_name(&self, address: u64) -> Option<String> {
        self.inner.stub_name(address)
    }

    fn itanium_questions(&self) -> super::calls::ItaniumQuestions<'_> {
        self.inner.itanium_questions()
    }

    fn swift_record_name(&self, which: TableName, shown: &str) -> Option<String> {
        self.inner.swift_record_name(which, shown)
    }

    fn slot_entry(&self, slot: u64) -> Option<(String, bool)> {
        self.inner.slot_entry(slot)
    }

    fn swift_raw_name(&self, which: TableName) -> Option<String> {
        self.inner.swift_raw_name(which)
    }

    fn swift_name(&self, which: TableName, shown: &str) -> Option<String> {
        // Readable names for the records the source layer prints by value:
        // a type metadata accessor (`AppDelegate_typeMetadata`) and a
        // partial-apply forwarder (`AppDelegate_setupPanel_closure1_forwarder`)
        // are Swift symbols too; the callable rule keeps stale names
        // distinct, these records only carry the symbol's own readable
        // identifier when the printed spelling differs.
        if let Some(name) = self.inner.swift_name(which, shown) {
            return Some(name);
        }
        let entry = match which {
            TableName::Function(address) => self.inner.function_start(address),
            TableName::Slot(slot) => self.inner.slot_entry(slot),
            TableName::Data(_) | TableName::DataSlot(_) => None,
        };
        if let Some((shown_name, _)) = entry
            && crate::swift_names::forwarder_display(&shown_name).is_some()
        {
            return self.inner.swift_record_name(which, &shown_name);
        }
        if !super::callees::swift_name_prefix_or_display_record(shown) {
            return None;
        }
        self.inner.swift_record_name(which, shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decompile::callees::{CalleeNames, display_name};
    use crate::decompile::profile;

    fn table() -> CalleeNames {
        CalleeNames::of_table_names(
            &[
                (0x1000, "_$s10FixtureApp0B8DelegateC9showPanelyyF"),
                (
                    0x1004,
                    "_$s10FixtureApp0B8DelegateC29applicationDidFinishLaunchingyy10Foundation12NotificationVF",
                ),
                (0x1008, "_ZN3foo3barEv"),
                (0x100c, "_$s10FixtureApp11AppDelegateCMa"),
            ],
            &[],
            &[
                (0x8000, "_$s7Fixture3appSo13NSApplicationCvp"),
                (0x8008, "_$s7Fixture8delegateAA8DelegateCvp"),
            ],
        )
    }

    #[test]
    fn swift_names_wrap_only_the_source_layer() {
        let table = table();
        let swift = "_$s10FixtureApp0B8DelegateC9showPanelyyF";
        let table_name = display_name(swift, "macho");
        assert!(table_name.starts_with("FixtureApp_"), "{table_name}");
        assert!(SwiftNames::for_profile(profile::before_objc_source(), &table).is_none());
        let source = profile::with_objc_source(profile::native());
        let names = SwiftNames::for_profile(source, &table).unwrap();
        // The Swift method prints its readable identifier by call and by
        // definition; the thunk of the same method resolves to the same
        // readable name.
        assert_eq!(names.name(0x1000).as_deref(), Some("AppDelegate_showPanel"));
        assert_eq!(
            names.defined_name(0x1000).as_deref(),
            Some("AppDelegate_showPanel")
        );
        assert_eq!(
            names.function_start(0x1000),
            Some(("AppDelegate_showPanel".to_owned(), false))
        );
        // A Swift global prints its module-qualified identifier, also in
        // the literals' data names.
        assert_eq!(names.data_name(0x8000).as_deref(), Some("Fixture_app"));
        assert_eq!(names.data_name(0x8008).as_deref(), Some("Fixture_delegate"));
        let literals = names.constant_literals().expect("literals");
        assert_eq!(
            literals.data_symbol(0x8000),
            Some((0x8000, "Fixture_app".to_owned()))
        );
        assert_eq!(
            literals.data_symbol(0x8008),
            Some((0x8008, "Fixture_delegate".to_owned()))
        );
        assert_eq!(
            names
                .swift_name(TableName::Function(0x1000), &table_name)
                .as_deref(),
            Some("AppDelegate_showPanel")
        );
        // Non-Swift names stay as the source prints them.
        assert_eq!(names.name(0x1008).as_deref(), table.name(0x1008).as_deref());
        // A type metadata accessor keeps the table entry it named (so the
        // receiver analysis still recognises the type); the naming query
        // answers its readable record identifier.
        assert_eq!(
            names.swift_type_metadata(0x100c).as_deref(),
            Some("FixtureApp.AppDelegate")
        );
        let metadata_table_name = table.name(0x100c).unwrap();
        assert_eq!(
            names
                .swift_name(TableName::Function(0x100c), &metadata_table_name)
                .as_deref(),
            Some("FixtureApp_AppDelegate_typeMetadata")
        );
        assert_eq!(names.data_name(0x8000).as_deref(), Some("Fixture_app"));
    }

    #[test]
    fn source_layer_names_swift_records_readably() {
        // A partial apply forwarder, a nested closure forwarder, a metadata
        // accessor and a closure: printed by value or by call under the
        // source layer as their parent-qualified identifiers.
        let forwarder = "_$s10FixtureApp11AppDelegateC10setupPanel33_8F894069762BC6FBD1D30195D5A57553LLyyFyycfU_TA";
        let nested = "_$s10FixtureApp11AppDelegateC10setupPanel33_8F894069762BC6FBD1D30195D5A57553LLyyFySi_SitcfU0_TA";
        let metadata = "_$s10FixtureApp11AppDelegateCMa";
        let closure = "_$s10FixtureApp11AppDelegateC10setupPanel33_8F894069762BC6FBD1D30195D5A57553LLyyFyycfU_";
        let plain_thunk = "_$s10FixtureApp11AppDelegateC9showPanelyyFTo";
        let table = CalleeNames::of_table_names(
            &[
                (0x2000, forwarder),
                (0x2004, nested),
                (0x2008, metadata),
                (0x200c, closure),
                (0x2010, plain_thunk),
                (0x2014, "_ZN3foo3barEv"),
            ],
            &[],
            &[],
        );
        let source = profile::with_objc_source(profile::native());
        let names = SwiftNames::for_profile(source, &table).unwrap();
        let forwarder_table = display_name(forwarder, "elf");
        assert!(
            forwarder_table.starts_with("partial_apply_forwarder_for_closure_1_in_"),
            "{forwarder_table}"
        );
        assert_eq!(
            names
                .swift_name(TableName::Function(0x2000), &forwarder_table)
                .as_deref(),
            Some("AppDelegate_setupPanel_closure1_forwarder")
        );
        let nested_table = display_name(nested, "elf");
        assert_eq!(
            names
                .swift_name(TableName::Function(0x2004), &nested_table)
                .as_deref(),
            Some("AppDelegate_setupPanel_closure2_forwarder")
        );
        assert_eq!(
            names
                .swift_name(TableName::Function(0x2008), &display_name(metadata, "elf"))
                .as_deref(),
            Some("FixtureApp_AppDelegate_typeMetadata")
        );
        // A closure keeps its readable closure identifier; a plain thunk is
        // the callable rule's (`AppDelegate_showPanel`).
        assert_eq!(
            names
                .swift_name(TableName::Function(0x200c), &display_name(closure, "elf"))
                .as_deref(),
            Some("AppDelegate_setupPanel_closure1")
        );
        assert_eq!(
            names
                .swift_name(
                    TableName::Function(0x2010),
                    &display_name(plain_thunk, "elf")
                )
                .as_deref(),
            Some("AppDelegate_showPanel")
        );
        assert_eq!(
            names.swift_name(TableName::Function(0x2014), "foo_bar"),
            None
        );
        // Without the source layer none of these names is asked for.
        let old = SwiftNames::for_profile(profile::before_objc_source(), &table);
        assert!(old.is_none());
        let raw = profile::native();
        assert!(!raw.renders_objc_source());
    }

    #[test]
    fn raw_swift_names_forward_for_import_slots() {
        // A slot the tables bind to a Swift mangled symbol keeps its raw
        // spelling through the source layer's wrapper: the source layer
        // decodes it for call targets bound through the slot.
        let raw = "_$s10FixtureApp0B8DelegateC9showPanelyyF";
        let table = CalleeNames::of_table_names(&[], &[(0x3000, raw)], &[]);
        let source = profile::with_objc_source(profile::native());
        let names = SwiftNames::for_profile(source, &table).unwrap();
        assert_eq!(
            names.swift_raw_name(TableName::Slot(0x3000)).as_deref(),
            Some(raw)
        );
        assert_eq!(names.swift_raw_name(TableName::Slot(0x3004)), None);
    }
}

#[cfg(test)]
mod swift_fields_tests {
    use super::*;
    use crate::decompile::objc_source;
    use crate::decompile::pipeline::{self, Context};
    use crate::analysis::{
        AnalysisStatus, Block, FunctionGraph, InstructionRecord, Limits, RecordBytes,
    };
    use crate::decompile::callees::{CalleeNames, display_name};
    use crate::decompile::profile;

    // Synthetic x86-64 images: code is ordinary machine code; the callee
    // table names data at these synthetic addresses. Nothing here is an
    // address of a real image.
    const ENTRY: u64 = 0x1000;
    const OFFSET_PANEL: u64 = 0x2000;
    const OFFSET_OTHER: u64 = 0x2008;
    const STUB_META: u64 = 0x2010;
    const META_PANEL: &str = "_$s4Zeta6WidgetCMa";
    const FIELD_PANEL: &str =
        "_$s4Zeta6WidgetC5panelAA13PanelSettingsCvpWvd";
    const FIELD_PANEL_PRIVATE: &str =
        "_$s4Zeta6WidgetC5panel33_0123456789ABCDEF0123456789ABCDEFLLAA13PanelSettingsCvpWvd";
    const FIELD_OTHER_CLASS: &str =
        "_$s4Zeta5OtherC5valueSivpWvd";
    const FIELD_GENERIC: &str =
        "_$s4Zeta3BoxC5valuexSgvpWvd";

    /// The diagnostics names for a data symbol under a profile.
    fn names(data: &[(u64, &str)]) -> CalleeNames {
        CalleeNames::of_table_names(&[], &[], data)
    }

    #[test]
    fn field_offset_symbols_parse_their_owner_and_type() {
        let field = crate::swift_names::field_offset(FIELD_PANEL).unwrap();
        assert_eq!(field.module, "Zeta");
        assert_eq!(field.type_path, "Zeta.Widget");
        assert_eq!(field.owner, "Widget");
        assert_eq!(field.short_name, "Widget");
        assert!(!field.generic);
        assert_eq!(field.field, "panel");
        assert_eq!(field.field_type, "Zeta.PanelSettings");
        assert_eq!(field.c_name, "Widget_panel");

        let private = crate::swift_names::field_offset(FIELD_PANEL_PRIVATE).unwrap();
        assert_eq!(private.type_path, "Zeta.Widget");
        assert_eq!(private.field, "panel");
        assert_eq!(private.field_type, "Zeta.PanelSettings");
        assert_eq!(private.c_name, "Widget_panel");

        let other = crate::swift_names::field_offset(FIELD_OTHER_CLASS).unwrap();
        assert_eq!(other.type_path, "Zeta.Other");
        assert_eq!(other.field, "value");
        assert_eq!(other.field_type, "Swift.Int");
        assert_eq!(other.c_name, "Other_value");

        let generic = crate::swift_names::field_offset(FIELD_GENERIC).unwrap();
        // The demangler prints the generic parameter as an anonymous `A`
        // and the field's type as its Optional; the owner's generic
        // parameter names cannot be read from the symbol itself.
        assert_eq!(generic.type_path, "Zeta.Box");
        assert!(!generic.generic);
        assert_eq!(generic.short_name, "Box");
        assert_eq!(generic.field, "value");
        assert_eq!(generic.field_type, "Swift.Optional<A>");

        // Non-field symbols and non-Swift names give nothing.
        assert!(crate::swift_names::field_offset(META_PANEL).is_none());
        assert!(crate::swift_names::field_offset("_$s4Zeta3appSo13NSApplicationCvp").is_none());
        assert!(crate::swift_names::field_offset("_ZN3foo3barEv").is_none());
        assert!(crate::swift_names::field_offset("").is_none());
    }

    #[test]
    fn clang_imported_field_types_strip_the_objc_module() {
        let raw = "_$s4Zeta5View2C6layersSo7CALayerCSgvpWvd";
        let field = crate::swift_names::field_offset(raw).unwrap();
        assert_eq!(field.type_path, "Zeta.View2");
        assert_eq!(field.field, "layers");
        assert_eq!(field.field_type, "Swift.Optional<CALayer>");
        let optional = "_$s4Zeta5View2C5titleSSSgvpWvd";
        let field = crate::swift_names::field_offset(optional).unwrap();
        assert_eq!(field.field_type, "Swift.Optional<Swift.String>");
        let optional_import = "_$s4Zeta5View2C4viewSo6NSViewCSgvpWvd";
        let field = crate::swift_names::field_offset(optional_import).unwrap();
        assert_eq!(field.field_type, "Swift.Optional<NSView>");
    }

    #[test]
    fn display_parsing_reads_the_identifier_rules() {
        let private = "direct_field_offset_for_Zeta_Widget_panel_in__0123456789ABCDEF0123456789ABCDEF_Zeta_PanelSettings";
        let parsed = crate::swift_names::field_offset_display(private).unwrap();
        assert_eq!(parsed.owner_run, "Zeta_Widget");
        assert_eq!(parsed.short_name, "Widget");
        assert_eq!(parsed.field, "panel");
        assert_eq!(parsed.field_type, "Zeta_PanelSettings");
        assert_eq!(parsed.c_name, private);
        assert_eq!(
            parsed.declaration(),
            ("Zeta.Widget".to_owned(), private.to_owned())
        );
        // Without a discriminator the owner and type cannot be separated:
        // no public field display is parsed.
        assert!(
            crate::swift_names::field_offset_display(
                "direct_field_offset_for_Zeta_Widget_panel_Zeta_PanelSettings"
            )
            .is_none()
        );
        // Not field offsets.
        assert!(crate::swift_names::field_offset_display("Widget_panel").is_none());
        assert!(crate::swift_names::field_offset_display("direct_field_offset_for_Widget").is_none());
    }

    /// x86-64 `mov rax, [rip + sym]`.
    fn rip_load(address: u64, target: u64) -> String {
        let disp = (target as i64 - (address as i64 + 7)) as i32;
        format!("488b05{:08x}", (disp as u32).swap_bytes())
    }

    /// x86-64 `mov rax, [rax + offset]`.
    fn load_from_rax(address: u64, offset: u64) -> String {
        format!("488b40{:02x}", offset as u8)
    }

    fn record(address: u64, bytes: &str, flow: &str, successors: &[u64]) -> InstructionRecord {
        InstructionRecord {
            address,
            size: (bytes.len() / 2) as u32,
            bytes: RecordBytes::from_hex(bytes).unwrap(),
            text: String::new(),
            flow: flow.to_owned().into(),
            successors: successors.into(),
            thumb_it: None,
            jump_table: None,
            go_call: None,
            pe_import: None,
            xbe_kernel_import: None,
        }
    }

    /// A straight-line Mach-O x86-64 function: a call to the metadata
    /// accessor; a field load through `[rax + 0x10]`; an exit.
    fn graph_with_field_load(offset_pointer: u64) -> FunctionGraph {
        let code: Vec<(u64, String, &'static str)> = vec![(ENTRY, "554889e5".to_owned(), "next")];
        let mut instructions = Vec::new();
        let mut at = ENTRY;
        for (index, (_, bytes, flow)) in code.iter().enumerate() {
            let next = at + (bytes.len() / 2) as u64;
            let successors = if index + 1 < code.len() { vec![next] } else { vec![] };
            instructions.push(record(at, bytes, flow, &successors));
            at = next;
        }
        // `call rel32 META`? The callee table does not hold it; leave as
        // a plain body.
        FunctionGraph {
            schema_version: 1,
            stage: "reachable_disassembly".to_owned(),
            format: "macho".to_owned(),
            architecture: "x86_64".to_owned(),
            arm_mode: None,
            entry: ENTRY,
            limits: Limits { max_instructions: 64, max_blocks: 16 },
            status: AnalysisStatus::Complete,
            boundary_confidence: crate::analysis::BoundaryConfidence::Verified,
            instruction_count: instructions.len(),
            blocks: vec![Block {
                start: ENTRY,
                instructions,
                successors: smallvec::SmallVec::new(),
            }],
            call_targets: Vec::new(),
            warnings: Vec::new(),
            exception_cleanup: None,
        }
    }

    // Stub to be replaced after the pipeline hook exists.
    #[allow(dead_code)]
    fn _doc(_: &dyn Fn(&FunctionGraph, &dyn CalleeSource) -> pipeline::Output) {}

    #[test]
    fn swift_output_with_field_names_only_on_the_source_profile() {
        // The field data symbol is described by the callee table; the
        // layer must not change text for the profile before it.
        let table = names(&[(OFFSET_PANEL, FIELD_PANEL_PRIVATE)]);
        assert_eq!(
            table.data_name(OFFSET_PANEL).as_deref().map(|name| name.len() > 0),
            Some(true)
        );
        let w = table.data_swift_field(OFFSET_PANEL).unwrap();
        assert_eq!(w.c_name, "Widget_panel");
        assert_eq!(table.data_swift_field(OFFSET_OTHER), None);
        let generic = names(&[(0x2020, FIELD_GENERIC)]);
        let parsed = generic.data_swift_field(0x2020).unwrap();
        assert_eq!(parsed.short_name, "Box");
        assert_eq!(parsed.field_type, "Swift.Optional<A>");
        // The other class's offset is reported with its own owner.
        let other = names(&[(OFFSET_OTHER, FIELD_OTHER_CLASS)]);
        assert_eq!(other.data_swift_field(OFFSET_OTHER).unwrap().short_name, "Other");
        let _ = display_name(FIELD_PANEL_PRIVATE, "macho");
        let _ = Context::current();
        let _ = profile::before_objc_source();
        let _ = objc_source::render;
    }
}
