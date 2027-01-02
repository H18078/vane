#!/bin/sh
# Compiles a minimal Probe.app for arm64 iOS with clang + lld from the SDK
# installed in ~/.ios-sdk (no Xcode). Signing/installing is separate: use
# your usual signing pipeline (crate-ios style, or the ios-dev skill).
set -e
here=$(cd "$(dirname "$0")" && pwd)
SDK=${IOS_SDK:-$HOME/.ios-sdk/iPhoneOS27.1.sdk}
OUT=${1:-$here/build/Probe.app}
mkdir -p "$OUT"
clang -target arm64-apple-ios18.0 -isysroot "$SDK" -fobjc-arc -O2 -fuse-ld=lld \
    -I"$here" -iframework "$SDK/System/Library/SubFrameworks" -c "$here/identity_probe_ios.c" -o "$OUT/probe.o"
clang -target arm64-apple-ios18.0 -isysroot "$SDK" -fobjc-arc -O2 -fuse-ld=lld \
    -I"$here" -iframework "$SDK/System/Library/SubFrameworks" -c "$here/main.m" -o "$OUT/main.o"
clang -target arm64-apple-ios18.0 -isysroot "$SDK" -fuse-ld=lld \
    -framework UIKit -framework Foundation \
    "$OUT/main.o" "$OUT/probe.o" -o "$OUT/Probe"
cp "$here/Info.plist" "$OUT/Info.plist"
rm -f "$OUT/main.o" "$OUT/probe.o"
echo "built $OUT"
