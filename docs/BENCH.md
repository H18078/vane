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
  the speed milestone in `docs/PLAN.md` is for; the next step is profiling
  where time goes (translation vs slow-path entries vs block exits) before
  changing the engine.
- Known issue (2027-01-02): `busybox sort` on a 1.2 MB input stops with a
  guest fault (write to an unmapped heap address right after a `brk` growth);
  the memory layer passes the same sequence in isolation, so the fault path
  of the JIT is the first suspect. Not covered by `tests/busybox.sh` (which
  uses small inputs).
