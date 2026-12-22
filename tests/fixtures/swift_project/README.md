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

## Scoring

Each qualified Swift declaration with its kind earns one match. Each stored property or enum case earns one match only when its owner, name, type, and storage or indirection agree. Generic parameters are normalized to positional placeholders. Constraints, protocol requirements and source method bodies are outside this metric. Incorrect extras count against precision. The test requires at least 95 percent precision and recall plus all expected members. It separately checks same-name disambiguation, superclass, associated type, protocol conformance, nested file paths, Objective-C selectors, descriptor identity, body presence, repeatability and refusal to overwrite a project.

On Swift 6.3.2 the optimized executable retains no `Runner` descriptor in `__swift5_types`. It stays in the denominator. The pure fixture contains 16 declaration facts and 52 member facts. The mixed one contains 17 and 54. A `partial` method body is still an inferred fragment and earns no source-level credit.
