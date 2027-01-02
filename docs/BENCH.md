# Benchmarks

Numbers recorded with `target/release/vane-bench` (records only; no thresholds).

Host: the development container (Alpine Linux aarch64 userland inside iSH on an
iPhone/iPad), 2027-01-02. **This is not a native Linux environment**: syscalls,
page protection and timing all go through the iSH compatibility layer, so these
numbers are only indicative and not comparable to native hardware. A native
record is printed by the `test-linux-arm64` CI job (`vane-bench` on
`ubuntu-24.04-arm`).

Each run is a full `Process::new` + `run` (ELF load, stack setup, translation, execution).


| workload | runs | exit | vane min ms | vane median ms | native median ms |
|---|---|---|---|---|---|
| `/bin/hello ` | 5 | 7 | 1.04 | 1.08 | 0.64 |
| `/bin/echo hello` | 5 | 0 | 3.67 | 3.88 | 0.71 |
| `/bin/sha256sum /data/numbers.txt` | 5 | 0 | 451.17 | 486.85 | 0.96 |
| `/bin/awk {s+=$1} END{print s} /data/numbers.txt` | 5 | 0 | 45147.91 | 66177.9 | 1.45 |
| `/bin/wc -l /data/numbers.txt` | 5 | 0 | 2269.68 | 2349.91 | 1.26 |

## Notes

- Startup (`hello`, `echo`) is a few milliseconds per run: mapping the JIT
  region, reserving and zeroing the arena, loading the ELF, and translating
  the first blocks.
- Byte-processing workloads are currently far from native speed (hundreds of
  times slower than the same static binary run directly). That gap is what
  the speed milestone in `docs/PLAN.md` is for.
- The table above predates the TLB index fix below; the workloads will be
  re-recorded.
- Profiling: `VANE_STATS=1 vane-run ...` (or `vane-bench`) prints
  `exits` (times translated code returned to the dispatcher), `translations`
  (blocks translated), `slow` (slow-path helper calls), `fill` (TLB entries
  filled), `done` (accesses the helper performed itself) and `flushes`
  (block cache dropped). The CI `test-linux-arm64` job prints this line as
  `vane-stats`.
- Identity mode (2027-01-02): on Linux hosts guest pages are host pages in
  `[0x40_0000, 0x8000_0000)`, so a load/store is the guest's own instruction
  (no TLB check, no delta; `slow=0` on `wc`, `sha256sum`, `awk`). `VANE_MEM=tlb`
  selects the framed/software-TLB space for comparison; `vane-stats` now
  starts with `mem=identity|tlb`. The bench step records both modes.
- Jump cache (2027-01-02): every block exit returned to Rust, looked the
  next PC up in a hash map and re-entered through the trampoline. The
  epilogue now serves `EXIT_BRANCH` from a direct-mapped jump cache in
  generated code (`chains` counter); `wc -l` on 612 KB went from
  `exits=5,790,846` to `exits=1,438` (`chains=5,789,408`), `sha256sum` from
  `exits=1,965,444` to `exits=874` (`chains=1,964,570`). The CI bench step
  now records `hello`, `sha256sum`, `wc -l` and `awk` on the native runner
  with this line printed.
- Fix (2027-01-02): byte loops were calling the slow path once per byte
  (`wc -l` on a 612 KB file: `slow=1,230,470`, all of them TLB fills) even
  though only two pages were hot. The TLB was indexed by the low 11 bits of
  the vpn, and the guest stack page and buffer page sat on the same slot
  (`...ff000` each), so every access evicted the other's entry. The load
  table's slot 0 was also unusable (it overlapped `CpuState`), so a page that
  indexed to 0 was always emulated by the helper. The index is now the fold
  `(vpn + (vpn >> 11) + (vpn >> 22)) & 2047` (adjacent pages never collide,
  so page-crossing accesses still always miss) and both tables have all 2048
  slots. Same workload after: `slow=43`. `sha256sum` went from `slow=84` to
  `66`; its remaining cost is block exits (`exits=1,965,444`, about three
  per input byte), which is the next target.
- Known issue (2027-01-02): `busybox sort` on a 1.2 MB input stops with a
  guest fault (write to an unmapped heap address right after a `brk` growth);
  the memory layer passes the same sequence in isolation, so the fault path
  of the JIT is the first suspect. Not covered by `tests/busybox.sh` (which
  uses small inputs).
