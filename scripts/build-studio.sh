#!/bin/sh
# Build the native CLI and package a local macOS desktop app. Existing builds
# stay in place until the new bundle has passed version and signature checks.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
case $(uname -s) in Darwin) ;; *) printf '%s\n' 'This packaging script requires macOS.' >&2; exit 1;; esac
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
if [ ! -x desktop/node_modules/.bin/tauri ]; then npm --prefix desktop ci; fi
(cd desktop && npm exec -- tauri build --bundles app --no-sign)
dest="$root/target/release"
mkdir -p "$dest"
work=$(mktemp -d "$root/target/studio-install.XXXXXXXX")
app="$work/Zword Studio.app"
ditto "$CARGO_TARGET_DIR/release/bundle/macos/Zword Studio.app" "$app"
codesign --force --sign - "$app/Contents/MacOS/zword"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
[ "$("$app/Contents/MacOS/zword" --version)" = "$version" ]
if [ -e "$dest/Zword Studio.app" ]; then mv "$dest/Zword Studio.app" "$work/previous.app"; fi
if ! mv "$app" "$dest/Zword Studio.app"; then
  if [ -e "$work/previous.app" ]; then mv "$work/previous.app" "$dest/Zword Studio.app"; fi
  exit 1
fi
printf 'Installed %s\n%s\n' "$dest/Zword Studio.app" "$version"
