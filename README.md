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

    include/vane.h      the C API (draft v0)
    crates/
      vane-host         host primitives and W^X JIT memory (Linux, Darwin)
      vane-core         guest memory: arena, page tables, VMAs, ELF loader
      vane-jit          decoder, translator, software TLB, code cache, dispatcher
      vane-abi          Linux arm64 ABI: syscalls, fds, rootfs, process startup
      vane-ffi          the C API implementation (static library)
    tools/
      vane-run          run a guest program from the command line
      vane-bench        benchmark guest programs, native and on vane
      xcframework.sh    build Vane.xcframework
    tests/guests/       static guest test programs and the busybox suite
    docs/               design, plan, decisions, provenance

## Building and testing

Needs Rust 1.83 or later, a C compiler and (for the guest tests)
`musl-gcc`/`musl-tools`.

    cargo build --release
    cargo test
    tests/guests/run.sh          # builds the guests, runs native vs vane
    tests/guests/busybox.sh      # static busybox applets, native vs vane

To run one program:

    target/release/vane-run --root /path/to/rootfs /bin/hello arg1 arg2

`--root` is the host directory that becomes the guest's `/`.

## The C API

```c
#include <vane.h>

vane_config *cfg = vane_config_new();
vane_config_set_root(cfg, "/path/to/rootfs");
vane_config_set_program(cfg, "/bin/hello");
vane_process *p = vane_process_new(cfg);
vane_process_run(p);              /* runs to exit on this thread */
printf("exit %d\n", vane_process_exit_code(p));
vane_process_free(p);
vane_config_free(cfg);
```

On iOS, executable memory is passed in with `vane_config_set_jit_region`
(the app has a debugger prepare the region, as crate's apps do). On Linux and
macOS vane maps its own.

## License

[Mozilla Public License 2.0](LICENSE).
