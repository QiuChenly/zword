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

This generates a local universal two-slice TrailBook executable and a pagination fixture with 9,000 functions and 28,000 string literals. It drives the real Tauri commands and CLI through the Tauri mock window runtime. It checks grants, isolation of slice IDs, the seven native views, field-aware method expressions, relationship paging, cancellation and a successful retry. No target program is run. The generated files live in a fresh temporary directory printed by the script. Native file dialogs and drag-and-drop need a separate manual test of the packaged app.

Set `ZWORD_TEST_CPP` to the `stripped` executable produced by `tests/fixtures/cpp_recovery/check.py` and `ZWORD_TEST_QT` to `Panel.dylib` produced by `tests/fixtures/qt_project/check.py` to exercise C++ RTTI and Qt declarations with the same test. These must be thin, locally built inputs.

## Boundaries and limits

Foreground preparation and export take an increasing `taskId` within an input. A scoped cancellation carries the original ID, slice, taskId and operation in `scope`. It leaves other actions and reads running. Progress events include the same taskId. A cancel without scope or taskId remains file-wide for older clients. A native folder picker can remain open until dismissed, but a cancelled export cannot start once the picker returns.

Each chosen input gets an opaque session ID. The host binds a selected universal slice to its immutable binary ID and keeps the CLI store in the app's private local cache. It remembers up to 32 previously granted file paths. Imports, metadata and project caches are local. Clearing a UI recent item has no effect on the analysis cache. Project exports go to a new child of a directory selected with the system picker. Partial files may remain if an export is cancelled. Existing directories are never reused.

Swift, Objective-C and Qt project views require a supported Mach-O image. A Qt method can point to a shared dispatcher. The annotated native listing labels this case. Raw IR is limited to 512 KiB and project fragments to 1 MiB. Related methods are bounded to 512 links per declaration and C++ tables to their first 256 slots. Assembly follows a linear window of up to 64 instructions, so it can continue beyond a function's return. Warnings and partial results remain visible. The host has no debugger, patcher or target-execution IPC.
