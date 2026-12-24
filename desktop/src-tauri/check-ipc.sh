#!/bin/sh
# Run the native IPC contract against controlled Mach-O fixtures on macOS.
# Optional environment variables ZWORD_TEST_CPP and ZWORD_TEST_QT point to
# the cpp_recovery and qt_project fixtures for the selected architecture.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/private/tmp}/zword-ipc.XXXXXXXX")
printf 'IPC fixture directory: %s\n' "$work"
export ZWORD_TEST_ENGINE=${ZWORD_TEST_ENGINE:-"$repo/target/release/zword"}
if [ ! -x "$ZWORD_TEST_ENGINE" ]; then
  printf 'Set ZWORD_TEST_ENGINE to a trusted build of zword.\n' >&2
  exit 1
fi
if [ ! -x "$here/binaries/zword-$(rustc -vV | sed -n 's/^host: //p')" ]; then
  ZWORD_ENGINE=$ZWORD_TEST_ENGINE sh "$here/stage-engine.sh"
fi
for arch in x86_64 arm64; do
  sh "$repo/tests/fixtures/swift_project/build.sh" "$work/$arch" "$arch"
  xcrun clang -target "$arch-apple-macos15.0" -O2 -fobjc-arc -dynamiclib -framework Foundation \
    "$repo/tests/fixtures/swift_project/Accessors.m" "$repo/tests/fixtures/swift_project/Branching.m" \
    -o "$work/$arch/Accessors.dylib"
  xcrun strip -S -x "$work/$arch/Accessors.dylib"
done
export ZWORD_TEST_ACCESSORS="$work/accessors.dylib"
xcrun lipo -create "$work/x86_64/Accessors.dylib" "$work/arm64/Accessors.dylib" -output "$ZWORD_TEST_ACCESSORS"
export ZWORD_TEST_INPUT="$work/universal-demo"
export ZWORD_TEST_LARGE="$work/many.dylib"
xcrun lipo -create "$work/x86_64/Mixed" "$work/arm64/Mixed" -output "$ZWORD_TEST_INPUT"
python3 -I - "$work/many.s" <<'PY'
import sys
with open(sys.argv[1], 'x') as asm:
    asm.write('.text\n')
    for i in range(9000):
        asm.write(f'.globl _panel_{i}\n_panel_{i}:\n leal {i}(%rdi), %eax\n retq\n')
    asm.write('.section __TEXT,__cstring,cstring_literals\n')
    padding = 'x' * 110
    for i in range(28000):
        asm.write(f'.asciz "Panel heading {i:06d} : toolbar content {padding}"\n')
PY
xcrun clang -arch x86_64 -dynamiclib "$work/many.s" -o "$ZWORD_TEST_LARGE"
set -- --include-ignored --nocapture
# live_ipc launches any self-built x86_64 program (ZWORD_TEST_PROGRAM) under
# the local Observer (ZWORD_TEST_LIVE) and replays its snapshots with Unicorn
# (ZWORD_TEST_TRACE). ZWORD_TEST_OTHER_PROGRAM optionally supplies a second,
# differently built program for the cross-project isolation check.
if [ -z "${ZWORD_TEST_PROGRAM:-}" ] || [ -z "${ZWORD_TEST_LIVE:-}" ] || [ -z "${ZWORD_TEST_TRACE:-}" ]; then
  set -- "$@" --skip live_ipc
fi
if [ -z "${ZWORD_TEST_TRACE:-}" ]; then
  set -- "$@" --skip trace_ipc
fi
if [ "${ZWORD_TEST_ASSETS:-0}" != 1 ]; then
  unset ZWORD_TEST_ASSETS
  set -- "$@" --skip imported_layouts_match_exact_instances --skip imported_declarations_have_real_origins
fi
cargo test --locked --manifest-path "$here/Cargo.toml" -- "$@"
