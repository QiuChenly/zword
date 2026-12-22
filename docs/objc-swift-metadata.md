# Objective-C and Swift metadata

zword reads the Objective-C runtime metadata and the Swift reflection metadata of 64-bit Mach-O images (arm64, arm64e, x86-64) as observed data, names functions from it, prints Objective-C message sends with their selectors, and answers agents through one bounded query.

## Modules

| Module | Role |
| --- | --- |
| `src/macho_meta.rs` | Load commands, sections, a bounded copy of the metadata sections, and the `PointerSource` trait through which every stored pointer is read |
| `src/objc.rs`, `src/objc_types.rs` | objc4 layouts: `class_t`, `class_ro_t`, metaclasses, `method_list_t` (absolute and relative), `ivar_list_t`, `property_list_t`, `protocol_t`, `category_t`, selector / class / super references, `__objc_imageinfo`, `__objc_stubs`; type encodings decoded to C-like text |
| `src/swift.rs` | `__swift5_types` (class, struct, enum descriptors with fields, superclass, vtable, override table), `__swift5_fieldmd`, `__swift5_protos`, `__swift5_proto`, `__swift5_assocty`, `__swift5_builtin`, `__swift5_capture`, `__swift5_typeref`, `__swift5_reflstr`, `__swift5_mpenum`, `__swift5_acfuncs`, `__swift5_entry` |
| `src/demangle_swift.rs` | Swift symbol and reflection type-name demangler (`$s`, `_$s`, `$S`, `_$S`, `_T0`) |
| `src/macho_meta_query.rs` | Reading an opened image, and the answers of the `metadata` query |

## Observed and inferred

Observed: section contents, names, selectors, type encodings, method / ivar / property / protocol tables, class and super references, ivar offsets, Swift descriptors, field records and mangled names. Inferred: that a method IMP or a Swift access function starts a function (the start is the runtime's contract, the extent comes from discovery), and which code sends a selector (from the reference index).

Every record carries `complete`, `partial`, `failed` or `unsupported` and a bounded list of problems. A whole answer is `partial` when any record is.

## Bounds

The parser copies up to 192 MiB in total, only for images with an `__objc_*` or `__swift5_*` section. Each section has a 32 MiB limit. If `__swift5_types` is present, the parser can also read up to 64 MiB of `__TEXT,__const` to resolve Swift names. It processes these larger sections last, within the same total budget. Lists: 65,536 entries per method / ivar / property / field list, 262,144 classes, categories, protocols or Swift records per section, 2,000,000 methods in all. Superclass chains: 64 links with a visited set. Swift parent chains: 32 links. Demangling: 4,096-byte names, 16,384 nodes, print depth 96. Every read is a slice of a copied section, so a hostile offset can only miss.

## Names

Method IMPs are named `-[Class selector]`, `+[Class selector]` and `-[Class(Category) selector]`; `__objc_stubs` entries are named `objc_msgSend$selector`. A symbol table name at the same address wins. Metadata cannot name a category whose methods the compiler merged into the class's own list. In the function index these names carry the evidence `objc_metadata`. Swift type metadata access functions (`type metadata accessor for Module.Type`) and the `__swift5_entry` function (`main`) are named the same way where no symbol names them, with the evidence `swift_metadata`. A relative method list's name offset is read only when it points into `__objc_selrefs` (objc4 off the shared cache); a list flagged with shared-cache selector offsets (`0x40000000`) is reported as a problem, not read. Swift symbols are demangled wherever symbol names are shown (`symbols::demangle`); a name with a production the demangler does not cover keeps its raw form.

From sweep v136, the discovery of a Mach-O arm64 sweep starts a function at each of these addresses, as the function index does: a method implementation or metadata access function that no decoded call, symbol or `LC_FUNCTION_STARTS` entry reaches is still a sweep candidate, with the evidence `macho_objc_metadata` or `macho_swift_metadata`. Plans made before v136 keep their candidates and sweep ids. The discovery the function index and the code index are built from does not seed these starts (the function index adds them from its own read of the metadata), so those indexes are unchanged.

From sweep v143, that discovery also starts a function at each function-entry row of the compact unwind index (`__TEXT,__unwind_info`), with the evidence `unwind_table`. Each row starts a function, whether or not anything calls it directly, but not every function has a row of its own: ld64 merges neighbouring functions with the same encoding and no LSDA into one row, so a stripped image's rows can start only a part of its functions. The rows are read from the index and its second-level pages; a row whose LSDA descriptor cannot be matched still starts a function. Plans made under v136 keep their candidates and sweep ids.

From sweep v148 (v149 for arm64e.x1 inputs), the index is read as libunwind reads it. A linker writes one row for each symbol of a function, so an alias has a row at the same function offset as the function it names: macOS 27's dyld has nine such runs (`_memcmp`, `_bcmp` and `__platform_memcmp` share 0x4570) and xpcproxy one. Every profile before v148 took a repeated offset for a malformed index and refused the whole index: no function had cleanup metadata, so every function of the image was partial ("invalid compact-unwind function ordering or personality index"), and discovery had neither the index's starts nor the inline-data screen, which needs them. v148 reads a run as its last row, as libunwind's lookup does (`UnwindCursor::getInfoFromCompactEncodingSection` takes the last row whose offset is at most the address), and that row owns the LSDA. Offsets that decrease, rows outside their first-level range, unaligned offsets and personality indexes past the array are still refused, each with its own reason. Plans made under v117 and v147 keep their candidates, graphs and sweep ids. Arm64 and arm64e fileset and non-sparse dyld views keep v117. New arm64e.x1 fileset and dyld views, including sparse x1 views, use v147. Neither profile reads the index.

## Message sends

See "Objective-C message sends" in `docs/pseudocode-semantics.md`.

## The `metadata` query

`zword metadata <path-or-id> --kind K [--name N] [--filter F] [--offset O --limit L] [--methods M]` and the MCP tool `metadata` return one answer per call.

| kind | answer |
| --- | --- |
| `summary` | counts of classes, categories, protocols, selector / class / super references, stubs, Swift records; declared list sizes; image info |
| `classes` | paged rows with class names, addresses, counts and observed method samples, `filter` by substring |
| `categories`, `protocols`, `selectors` | paged rows, `filter` by substring |
| `class` | one class: methods (name, IMP, types, signature; category methods included), ivars with offsets, properties, protocols, superclass chain with a cycle flag |
| `protocol` | one named Objective-C protocol: paged required and optional methods with base types and observed `extended_types`, including block reply argument types when present |
| `imp` | the IMP of `-[Class sel]`, `+[Class sel]` or `-[Class(Category) sel]` |
| `senders` | the selector's selector references and stubs, the classes implementing it, and the references to those slots and stubs from the reference index |
| `swift_types`, `swift_protocols`, `swift_conformances` | paged rows |
| `swift_type` | one Swift type: fields with demangled types, superclass, vtable, overrides, conformances |
| `demangle` | one Swift symbol, `demangled`, `partially_demangled` or `not_swift` |

Class lists show up to three methods per class by default, with instance methods before class methods. Set `methods` to any value from 0 to 32. Zero restores the compact rows with method counts. Larger samples may reduce the number of classes on the page. Each sampled method has a selector and its implementation address when available. A selector longer than 256 bytes is marked `selector_truncated`. For the complete selector or type encoding, request `kind: "class"` by name. When available, `methods_next_offset` continues in that query through the class's remaining methods and category methods.

Lists inside one answer row (ivars, properties, protocols, selectors of a protocol, Swift fields, vtables, overrides) are cut to 256 rows. `truncated` gives each cut list's full length.

For a protocol method with an Objective-C block argument, `types` can contain only `@?`. The `protocol` detail query also reports `extended_types` when `protocol_t::extendedMethodTypes` supplies it. This raw encoding preserves the block signature; it is observed metadata, not a guessed function prototype. Zword reports a partial protocol record if that array is present but cannot be read or aligned with the method lists.

Parsed metadata is kept per process (four images); it is not persisted in the store: reading it takes one pass over the metadata sections.

## Swift and Objective-C project trees

```sh
zword swift-project ./AppBinary --image x86_64 --output ./Recovered
zword swift-project ./ThinBinary --filter Catalog --method-limit 0 --output ./CatalogOnly
zword swift-project ./Mixed --filter Presenter --method 'decorate:' --output ./OneMethod
zword swift-project ./Pure --filter Board --method method_13 --output ./OneSwiftSlot
```

Choose an executable inside the app bundle. Use `--image` only for a universal input. The output directory must be new and its parent must exist. The CLI creates a linked `README.md`, a machine-readable `index.json`, Swift fragments under `Sources/<module>/<context>/`, and Objective-C declarations under `Headers/`. Filenames are sanitized and disambiguated. The index preserves the original names and descriptor addresses. If a command fails midway, the new directory can contain an incomplete tree. Check for a successful exit and the final index.

The tree follows runtime contexts. It cannot reproduce original filenames, access control, inlined functions or stripped generic constraints. Protocol requirements are counted. Synthetic slots have placeholder names. `Implementations/` contains separate C-like pseudocode files for synchronous Swift vtable entries and Objective-C method implementations. Open the *Implementations* section in `README.md`, or look up `implementations[].body_path` in `index.json`. `--method` matches an exact Objective-C selector or a synthetic Swift slot name. Use it together with `--filter` to focus on one class. An Objective-C implementation of a Swift method can be a bridging thunk. The thunk and the Swift implementation may have different entry points. To inspect a specific address in the same image, use `zword decompile ./Mixed 0xADDRESS --text`. A method's `body_status` and `complete_text` describe the inference and paging separately. The default budget is 32 implementations, with an allowed range of 0 to 4096. The exporter limits a declaration to 1 MiB, the project to 256 MiB and the selection to 32,768 declarations.

For each exported Objective-C method, the header shows the project-relative body path and its status beside the IMP. Swift slots have the path in the Swift fragment. Look up the slot names in that image's `Sources/` tree before using `--method`. The sample name `method_13` is specific to the TrailBook fixture.

The header uses a linked Swift class name for `_Tt` runtime spellings and records the original in a comment and `runtime_name`. Explicit Objective-C aliases remain valid names. When a class points at a verified Swift descriptor, a unique match on the exact ivar name supplies its Swift type. Simple legacy names in superclasses and Objective-C class pointers are also decoded, including `_TtCs12_SwiftObject` as `_SwiftObject`. Comments preserve the original names. The index keeps the original superclass and Objective-C encoding alongside `display_superclass` and any rewritten ivar `display_type`. The header may mix Swift and Objective-C types and is intended for reading.

`instance_size` and ivar sizes come from the Objective-C runtime tables, before any adjustments by the loader. For a non-generic Swift struct or enum, `value_layout` comes from a local static value witness table and a matching type descriptor. The value's `size`, array `stride`, `alignment` and field offsets are in bytes. Padding means adjacent offsets do not establish an individual field's size. Dynamic, unsupported and ambiguous layouts are left unresolved.

`metadata --kind swift_type --name Row` returns `ambiguous` and paged candidates when a name occurs in multiple contexts. Use the qualified name or the candidate's hexadecimal descriptor as `--name`. A local conformance is attached by descriptor identity. An external nominal descriptor bind keeps its original symbol in `type_symbol`. The summary's `swift.incomplete_records` counts incomplete descriptors separately from undecoded field manglings. The latter retain their raw spelling and state in `index.json`.

`layout` reports the ABI's stored field count, field offset vector position in metadata words, or enum tag counts and payload size position. The vector position does not specify instance field offsets. A case with a zero-sized associated value may use an empty runtime tag. Consult its reflection field record for the associated type.

On macOS with Xcode, run `python3 tests/fixtures/swift_project/check.py target/release/zword /tmp/TrailBook-check --arch x86_64` with a fresh destination. Repeat with `--arch arm64` and a different destination. The harness builds pure Swift and mixed fixtures with whole-module optimization, strips the executables and checks the index against explicit source expectations over three rounds. The score includes one fact per qualified Swift declaration and one per stored field or enum case with its type and storage. Checks for inheritance, linked headers, methods and collisions run separately. This score does not measure executable equivalence or recovered source lines.

### Checking instance variable types

`swift-project` follows symbolic Objective-C protocol references when the name in `protocol_t` agrees with the Swift spelling. A bound Swift protocol or nominal descriptor must have zero addend. The reader also handles class-constrained protocol compositions, isolated closure parameters and single-substitution extended existential shapes. Nested symbolic types retain generic arguments on their owning context. The Objective-C decoder accepts `^?` inside a named record to recover its outer tag. The callback signature remains unknown.

On macOS, run this check against an unfiltered project and its original input. Select the same slice that produced the project.

```sh
python3 -I scripts/check-macho-ivars.py ./AppBinary ./Recovered --arch x86_64 --minimum 99
```

The script counts instance variables from Apple's `otool -ov` class list, resolves pointers with `dyld_info`, and reads Swift field records separately from Zword. It checks the class address, ivar name, size, available offset, runtime encoding and type spelling. For Swift it also checks the descriptor address and compares type expressions using `swift-demangle --type --no-sugar` with stand-ins for symbolic references. For Objective-C it checks the outer `@encode` type including tag and pointer depth. The script reports aggregate counts only.

`abi_agreement_percent` divides matching records by all class-list ivars plus extra project entries. Missing records, unresolved fields, unverified reference types and mismatches earn no credit. A result below the threshold or an extra entry returns a nonzero exit code. This check assumes 64-bit little-endian Darwin, standard ivar lists, the documented Xcode tool formats and readable fixups. It measures agreement with the available binary metadata. Compiler-erased names, typedefs, block signatures and original method semantics are outside the score. For a comparison against known source declarations, run the separate `check_ivar_types.py` fixture described in [the fixture guide](../tests/fixtures/swift_project/README.md).

## Chained fixups

In an image with loader fixups (`LC_DYLD_CHAINED_FIXUPS` or `LC_DYLD_INFO` opcodes), a pointer slot holds a chain entry or a placeholder. `pointer_source` reads such slots through the decoded fixup table of `src/macho_fixups.rs` (`FixupPointers`): a rebase gives its target and, on arm64e, its signing key and discriminator; a bind gives the imported symbol (`_OBJC_CLASS_$_NSObject` becomes the superclass `NSObject`). When the table is partial, a slot it does not list is reported unreadable instead of being taken at its stored value; when it failed or is missing, the answer is `unsupported` with only the observed section facts (declared list sizes, stub addresses).

## Verification

- `tests/objc_metadata.rs`: a synthetic arm64 / x86-64 Mach-O with classes, a metaclass, relative and absolute method lists, an ivar, a property, a protocol, a category, the Swift-class bit, a self-superclass cycle, selector / class / super references and `objc_msgSend$` stubs; hostile counts and pointers.
- `tests/swift_metadata.rs`: a synthetic Mach-O with every `__swift5_*` record kind, symbolic references, a class vtable and override table; hostile counts and parent cycles. Synthetic coverage does not establish real-app completeness; a public real-artifact check needs an independently obtained input and an original-byte-qualified receipt.
- `tests/swift_demangle.rs`: demangler productions with expected text derived from `Mangling.rst`.
- `src/objc_send_tests.rs`: message-send printing in the native pipeline.
- Real artifact: `cargo test --release --lib objc::real_artifact -- --ignored` with `ZWORD_OBJC_REAL=<Mach-O>` dumps the parse for a locally acquired image. Compare its classes, methods, stubs and fixups with the original bytes and an independent reader. Earlier private-artifact results are not a public coverage claim; see [evidence status](../benchmarks/evidence-status.md).
