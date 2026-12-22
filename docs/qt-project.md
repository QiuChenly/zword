# Qt project recovery

`qt-project` reads the moc metadata of a 64-bit Darwin Mach-O and writes a new local directory. Use `--image x86_64` or `--image arm64` when the input has several slices. A thin file needs no slice selector.

```sh
zword qt-project ./Panel.dylib --output ./Recovered
zword qt-project ./Panel.dylib --filter Inspector --method 'select(int)' --output ./OneSlot
zword qt-project ./Panel.dylib --method-limit 0 --output ./HeadersOnly
```

`--filter` matches a case-insensitive substring in a qualified Qt class name. `--method` matches a case-sensitive bare method name or the complete moc signature, using comma-space between arguments. A bare name includes all overloads. `--method-limit` bounds the number of distinct code entries inspected per project, default 32 and maximum 4096. Analysis uses the normal Zword store and budget. An index preparation reply may require repeating the command. The output directory must be new. An interrupted export can leave an incomplete tree.

## Reading the result

Start in `README.md`. `Headers/` contains one C++-like declaration per observed class. The headers give property types, local notify signals, enums, signal and slot arguments, invokables, access, and local method IDs. `index.json` retains the meta-object address, revision, parent if known, raw flags, method IDs, dispatcher address, and body links. Enum constants use the observed 32-bit representation. Numeric type codes outside the supported Qt tables remain `QMetaType#N`.

`Implementations/` contains inferred native pseudocode. `code_kind` describes the evidence behind each method link.

- `method` identifies a unique matching C++ symbol with a full signature at an executable address. Qt normalizes parameter spelling and drops some references, so a remaining symbol may still be insufficient for a direct link.
- `dispatcher` identifies the shared `qt_static_metacall` pointer. Its comments show the owning class, `InvokeMetaMethod` index range and local ID-to-signature mapping. Other dispatcher branches can access properties or create instances. Several methods can link to one file. The ID does not identify a separate native address or prove the machine-code extent of a case.

The `body_status` and `complete_text` fields describe inference and text pagination separately. Neither measures source-level equivalence. Code folded into the dispatcher, non-reflected C++ members and erased types may have no independent metadata.

## Scope and verification

The reader accepts `QMetaObjectPrivate` revisions 7–12, covering Qt 5 and Qt 6 through 6.8. It uses the existing Mach-O section and loader-fixup readers. A structurally invalid candidate, an unsupported revision or a required pointer into an unavailable section is skipped. Scan limits include 4096 classes, 4096 rows per table, 256 arguments per method, 131072 charged candidate/string reads and 8 MiB of string data. Output has a 256 MiB byte budget. Class names use ASCII C++ identifiers and namespace separators. A missing class in a partial scan cannot establish absence.

`cargo test --locked --test qt_metadata` exercises the Qt 5 and Qt 6 formats with constructed bytes. To test actual Qt 6 binaries on macOS, use Xcode, Python 3.10 or newer and a Qt 6.8 SDK containing `libexec/moc` and `lib/QtCore.framework`. Run from the repository root with a new output directory on a trusted private path.

```sh
python3 -I tests/fixtures/qt_project/check.py target/release/zword "$QT_SDK" /private/tmp/panel-intel --arch x86_64
python3 -I tests/fixtures/qt_project/check.py target/release/zword "$QT_SDK" /private/tmp/panel-arm --arch arm64
```

The fixture builds `Panel.cpp` and the generated moc translation unit at `-O2` with hidden visibility and dead stripping. It removes local and debug symbols and checks that only the explicit factory remains defined. The input library is never executed. `moc --output-json` supplies the independent class and signature reference. The unstripped build's `nm` table supplies addresses. The script checks all reflected methods and properties, inheritance, enum keys and values, repeatability, overload selection, declaration-only output, and the distinction between two shared dispatchers and an individually named implementation.

The behavior check covers one of ten reflected methods, `Inspector::scale`, from the symbol-bearing build. The harness accepts a restricted straight-line integer body from this self-built fixture only. It compiles that body and the original C++ source into a separate host executable against the supplied Qt SDK. It compares their results with a Python expression over 169 boundary pairs and 4096 deterministic random pairs. On an Intel host, the arm64 comparison recompiles the recovered expressions for Intel. It does not run the arm64 library or measure the behavior of the other methods.
