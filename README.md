# vane

**Run arm64 Linux userland on iPhone and iPad — no VM, no kernel.**

vane is a user-mode engine: it loads an arm64 Linux ELF, gives it a Linux
system-call interface, and runs it on an arm64-to-arm64 JIT. There is no
machine to boot: no firmware, no device tree, no interrupt controller, no
guest kernel. Guest programs run on the host CPU directly; the only guest
instructions the JIT rewrites are the ones that touch the machine — memory,
`svc`, TLS, PC-relative addresses, cache maintenance.

English | [简体中文](README.zh-CN.md)

## How it differs from crate

vane follows [crate](https://github.com/oneamendez/crate)'s architecture
(Rust, an arm64-to-arm64 copy-based JIT, a versioned C API, the same W^X
region convention on iOS), and applies it to user mode instead of a whole
machine. crate's own docs say where its time goes; `docs/DESIGN.md` has a
table of each documented slow spot and what vane does about it. In short:
the guest MMU, cross-CPU TLB maintenance, device exits and exception levels
do not exist in vane, and the costs that remain (load/store translation,
block exits, self-modifying code, translation speed) are attacked directly.

## Status: v0.1 (in progress)

- Static arm64 Linux ELFs (musl) run on the JIT: ELF loading, stack and auxv,
  base syscalls, exit.
- Hosts: Linux arm64 (development and CI, host primitives passed through) and
  Darwin (macOS and iOS, Linux syscalls translated to Darwin).
- C API draft v0 (`include/vane.h`) and an XCFramework script.
- Not yet: fork/exec, threads, signals, dynamic linking, an interpreter
  backend. See [docs/PLAN.md](docs/PLAN.md).

## Layout

    include/vane.h        the C API (draft v0)
    crates/
      vane-host           host primitives and W^X JIT memory (Linux, Darwin)
      vane-core           guest memory: arena, page tables, VMAs, ELF loader
      vane-jit            decoder, translator, software TLB, code cache, dispatcher
      vane-abi            Linux arm64 ABI: syscalls, fds, rootfs, process startup
      vane-ffi            the C API implementation (static library, libvane.a)
    tools/
      vane-run            run a guest program from the command line
      vane-bench          time guest runs (records numbers only, no thresholds)
    examples/c/smoke.c    C API smoke test
    tests/guest/           static guest test programs (native vs vane)
    tests/run-guest-tests.sh
    tests/run-c-smoke.sh
    tests/busybox.sh
    docs/                 design, plan, decisions, provenance

## Building and testing

Needs Rust 1.83 or later, a C compiler and (for the guest tests)
`musl-gcc`/`musl-tools`.

    cargo build --release
    cargo test
    tests/run-guest-tests.sh          # builds the guests, runs native vs vane
    tests/run-c-smoke.sh              # links the C API and runs a guest

To run one program:

    target/release/vane-run --root /path/to/rootfs /bin/prog arg1 arg2

`--root` is the host directory that becomes the guest's `/`.
`target/release/vane-bench --root /path/to/rootfs --runs 5 /bin/prog`
prints a JSON line with min/median/mean milliseconds per run.

## The C API

`include/vane.h` is draft v0: one call runs one guest program to exit.

```c
#include <vane.h>

vane_options opt = {0};
opt.struct_size = sizeof opt;
opt.root = "/path/to/rootfs";
const char *argv[] = {"/bin/hello", "arg1", 0};
opt.argv = argv;
vane_result res;
if (vane_run(&opt, &res) == VANE_OK)
    printf("exit %d\n", res.exit_code);
else
    printf("error: %s\n", res.error);
```

On iOS, executable memory is passed in through `jit_region` /
`jit_region_write` / `jit_region_size` (the app has a debugger prepare the
region, following crate's convention). On Linux and macOS, leaving
`jit_region` NULL lets vane map its own.

## License

[Mozilla Public License 2.0](LICENSE).
