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

The fixture builds `Panel.cpp` and the generated moc translation unit at `-O2` with hidden visibility and dead stripping. It removes local and debug symbols and checks that only the explicit factory remains defined. The input library is never executed. `moc --output-json` supplies the independent class and signature reference. The unstripped build's `nm` table supplies addresses. The script checks all reflected methods and properties, inheritance, enum keys and values, repeatability, overload selection and declaration-only output. In the stripped `Recovered` project, ten methods share two dispatchers. Each method used for behavior checks must have a separate `method` link in the symbol-bearing `Named` project and its own independently verified `nm` address.

### Host behavior checks

`Behavior.cpp` compares four recovered bodies with the original `Panel.cpp` and Qt's generated signals. The script accepts only the bundled fixture's restricted integer expressions, constant-index receiver accesses and calls to the two expected signals. It builds a separate host executable. Only native objects enter Qt. The recovered slots receive separate arrays, and a friend of the fixture classes verifies the storage indices against real member addresses before the first call.

| Method | Input for each pair `(a, b)` | Native behavior compared |
| --- | --- | --- |
| `Inspector::scale(int,int)` | `a, b` | Return value, also checked against the original Python formula |
| `Panel::bounded(int) const` | `a` | Return value |
| `Panel::setLevel(int)` | `a` | Level after the write, including suppression of repeated values, and `levelChanged` |
| `Inspector::select(int)` | `b` | Active state after the write and `activeChanged`, including repeated selections |

The same object persists across 169 boundary pairs followed by 4,096 seeded random pairs. Each slot comparison checks the entire scratch array, signal count, payload and state at emission. The inferred signal calls go to recorders. The harness does not exercise the recovered signal bridges, the `QString` overload or the Qt event loop. Inferred return registers of source `void` slots are ignored.

| Target image | Independent links in `Named` | Original `scale` baseline | Expanded method coverage | Matching method calls |
| --- | --- | --- | --- | --- |
| x86_64 | 6/10 | 1/10, 4,265/4,265 calls | 4/10 | 17,060/17,060 |
| arm64 | 6/10 | 1/10, 4,265/4,265 calls | 4/10 | 17,060/17,060 |

These results used Qt 6.8.1 and engine `cf0384a983ab` on an x86_64 host. Both target images were analyzed statically. The host compiler rebuilt the recovered bodies for x86_64 in both runs. The arm64 `setLevel` and `select(int)` fragments retained `partial` status. The expanded total includes the baseline once. Each single-argument method reuses one column of the pairs, so calls can repeat the same input.

`behavior.json` records baseline and expanded results, the target and host architectures, method addresses, analysis status and per-method counts. A method earns a match only if every call agrees. `native.tsv` retains the original inputs and native results in execution order. On a mismatch the report points to the first differing line for that method. A zero signal count means the payload and emission-state columns were unused.
