#!/bin/bash
set -euo pipefail
unset CDPATH GLOBIGNORE

if [[ $# -ne 1 || ! -d $1 ]]; then
    printf 'usage: %s EMPTY_OUTPUT_DIRECTORY\n' "$0" >&2
    exit 2
fi
out=$(cd -- "$1" && pwd -P)
shopt -s nullglob dotglob
entries=("$out"/*)
if (( ${#entries[@]} )); then
    printf 'output directory must be empty\n' >&2
    exit 2
fi
src=$(cd -- "$(dirname "$0")" && pwd -P)
bin=/Volumes/data/Gccs/LLVM-Hiraki-QiuChenly-24.0.0git.xctoolchain/usr/bin
sdk=$(xcrun --sdk macosx --show-sdk-path)
obj=$(mktemp -d "$out/.objects.XXXXXXXX")
trap 'rm -rf -- "$obj"' EXIT
export TMPDIR="$obj"
flags=(-arch x86_64 -isysroot "$sdk" -std=c++17 -O1 -Wall -Wextra)
"$bin/clang" "${flags[@]}" -fobjc-arc -c "$src/main.mm" -o "$obj/main.o"
"$bin/clang" "${flags[@]}" -fobjc-arc -c "$src/window.mm" -o "$obj/window.o"
"$bin/clang++" "${flags[@]}" -c "$src/suite.cpp" -o "$obj/suite.o"

# Keep the integer routine self-contained, including the dispatcher in flow.
build_variant() {
    local variant=$1
    shift
    "$bin/clang++" "${flags[@]}" -fno-jump-tables -fno-vectorize -fno-slp-vectorize \
        "$@" -c "$src/policy.cpp" -o "$obj/policy.o"
    "$bin/clang++" "${flags[@]}" "$obj/main.o" "$obj/suite.o" \
        "$obj/window.o" "$obj/policy.o" -framework Foundation -framework AppKit -o "$obj/$variant"
}
build_variant plain
build_variant flow -mllvm -ollvm-on -mllvm -enable-cffobf
app="$obj/Feature Policy.app"
mkdir -p "$app/Contents/MacOS"
cp "$src/Info.plist" "$app/Contents/Info.plist"
mv "$obj/flow" "$app/Contents/MacOS/FeaturePolicy"
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"
mv "$obj/plain" "$app" "$out/"
# The CLI and GUI exercise the very same signed executable.
ln "$out/Feature Policy.app/Contents/MacOS/FeaturePolicy" "$out/flow"
