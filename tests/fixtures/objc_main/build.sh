#!/bin/sh
# macOS with Xcode and Swift. Builds self-built AppKit startup fixtures for
# x86_64 and arm64 plus universal binaries. Nothing here is executed.
set -eu
out=${1:?usage: build.sh NEW_DIRECTORY}
if [ -e "$out" ]; then
    echo "output directory already exists: $out" >&2
    exit 2
fi
mkdir -p "$out"
here=$(cd "$(dirname "$0")" && pwd)
deployment=13.0

for arch in x86_64 arm64; do
    xcrun swiftc -target "$arch-apple-macos$deployment" -module-name FixtureApp \
        -O "$here/main.swift" -o "$out/FixtureApp-$arch"
    # Named AppKit/Foundation methods: delegate callbacks, @objc actions, message
    # sends to NSApp/NSApplication/NSWindow/NSView receivers and alloc/init.
    xcrun swiftc -target "$arch-apple-macos$deployment" -module-name FixtureApp \
        -O "$here/delegate.swift" -o "$out/FixtureDelegate-$arch"
    xcrun clang -arch "$arch" -mmacosx-version-min="$deployment" -O2 -fobjc-arc \
        -Wno-unused-parameter -framework AppKit \
        "$here/main.m" -o "$out/FixtureObjC-$arch"
done

xcrun lipo -create "$out/FixtureApp-x86_64" "$out/FixtureApp-arm64" \
    -output "$out/FixtureApp-universal"
xcrun lipo -create "$out/FixtureDelegate-x86_64" "$out/FixtureDelegate-arm64" \
    -output "$out/FixtureDelegate-universal"
xcrun lipo -create "$out/FixtureObjC-x86_64" "$out/FixtureObjC-arm64" \
    -output "$out/FixtureObjC-universal"
xcrun lipo -archs "$out/FixtureApp-universal"
xcrun lipo -archs "$out/FixtureDelegate-universal"
