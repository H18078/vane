#!/bin/sh
# Build Vane.xcframework: the C API static library for iOS (device), iOS
# simulator and macOS, together with include/vane.h and a module map.
#
# Needs macOS with Xcode command line tools, the iOS Rust targets installed
#   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
# and the macOS target from the host toolchain.
#
#   usage: tools/xcframework.sh [output-dir]     (default: dist/)
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-"$root/dist"}
libname=libvane.a
targets="aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin"

for t in $targets; do
    if ! rustup target list --installed | grep -qx "$t"; then
        echo "xcframework.sh: missing Rust target $t (rustup target add $t)" >&2
        exit 1
    fi
done

for t in $targets; do
    cargo build --release -p vane-ffi --manifest-path "$root/Cargo.toml" --target "$t"
done

rm -rf "$out/Vane.xcframework" "$out/headers"
mkdir -p "$out/headers"
cp "$root/include/vane.h" "$out/headers/vane.h"
cat > "$out/headers/module.modulemap" <<'MAP'
module Vane {
    header "vane.h"
    export *
}
MAP

# xcodebuild wants (library, headers) pairs in order.
set -- -output "$out/Vane.xcframework"
for t in $targets; do
    set -- "$@" -library "$root/target/$t/release/$libname" -headers "$out/headers"
done
xcodebuild -create-xcframework "$@"
echo "built $out/Vane.xcframework"
