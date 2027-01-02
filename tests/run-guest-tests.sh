#!/bin/sh
# Build every tests/guest/*.c statically, run it natively and under vane-run
# with the same arguments and environment, then compare stdout and exit code.
#
#   usage: tests/run-guest-tests.sh [path-to-vane-run] [name-filter]
set -u
here=$(cd "$(dirname "$0")" && pwd)
VANE=${1:-$here/../target/debug/vane-run}
FILTER=${2:-}
CC=${CC:-cc}
case "$VANE" in /*) ;; *) VANE=$(cd "$(dirname "$VANE")" && pwd)/$(basename "$VANE") ;; esac
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
fail=0
pass=0
for src in "$here"/guest/*.c; do
    name=$(basename "$src" .c)
    case "$name" in *$FILTER*) ;; *) continue ;; esac
    root="$WORK/root-$name"
    mkdir -p "$root/bin" "$root/tmp"
    extra=$(sed -n 's@^// cc: @@p' "$src" | head -1)
    if ! $CC -static -O2 $extra -o "$root/bin/$name" "$src" -lm 2>"$WORK/cc.err"; then
        echo "FAIL $name: does not compile"; cat "$WORK/cc.err"; fail=$((fail + 1)); continue
    fi
    (cd "$root/tmp" && env -i HOME=/h PATH=/bin VANE_TEST_VAR=xyz "$root/bin/$name" a1 "b 2" \
        > "$WORK/$name.native.out" 2>/dev/null; echo $? > "$WORK/$name.native.rc")
    (cd "$root/tmp" && rm -rf ./* && timeout 30 "$VANE" --root "$root" \
        --env HOME=/h --env PATH=/bin --env VANE_TEST_VAR=xyz -- "/bin/$name" a1 "b 2" \
        > "$WORK/$name.vane.out" 2> "$WORK/$name.vane.err"; echo $? > "$WORK/$name.vane.rc")
    sed "s|$root||g" "$WORK/$name.native.out" > "$WORK/$name.want.out"
    if cmp -s "$WORK/$name.want.out" "$WORK/$name.vane.out" && cmp -s "$WORK/$name.native.rc" "$WORK/$name.vane.rc"; then
        echo "ok   $name (exit $(cat "$WORK/$name.vane.rc"))"
        pass=$((pass + 1))
    else
        echo "FAIL $name"
        echo "--- exit: native $(cat "$WORK/$name.native.rc") vane $(cat "$WORK/$name.vane.rc")"
        diff -u "$WORK/$name.want.out" "$WORK/$name.vane.out" | head -40
        echo "--- vane stderr:"
        head -5 "$WORK/$name.vane.err"
        fail=$((fail + 1))
    fi
done
echo "guest tests: $pass passed, $fail failed"
[ "$fail" = 0 ]
