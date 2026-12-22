# C++ method recovery checks

Run the fixture on macOS with Xcode, Python 3 and a trusted local Zword build. Choose a new private directory. The script does not accept a target binary. It builds only the bundled [`panels.cpp`](../tests/fixtures/cpp_recovery/panels.cpp), compiles the C that Zword emits for those methods and executes the comparison drivers on the host.

```sh
python3 -I tests/fixtures/cpp_recovery/check.py target/release/zword /private/tmp/zword-panels-test
```

Open `x86_64/README.md` or `arm64/README.md` under the output directory. Each links to RTTI records, inferred C files grouped by class and virtual slot, and `score.json` with per-method results. The output also includes the generated drivers, executables, original symbol-bearing builds and analysis store.

## What the check measures

Apple Clang builds optimized x86_64 and arm64 executables with `-O2 -g0 -Wl,-dead_strip`. `strip` removes the method symbols. Some Intel links retain weak definitions of the typeinfo and type name. Zword accepts a self or weak lookup for an RTTI object when the addends are zero and a single local definition matches. The matching local type name must agree with its string bytes. A loader may coalesce the object with another image at runtime.

The test checks four class names, three direct bases and twelve virtual method slots. The class model supplies the addresses used for decompilation. Apple `nm` on the separate unstripped image supplies the expected addresses. Missing methods and compilation failures receive zero credit for all their inputs. The test checks class and method coverage, declared fields, indexed words, extents and behavioral equivalence separately. Each metric must reach 99 percent. With twelve methods a single failing method fails the method metric.

The native C++ oracle and host-compiled C drivers receive identical deterministic inputs, including signed-boundary bit patterns, unsigned wrapping, hit-test boundaries, zero divisors, array indexing and seeded random values. Each check compares the return value and all four words of object data. The driver checks that the vptr placeholder is unchanged. A method gets behavioral credit only when all its calls agree. The driver adapts the receiver and arguments to the emitted C prototype. It leaves the implementation text untouched.

Clang measures the emitted receiver fields with `offsetof` and `sizeof`. The reference measures source field offsets and widths on actual native objects. Indexed array lanes are measured separately by observing the writes made by the compiled C. The largest observed end can be compared to the native size on this fixture. General class sizes, padding beyond the last observed field, source field names and the original C++ container spelling cannot be established from these probes.

Both slices are analyzed statically. The oracle and recompiled C run on the host CPU using the common Darwin 64-bit layout. The test targets these bundled integer operations. It does not measure arbitrary C++ program accuracy, external library calls, exceptions or concurrent behavior.
