# Zword Studio host

The Tauri 2 host uses the public JSON CLI as a bundled sidecar. The webview receives the contract in `../src/contract.ts`. The application commands are `open_input`, `analyze`, `type_help` and `type_packs`. The last two are read-only queries. The optional `pack` argument is matched against the active manifest before limiting results. It is never used as a filesystem path. The UI cannot choose the engine, run a shell, specify a store, read arbitrary paths or provide an export destination without the native picker. The command handlers read native images as data.

## Build for macOS

Use macOS 13 or newer with Xcode, the repository Rust toolchain, Node and npm. From the repository root, use a trusted local CLI of the same version as the GUI.

```sh
cargo build --release --locked --bin zword
export ZWORD_ENGINE="${CARGO_TARGET_DIR:-$PWD/target}/release/zword"
cd desktop
npm ci
npm exec -- tauri build --bundles app
```

Tauri runs `stage-engine.sh` before building or starting the dev server. The script checks the architecture, then stages the selected executable under the ignored `binaries/` directory. The packaged program locates it beside its own executable in `Contents/MacOS`. Development and production builds use the same CLI protocol. If Cargo is invoked directly, run `sh desktop/src-tauri/stage-engine.sh` from the repository root once before the first check. For desktop builds on a different volume, use an absolute `CARGO_TARGET_DIR` for the host. Keep this directory separate from the engine's own target directory to avoid a sidecar file-name collision.

## Test the IPC boundary

```sh
# From the repository root
export ZWORD_TEST_ENGINE="$PWD/target/release/zword"
sh desktop/src-tauri/check-ipc.sh
```

This generates a local universal two-slice TrailBook executable and a pagination fixture with 9,000 functions and 28,000 string literals. It drives the real Tauri commands and CLI through the Tauri mock window runtime. It checks grants, isolation of slice IDs, the seven native views, field-aware method expressions, relationship paging, cancellation and a successful retry. No target program is run. The generated files live in a fresh temporary directory printed by the script. The packaged app has a separate native smoke test below. Drag-and-drop still needs a manual check.

Set `ZWORD_TEST_CPP` to the `stripped` executable produced by `tests/fixtures/cpp_recovery/check.py` and `ZWORD_TEST_QT` to `Panel.dylib` produced by `tests/fixtures/qt_project/check.py` to exercise C++ RTTI and Qt declarations with the same test. These must be thin, locally built inputs.

Set `ZWORD_TEST_STORAGE` to the absolute output directory of `tests/fixtures/swift_project/check_storage.py` or the `storage` folder of a current Studio verification run. The IPC test then opens the thin CompositeStorage fixtures for both targets on both architectures. It checks the field links against the exported accessor and metadata helper addresses, opens the assembly, and requires the changed-provider copies to omit those links. The separate callback fixture checks navigation to the anonymous member's getter and setter and the vector getter.

## Check the native macOS window

Run from the repository root on an awake, unlocked macOS 14+ desktop with existing Accessibility and Screen Recording access. The script starts a separate instance of `target/release/Zword Studio.app` and verifies its bundle and new PID. It sends keys only to that PID. It uses Vision on the Studio window with the native chooser closed. It never requests permissions, takes a picture of the chooser, enumerates files, uses Finder or uses the clipboard.

```sh
xcrun swiftc -typecheck desktop/tests/native-smoke.swift
xcrun swift desktop/tests/native-smoke.swift --resize --picker
xcrun swift desktop/tests/native-smoke.swift --fixture
```

`--resize` resizes and restores the window. `--picker` opens the native chooser with Cmd-O and presses its verified Cancel button. Combining both flags with `--fixture` runs the cancellation check first, then opens a fresh chooser.

`--fixture` takes no path. It requires the existing self-built `target/swift-projects/{x86_64,arm64}/Inputs/Mixed` files. It checks the thin architectures and TrailBook markers, combines them with `xcrun lipo -create` in a private temporary directory and checks both output slices. The Studio process uses a temporary home to isolate its remembered paths. The script removes the generated binary on exit and leaves the temporary home to the OS.

The fixture check requires an identifiable Go to Folder sheet after Cmd-Shift-G and one selected item whose absolute path matches the generated file. Only then can it press Open. Success requires the fixture name, `选择目标架构`, `x86_64` and `arm64` in Studio, followed by Escape and a return to the welcome screen. It never starts indexing or executes the fixture. A timeout or missing accessibility evidence fails the check. Some remote macOS panels ignore PID-directed shortcuts or omit the selected URL. There is no fallback to global keys or opening the default selection.

## Boundaries and limits

Foreground preparation and export take an increasing `taskId` within an input. A scoped cancellation carries the original ID, slice, taskId and operation in `scope`. It leaves other actions and reads running. Progress events include the same taskId. A cancel without scope or taskId remains file-wide for older clients. A native folder picker can remain open until dismissed, but a cancelled export cannot start once the picker returns.

Each chosen input gets an opaque session ID. The host binds a selected universal slice to its immutable binary ID and keeps the CLI store in the app's private local cache. It remembers up to 32 previously granted file paths. Imports, metadata and project caches are local. Clearing a UI recent item has no effect on the analysis cache. Project exports go to a new child of a directory selected with the system picker. Partial files may remain if an export is cancelled. Existing directories are never reused.

Swift, Objective-C and Qt project views require a supported Mach-O image. A Qt method can point to a shared dispatcher. The annotated native listing labels this case. Raw IR is limited to 512 KiB and project fragments to 1 MiB. Related methods are bounded to 512 links per declaration and C++ tables to their first 256 slots. The address-based assembly tab reads up to 64 linear instructions and can continue beyond a return. The pseudocode comparison passes a graph pin from the current view. Each `read` page must match the selected binary, entry, graph artifact, counts, status and expected block offset. The host checks byte lengths, continuity inside each block, distinct instruction ranges and the final totals. The current limits are 32,768 instructions, 8,192 blocks and 64 pages. Partial graphs carry an explicit warning. `sites` contains only documented line origins, control transfers and calls. Rewritten multi-line comments and unaligned language views get no inferred correspondence.

`assembly_ipc` builds `../tests/assembly-fixture.S` on both architectures and checks the displayed bytes against the thin dylibs, including functions larger than one graph page. Set `ZWORD_TEST_TRACE` to an absolute path to a trusted build of the [optional emulator](../unicorn-trace/README.md) to include `trace_ipc`. The optional `ZWORD_WITH_LLDB=1` build bundles `Contents/Resources/Recording/Observer`, a generic LLDB observer that needs no target cooperation. Set `ZWORD_TEST_LIVE` to that directory, `ZWORD_TEST_PROGRAM` to any self-built x86_64 Mach-O program (for example `plain` from `tests/fixtures/runtime_demo/build.sh`) and `ZWORD_TEST_TRACE` to the native emulator to include `live_ipc`. `ZWORD_TEST_OTHER_PROGRAM` optionally supplies a second, separately built program for the cross-project isolation check. The host resolves the executable from the selected input and compares its binary ID; the webview never picks paths. Only the explicit launch action starts the program. Each recording has an independent ID and one replaceable snapshot keyed by project and binary ID.
