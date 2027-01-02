#!/bin/sh
# Build the vane-ffi static library, link examples/c/smoke.c against it, and
# run a guest program through the C API.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
CC=${CC:-cc}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo build -q -p vane-ffi --manifest-path "$root/Cargo.toml"
lib="$root/target/debug/libvane.a"
# shellcheck disable=SC2086
$CC -O2 -I"$root/include" -o "$work/smoke" "$root/examples/c/smoke.c" "$lib" -lm ${VANE_EXTRA_LIBS:-}
mkdir -p "$work/rt/bin"
$CC -static -O2 -o "$work/rt/bin/hello" "$root/tests/guest/hello.c"
out=$("$work/smoke" "$work/rt" 7 /bin/hello)
printf '%s\n' "$out"
last=$(printf '%s\n' "$out" | tail -n 1)
test "$last" = "smoke ok: exit=7"
