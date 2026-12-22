#!/bin/sh
# macOS with Xcode. Both executables are parsed as data. Neither is run.
set -eu
out=${1:?usage: build.sh NEW_DIRECTORY [x86_64|arm64]}
arch=${2:-$(uname -m)}
case "$arch" in x86_64|arm64) ;; *) exit 2 ;; esac
mkdir "$out"
here=$(cd "$(dirname "$0")" && pwd)
target=$arch-apple-macos13.0
xcrun clang -target "$target" -O2 -fobjc-arc -c "$here/Badge.m" -o "$out/Badge.o"
for variant in Pure Mixed; do
    set --
    if [ "$variant" = Mixed ]; then
        set -- -D MIXED -import-objc-header "$here/Badge.h" "$out/Badge.o"
    fi
    xcrun swiftc -target "$target" -parse-as-library -module-name TrailBook \
        -O -whole-module-optimization -gnone -Xlinker -dead_strip \
        "$here/Models.swift" "$here/Engine.swift" "$here/Runner.swift" "$@" \
        -o "$out/$variant.unstripped"
    # Plain strip removes exported Swift names too, unlike strip -S -x.
    xcrun strip -o "$out/$variant" "$out/$variant.unstripped"
    xcrun codesign --force --sign - "$out/$variant"
done
