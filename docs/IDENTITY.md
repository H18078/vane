# Identity window probe

Can vane run a guest whose virtual addresses **are** host addresses (guest VA
== host VA), so a guest load/store needs no TLB check, no `delta`, and no
scratch registers? `crates/vane-host/examples/identity_probe.rs` answers the
host side of that question and runs in both CI jobs.

## Results (2027-01-02, run 53292067519)

| probe | linux-arm64 runner (4 KiB pages) | macos-15 arm64 runner (16 KiB pages) |
|---|---|---|
| `low_4m` (0x40_0000, 256 MiB hint) | identity ok | relocated to 0x1008a8000 |
| `low_64m` (0x400_0000, 1 GiB) | identity ok | relocated to 0x1008a8000 |
| `high_4g` (0x1_0000_0000) | identity ok | relocated to 0x1008a8000 |
| `high_64g` (0x10_0000_0000) | identity ok | relocated to 0x7000_0000_00 |
| `high_1t` (0x100_0000_0000) | identity ok | **identity ok**, page committed and touched |
| `high_32t` (0x2000_0000_0000) | identity ok | **identity ok** |
| mprotect at +4 KiB steps | accepted | accepted (enforcement is the 16 KiB host page) |

The dev container (iSH, 4 KiB pages) matches the Linux runner.

## What that means

- **Linux host**: the low address space is free (the engine itself is PIE and
  sits high), so a fixed low window (e.g. `[0x10000, 4 GiB)`) works for the
  static ET_EXEC images we already run (busybox links at `0x400000`), with
  4 KiB page granularity.
- **Darwin host**: `[0, 4 GiB)` is the main executable's `__PAGEZERO` and
  the area around 64 GiB is occupied, but a **1 TiB base (0x100_0000_0000)**
  is free and honors a fixed hint on the macOS runner, which is inside the
  guest's 48-bit range. Host pages are 16 KiB, so the guest would run with a
  16 KiB page granule (`AT_PAGESZ = 16384`, as Linux arm64 supports 16 KiB
  kernels).
- ET_EXEC cannot be placed in a high window (its link addresses are fixed),
  so on Darwin an identity window requires **static-PIE** guests; the loader
  already loads ET_DYN (`PIE_BASE`, currently `0x20_0000_0000`) and a
  `cc -static-pie` hello runs today.
- Not yet verified on a real iOS device (macOS runner stands in for the
  Darwin mmap layout); on iOS the sandbox and dyld shared cache may occupy
  different ranges.

## Next steps for an identity backend

1. Reserve the window at process start (hint + check the returned address,
   never `MAP_FIXED` over something): base `0x10000`.. on Linux for ET_EXEC,
   `0x100_0000_0000` on Darwin for static-PIE; fall back to the software TLB
   when the reservation is not granted.
2. Put the ELF image, `brk`, mmap area and stack inside the window
   (`PIE_BASE`, `STACK_TOP`, `MMAP_TOP` become window-relative).
3. Emit guest memory instructions verbatim for pages in the window (no TLB,
   no delta, no borrows), keep `SP`/`X18` rewriting, and drop the per-access
   scratch registers so guest `X15–X17` can stay in host registers.
4. Enforce guest permissions with host `mprotect` at the host granule;
   sub-granule permission differences (only possible with a 4 KiB guest on a
   16 KiB host) need either coarsening or a host-fault fallback.


## Status (2027-01-02)

Identity mode is implemented for Linux hosts (`AddressSpace::new_identity`,
`VANE_MEM=tlb` forces the framed space; automatic fallback when the window
is not free). The translator emits guest loads/stores without any check;
`samples` and the busybox/guest test suites pass in both modes. Results and
remaining work are tracked in `docs/BENCH.md`.
