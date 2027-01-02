#!/bin/sh
# Run static BusyBox applets natively and under vane-run on identical trees
# and compare stdout, stderr and exit status.
#
# The binary is not committed: point VANE_BUSYBOX at a static aarch64 busybox,
# or let the script fetch Alpine's busybox-static package (via apk, or over
# HTTPS from dl-cdn.alpinelinux.org when apk is not available).
#
#   usage: tests/busybox.sh [path-to-vane-run]
set -u
here=$(cd "$(dirname "$0")" && pwd)
VANE=${1:-$here/../target/debug/vane-run}
case "$VANE" in /*) ;; *) VANE=$(cd "$(dirname "$VANE")" && pwd)/$(basename "$VANE") ;; esac
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

save_bb() {
    # CI sets VANE_BUSYBOX_SAVE to reuse the fetched binary for benchmarks.
    if [ -n "${VANE_BUSYBOX_SAVE:-}" ]; then
        cp "$1/bb" "$VANE_BUSYBOX_SAVE" || return 1
    fi
    return 0
}

fetch_busybox() {
    dest=$1
    if [ -n "${VANE_BUSYBOX:-}" ]; then
        cp "$VANE_BUSYBOX" "$dest/bb" && chmod +x "$dest/bb" && save_bb "$dest" && return 0
    fi
    if command -v apk >/dev/null 2>&1; then
        mkdir -p "$dest/apk"
        (cd "$dest/apk" && apk fetch -q -o . busybox-static) || return 1
        f=$(ls "$dest/apk"/busybox-static-*.apk 2>/dev/null | head -1)
        [ -n "$f" ] || return 1
        tar xzf "$f" -C "$dest/apk" bin/busybox.static || return 1
        cp "$dest/apk/bin/busybox.static" "$dest/bb" && chmod +x "$dest/bb" && save_bb "$dest" && save_bb "$dest" && return 0
    fi
    base=https://dl-cdn.alpinelinux.org/alpine/latest-stable/main/aarch64
    mkdir -p "$dest/apk"
    curl -fsSL -o "$dest/apk/APKINDEX.tar.gz" "$base/APKINDEX.tar.gz" || return 1
    ver=$(tar xzf "$dest/apk/APKINDEX.tar.gz" -O APKINDEX 2>/dev/null | awk '
        BEGIN { RS = "\n\n" }
        $0 ~ /(^|\n)P:busybox-static(\n|$)/ {
            n = split($0, lines, "\n")
            for (i = 1; i <= n; i++)
                if (lines[i] ~ /^V:/) { sub(/^V:/, "", lines[i]); print lines[i] }
        }' | head -1)
    [ -n "$ver" ] || return 1
    curl -fsSL -o "$dest/apk/bb.apk" "$base/busybox-static-$ver.apk" || return 1
    tar xzf "$dest/apk/bb.apk" -C "$dest/apk" bin/busybox.static || return 1
    cp "$dest/apk/bin/busybox.static" "$dest/bb" && chmod +x "$dest/bb" && save_bb "$dest"
}

mkdir -p "$WORK/bbin"
if ! fetch_busybox "$WORK/bbin"; then
    echo "busybox.sh: no static busybox available (set VANE_BUSYBOX)" >&2
    exit 2
fi
BB=$WORK/bbin/bb

# Template of the guest's "/" with sample files.
TPL=$WORK/template
mkdir -p "$TPL/bin" "$TPL/tmp" "$TPL/data/dir2"
cp "$BB" "$TPL/bin/busybox.static"
for a in echo printf cat ls uname wc head tail sort grep sed awk cut seq \
         expr basename dirname md5sum sha256sum find stat mkdir rmdir rm touch \
         cp mv od; do
    ln -s busybox.static "$TPL/bin/$a"
done
printf 'alpha\nbeta\ngamma\ndelta\n' > "$TPL/data/words.txt"
printf '10\n2\n33\n4\n' > "$TPL/data/nums.txt"
printf 'apple\nbanana\ncherry\n' > "$TPL/data/dir2/fruit.txt"
printf 'a:1\nb:2\nc:3\n' > "$TPL/data/colon.txt"

pass=0
fail=0

# check NAME APPLET ARGS...
# Runs "/bin/APPLET ARGS..." natively (cwd = its root copy, PATH=/bin) and
# under vane, then compares stdout, stderr and exit status.
check() {
    name=$1
    applet=$2
    shift 2
    rn=$WORK/run-$name-native
    rv=$WORK/run-$name-vane
    cp -r "$TPL" "$rn"
    cp -r "$TPL" "$rv"
    (cd "$rn" && PATH="$rn/bin" "$rn/bin/$applet" "$@" > "$WORK/$name.n.out" 2> "$WORK/$name.n.err"; echo $? > "$WORK/$name.n.rc")
    (cd "$rv" && timeout 20 "$VANE" --root "$rv" --env PATH=/bin --env HOME=/ "/bin/$applet" "$@" > "$WORK/$name.v.out" 2> "$WORK/$name.v.err"; echo $? > "$WORK/$name.v.rc")
    if cmp -s "$WORK/$name.n.out" "$WORK/$name.v.out" \
        && cmp -s "$WORK/$name.n.err" "$WORK/$name.v.err" \
        && cmp -s "$WORK/$name.n.rc" "$WORK/$name.v.rc"; then
        echo "ok   $name (exit $(cat "$WORK/$name.v.rc"))"
        pass=$((pass + 1))
    else
        echo "FAIL $name"
        echo "--- exit: native $(cat "$WORK/$name.n.rc") vane $(cat "$WORK/$name.v.rc")"
        diff -u "$WORK/$name.n.out" "$WORK/$name.v.out" | head -20
        diff -u "$WORK/$name.n.err" "$WORK/$name.v.err" | head -10
        fail=$((fail + 1))
    fi
}

check echo         echo hello vane
check printf       printf '%s=%d\n' abc 42
check uname_m      uname -m
check uname_s      uname -s
check ls           ls data data/dir2
check cat          cat data/words.txt
check cat_missing  cat data/nope.txt
check wc           wc -lwc data/words.txt
check head         head -n 2 data/words.txt
check tail         tail -n 2 data/words.txt
check sort         sort data/words.txt
check sort_n       sort -n data/nums.txt
check grep         grep -c a data/words.txt
check grep_nomatch grep z data/words.txt
check sed          sed 's/a/A/g' data/words.txt
check awk          awk '{ s += $1 } END { print s }' data/nums.txt
check cut          cut -d: -f1 data/colon.txt
check seq          seq 1 5
check expr         expr 6 \* 7
check basename     basename /a/b/c.txt
check dirname      dirname /a/b/c.txt
check md5sum       md5sum data/words.txt
check sha256sum    sha256sum data/words.txt
check stat         stat -c '%n %s %a' data/words.txt
check find         find data -name 'w*'
check touch_mkdir  touch tmp/new.txt
check rm_missing   rm data/nope.txt
check od           od -An -tx1 data/nums.txt
check expr_zero    expr 0 + 0

echo "busybox applets: $pass passed, $fail failed"
[ "$fail" = 0 ]
