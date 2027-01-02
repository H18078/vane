# Decisions

Recorded on 2027-01-02 from a grilling session before any code was written.

| # | Area | Decision |
|---|---|---|
| 1 | Guest ISA | arm64, the same ISA as the host. Most instructions execute natively as copied copies; the JIT rewrites only what touches the machine (memory, syscalls, TLS, PC-relative). |
| 2 | Process model | Full multi-process userland: fork/exec/threads/signals are emulated. Each guest process has its own address space through vane's software page tables and a per-thread software TLB (crate's MMU, moved into user mode). |
| 3 | Hosts | iOS is the target. Linux arm64 is the development and CI host; macOS runs the same Darwin backend as iOS. |
| 4 | v0.1 scope | A static aarch64 Linux ELF runs on the JIT: ELF loading, base syscalls, exit. CI compares the guest's output byte for byte with a native run on the arm64 Linux runner. |
| 5 | v0.1 test guests | Self-written static test programs (per syscall) plus a static busybox as the integration test. |
| 6 | Guest root filesystem | A host directory is the guest's `/` (chroot-style path translation). Rootfs images (tar) come later. |
| 7 | CPU backends | JIT only in v0.1, behind a CPU backend interface kept open for an interpreter later (so iOS without a debugger can run too). |
| 8 | License | MPL-2.0, like crate. |
| 9 | iOS deliverable (v0.1) | `include/vane.h` and a `tools/xcframework.sh` that packages the static library, header and module map; built in CI on a macOS arm64 runner. No sample app in v0.1. |
| 10 | CI performance | `vane-bench` numbers are recorded as CI artifacts and summaries; no pass/fail thresholds. |
| 11 | Documentation | Bilingual README (English + 中文); everything under `docs/` in English. |
| 12 | C API | Draft v0 until 1.0, in crate's conventions: status enum, size-prefixed callback structs, `vane_last_error()`. |

## Defaults stated during the session

- Guest page size is 4 KiB. vane is its own "kernel" here; the host page size is
  irrelevant.
- No vDSO. `AT_SYSINFO_EHDR` is omitted, so libc falls back to syscalls (static
  musl already does).
- `TPIDR_EL0` reads and writes are intercepted into per-thread state (Darwin
  uses the register itself).
- Guest `x18` is rewritten like crate does; guests need not use `-ffixed-x18`.
- `ic ivau` is reinterpreted as "drop the translated blocks of that guest page".
- `AT_HWCAP` is 0 in v0.1: libc picks baseline paths only.
- Guest threads and processes are threads of one host process; guest memory
  lives in a host arena (default 512 MiB of host VA), while guest virtual
  addresses are vane's own 48-bit space.
- v0.1 runs one guest process, single-threaded; the page-table, address-space
  and copy-on-write structures are built from the start.
- Test programs are compiled with musl (static) so one binary is the expected
  output on every host.
