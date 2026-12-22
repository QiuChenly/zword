#!/bin/sh
# Tauri 2's externalBin must include the target triple in its file name.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
target=${TAURI_ENV_TARGET_TRIPLE:-$(rustc -vV | sed -n 's/^host: //p')}
case "$target" in
  x86_64-apple-darwin) arch=x86_64 ;;
  aarch64-apple-darwin) arch=arm64 ;;
  *) printf 'Unsupported desktop target: %s\n' "$target" >&2; exit 1 ;;
esac
engine=${ZWORD_ENGINE:-"$here/../../target/release/zword"}
if [ ! -x "$engine" ]; then
  printf 'Build zword first or set ZWORD_ENGINE to the trusted CLI executable.\n' >&2
  exit 1
fi
/usr/bin/lipo "$engine" -verify_arch "$arch"
mkdir -p "$here/binaries"
out="$here/binaries/zword-$target"
if ! cmp -s "$engine" "$out"; then
  temporary=$(mktemp "$here/binaries/.zword.XXXXXXXX")
  cp "$engine" "$temporary"
  chmod 755 "$temporary"
  mv -f "$temporary" "$out"
fi
