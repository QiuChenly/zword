# Swift project regression

Run from the repository root on macOS with Xcode, Python 3.9 or newer, and a built CLI. Give each run a fresh output directory. The test leaves the builds, stores and generated project trees available for inspection.

```sh
cargo build --release --locked --bin zword
python3 tests/fixtures/swift_project/check.py target/release/zword /tmp/TrailBook-Intel --arch x86_64
python3 tests/fixtures/swift_project/check.py target/release/zword /tmp/TrailBook-Apple --arch arm64
```

`Models.swift`, `Engine.swift` and `Runner.swift` form one executable. The mixed configuration adds `Badge.m`, a bridging header, a class exported under a different runtime name, and a protocol conformance on an imported type. Both configurations enable whole-module optimization, omit DWARF and dead strip at link time. Apple `strip` removes defined symbols that the executable can discard. `nm -U` checks the result. The test never executes the binaries. It gives Zword only the stripped executable, with no source lookup or symbol sidecar.

Open `Mixed-1/README.md` to navigate the first mixed result. Inspect `Sources/TrailBook/Catalog/Row.swift`, `Sources/TrailBook/Draft/Row.swift` and `Headers/objc_class/TBPresenter.h`. Some linkers merge the category into `TBBadge`. The test accepts either location for its method. The original extension boundary is not inferred.

Use the focused export to inspect one method. `Focused/README.md` links to the native pseudocode for `decorate:`. The full `Mixed-1` project also contains `Headers/objc_class/Timeline.h` with its original mangled runtime spelling in a comment. `TBPresenter.h` gets its Swift field spellings from the matching descriptor and its instance size from the Objective-C record.

The harness separately builds and runs `LayoutOracle.swift` with `Models.swift` and `Engine.swift` on the host. This small reference program uses Swift `MemoryLayout` to check nine fixed layouts and 28 field offsets. Cross-target comparisons here assume both targets use the same 64-bit Darwin layouts for these models. Zword never receives the oracle's executable or output.

## Instance variable type checks

```sh
python3 -I tests/fixtures/swift_project/check_ivar_types.py target/release/zword /tmp/FieldBook-Intel --arch x86_64
python3 -I tests/fixtures/swift_project/check_ivar_types.py target/release/zword /tmp/FieldBook-Apple --arch arm64
python3 -I scripts/check-macho-ivars.py /tmp/FieldBook-Intel/FieldBook.dylib /tmp/FieldBook-Intel/Recovered --arch x86_64
```

The first two commands generate an optimized mixed library and remove local and debug symbols with `strip -x -S`. They require exact matches for all 121 source-declared fields of `FBBoard` and `FBPacket`, including the class owner and the full type. The source expectations cover five container forms of 23 Swift types, a weak delegate and five Objective-C variables. Cases include protocol compositions, primary associated types, nested generic contexts, isolated closures and a structure with a callback pointer. No target code runs. The third command checks the ABI of every class using Apple tools and Python 3.10 or newer. This includes compiler-generated storage such as the actor runtime field, so its denominator may differ from the source check.

## Expression regression

`check.py` and `check_storage.py` use `check_bridges` to check an NSString getter, setter and append method on each bridge class. They compare the Swift descriptor, ivar offset slot, field transfer sites, ownership calls, provider libraries and links in the Objective-C header. `swift_integer_cfg` records the signed guard, comparison and bound selection. Both paths retain the original native listing. These are static checks. The host comparisons below cover separate Objective-C methods.

`check.py` compares the same eight Board accessors in stripped and symbol-bearing Pure and Mixed builds. The optional closure getter and setter require the code pointer and context, a nil return path, and a non-nil call to the expected ownership operation. The helper entry, return, tail transfer and final runtime target remain visible in `ownership_helper`. All four modify accessors stay outside the inferred set. Each project is exported before the direct address queries. The exported view must equal the direct result, including transfer sites and runtime calls. For named builds `xcrun nm -n` independently checks the symbol at each address. An unnamed entry must not acquire a synthetic original symbol.

```sh
mkdir -p "$HOME/Library/Caches/zword"
python3 -I tests/fixtures/swift_project/check_accessors.py target/release/zword \
  "$HOME/Library/Caches/zword/expressions-$(date +%s)"
python3 -I scripts/compare-studio-views.py "$OLD_PROJECT" "$NEW_PROJECT"
```

The first command compiles `Accessors.m` and `Bridge.swift` into two thin libraries and never launches either library. It builds an independent host executable from the bundled Objective-C source with `LEDGER_ORACLE`. The harness interprets a restricted set of integer expression nodes in Python, wrapping unsigned results to 64 bits. It checks five methods against 1,296 boundary tuples and 1,024 seeded random tuples each. The six-method Ledger also has a mutating method which must retain its store. The remaining original 13 method rows are tracked separately. `readability.json` pairs native text with each inferred integer expression and its field evidence. `ledger.json` records the comparisons. These checks do not measure arbitrary Swift program behavior.

For the second command, export the same input with the same filters and method limit using each engine. Supply the two output directories. The comparison rejects a different binary, slice, declaration scope, duplicate method identity or changed set of recovered entries. Exit code 1 indicates a lost expression even when other gains mask it in the totals. Code 2 indicates incomparable inputs. Changed expressions are printed for review. A passing comparison alone cannot establish their correctness.

## Swift expression behavior

```sh
python3 -I -B tests/fixtures/swift_project/check_swift_behavior.py \
  --fixtures "$run_dir" --output "$run_dir/swift-behavior"
```

Use a passing `scripts/verify-studio-fixtures.py` run for `run_dir`. The checker compiles the original models and `BehaviorOracle.swift` on the host. `BEHAVIOR_ORACLE` omits the regular `Runner` entry point. The oracle calls the original integer methods, reads back the field after `Limits.reset()`, uses Objective-C key-value coding to exercise NSString properties and sends the original append selectors. Only the host oracle runs. A restricted Python interpreter reads the emitted expressions as data and compares results, including negative bounds, both 64-bit limits, embedded NULs, strings around the small-string boundary, combining marks and emoji. It records per-build rows and first mismatches in `swift-behavior.json`. Repeated builds share reference values. This checks the displayed operations on the given inputs and cannot establish ARC lifetime equivalence, general method coverage or native execution on another architecture.

The normal Mixed regression also changes the Foundation provider in a private fixture copy. All three bridges must fall back to native listings while eight independent Swift accessors remain available.

## Conditional returns

```sh
python3 -I tests/fixtures/swift_project/check_branches.py target/release/zword \
  "$HOME/Library/Caches/zword/branches-$(date +%s)"
```

The Plan fixture in `Branching.m` has two methods with independent returns, a conditional store that must retain its effect, and `settle:limit:` with one shared addition. Empty register constraints keep the fourth method's loads on separate paths in optimized builds. The host reference uses plain Objective-C. The checker interprets the condition, both arms and any common addition with a restricted grammar, then compares each pure method against 2,320 host inputs. `branches.json` reports matches per method and the first counterexample. Both target libraries are only read as data. The four Plan rows stay separate from the original 13 accessors and the six Ledger methods.

## Swift metadata accessors

```sh
python3 -I tests/fixtures/swift_project/check_storage.py target/release/zword \
  "$HOME/Library/Caches/zword/storage-$(date +%s)"
```

Both architectures target macOS 13 and 15. The three `Snapshot` fields must have complete generic types. The earlier target also checks the constructor and helper evidence for one imported argument and two local type records. An additional static copy names a different provider for the same constructor symbol. All three fields must stay partial in this copy. The opaque callback, anonymous record and vector register checks describe storage independently of the Swift results. A separate `STORAGE_ACCESS` build checks two property bindings and two anonymous member accessor addresses without changing the original method count. The callback prototypes stay unknown.

The two Storage builds also check the inferred whole-word store in `Limits`. The expression belongs inside a method with an unknown signature. An immutable field, an equally wide floating-point field or the wrong Swift Core provider must prevent this inference.

`CompositeStorage.swift` builds as a separate library for each architecture and deployment target. Its four fields cover the empty tuple, a labeled pair, an optional class and protocol composition, and an array of tuples. The macOS 13 empty tuple uses the Swift Core import `_$sytN` with an eight-byte address point adjustment. A fallback branch returning the empty tuple does not supply this evidence. The fixture requests declarations only and adds no rows to the method audit.

## Scoring

Each qualified Swift declaration with its kind earns one match. Each stored property or enum case earns one match only when its owner, name, type, and storage or indirection agree. Generic parameters are normalized to positional placeholders. Constraints, protocol requirements and source method bodies are outside this metric. Incorrect extras count against precision. The test requires at least 95 percent precision and recall plus all expected members. It separately checks same-name disambiguation, superclass, associated type, protocol conformance, nested file paths, Objective-C selectors, descriptor identity, body presence, repeatability and refusal to overwrite a project.

On Swift 6.3.2 the optimized executable retains no `Runner` descriptor in `__swift5_types`. It stays in the denominator. The pure fixture contains 16 declaration facts and 52 member facts. The mixed one contains 17 and 54. A `partial` method body is still an inferred fragment and earns no source-level credit.
