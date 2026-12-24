#!/bin/sh
# Build the native CLI and package a local macOS desktop app. Existing builds
# stay in place until the new bundle has passed version and signature checks.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
case $(uname -s) in Darwin) ;; *) printf '%s\n' 'This packaging script requires macOS.' >&2; exit 1;; esac
case ${ZWORD_STUDIO_PREVIEW:-0} in
  0) dest="$root/target/release" ;;
  1) dest="$root/target/studio-preview" ;;
  *) printf '%s\n' 'ZWORD_STUDIO_PREVIEW must be 0 or 1.' >&2; exit 1 ;;
esac
case ${ZWORD_WITH_LLDB:-0} in
  0) ;;
  1)
    if [ "${ZWORD_WITH_UNICORN:-0}" != 1 ]; then printf '%s\n' 'Snapshot replay requires ZWORD_WITH_UNICORN=1.' >&2; exit 1; fi
    if [ "${ZWORD_STUDIO_PREVIEW:-0}" = 1 ]; then dest="$root/target/studio-dev"; fi
    ;;
  *) printf '%s\n' 'ZWORD_WITH_LLDB must be 0 or 1.' >&2; exit 1 ;;
esac
cache=${ZWORD_BUILD_CACHE:-"$HOME/Library/Caches/zword/build"}
engine_target=${CARGO_TARGET_DIR:-"$cache/engine"}
case "$engine_target" in /*) ;; *) engine_target="$root/$engine_target";; esac
export DYLD_FALLBACK_LIBRARY_PATH="$(rustc --print sysroot)/lib${DYLD_FALLBACK_LIBRARY_PATH:+:$DYLD_FALLBACK_LIBRARY_PATH}"
if [ "${1:-}" != '--package-only' ]; then
  CARGO_TARGET_DIR="$engine_target" cargo build --locked --release --bin zword --bin zword-mcp
fi
export ZWORD_ENGINE=${ZWORD_ENGINE:-"$engine_target/release/zword"}
export CARGO_TARGET_DIR=${ZWORD_DESKTOP_TARGET:-"$cache/desktop"}
if [ "$CARGO_TARGET_DIR" = "$engine_target" ]; then printf '%s\n' 'Choose a separate ZWORD_DESKTOP_TARGET.' >&2; exit 1; fi
version=$("$ZWORD_ENGINE" --version)
# Optional release gate. A successful build does not imply a passing report.
check_studio_report() {
  [ -n "${ZWORD_VERIFY_REPORT:-}" ] || return 0
  python3 -I -B - "$ZWORD_VERIFY_REPORT" "$version" "$1" <<'PY' || exit 1
import json
from pathlib import Path
import runpy
import sys

validate = runpy.run_path('scripts/verify-studio-fixtures.py')['validate_report']
try:
    validate(json.loads(Path(sys.argv[1]).read_text()), sys.argv[2], sys.argv[3])
except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
    sys.exit(f'Invalid Studio report: {error}')
PY
}
check_studio_report "$ZWORD_ENGINE"
# Optional trace providers are separate executables. The core CLI and the
# default app do not build or link Unicorn.
case ${ZWORD_WITH_UNICORN:-0} in
  0) ;;
  1)
    trace_target=${ZWORD_TRACE_TARGET:-"$cache/trace"}
    CARGO_TARGET_DIR="$trace_target" cargo build --locked --release --manifest-path desktop/unicorn-trace/Cargo.toml
    trace_bin="$trace_target/release/zword-unicorn"
    /usr/bin/lipo "$trace_bin" -verify_arch "$(uname -m)"
    ;;
  *) printf '%s\n' 'ZWORD_WITH_UNICORN must be 0 or 1.' >&2; exit 1 ;;
esac
if [ ! -x desktop/node_modules/.bin/tauri ]; then npm --prefix desktop ci; fi
(cd desktop && npm exec -- tauri build --bundles app --no-sign)
mkdir -p "$dest"
work=$(mktemp -d "$root/target/studio-install.XXXXXXXX")
app="$work/Zword Studio.app"
ditto "$CARGO_TARGET_DIR/release/bundle/macos/Zword Studio.app" "$app"
# Check the staged executable before ad-hoc signing changes its bytes.
check_studio_report "$app/Contents/MacOS/zword"
if [ -e "$app/Contents/MacOS/zword-unicorn" ] || [ -L "$app/Contents/MacOS/zword-unicorn" ]; then
  printf '%s\n' 'Unexpected trace provider in base bundle. Installation stopped.' >&2
  exit 1
fi
if [ "${ZWORD_WITH_UNICORN:-0}" = 1 ]; then
  install -m 755 "$trace_bin" "$app/Contents/MacOS/zword-unicorn"
  codesign --force --sign - "$app/Contents/MacOS/zword-unicorn"
fi
if [ "${ZWORD_WITH_LLDB:-0}" = 1 ]; then
  python3 -I -B desktop/lldb-recorder/build.py "$app/Contents/Resources/Recording"
fi
codesign --force --sign - "$app/Contents/MacOS/zword"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
[ "$("$app/Contents/MacOS/zword" --version)" = "$version" ]
installed="$dest/Zword Studio.app"
previous="$work/previous.app"
if [ -e "$installed" ] || [ -L "$installed" ]; then
  # This is a temporary rollback copy. Never remove an unrelated directory.
  if [ -L "$installed" ] || [ ! -d "$installed" ] ||
     [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$installed/Contents/Info.plist")" != 'dev.zword.studio' ]; then
    printf '%s\n' 'Unexpected existing Studio bundle. Installation stopped.' >&2
    exit 1
  fi
  mv "$installed" "$previous"
fi
if ! mv "$app" "$installed"; then
  if [ -d "$previous" ]; then mv "$previous" "$installed"; fi
  exit 1
fi
# The checked app is in place. Only this invocation's private staging
# directory can hold the rollback copy, never a user-selected path.
if [ -d "$previous" ]; then rm -rf -- "$previous"; fi
rmdir "$work"
printf 'Installed %s\n%s\n' "$installed" "$version"
