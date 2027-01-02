# Design

How vane is put together, and why it is shaped this way. `PLAN.md` has the
milestones, `DECISIONS.md` the choices made before coding, `PROVENANCE.md` the
sources.

## What vane runs

One kind of guest: an **arm64 Linux program**. Same instruction set as the
host (an iPhone, a Mac or an arm64 Linux box). vane provides the part of Linux
a program in user mode can see: the ELF loader's job (mappings, stack, auxv),
the system-call ABI, signals and threads (later milestones), and the process
model. It provides no hardware: no kernel, no devices, no interrupt
controller, no stage-1 page table.

v0.1 runs one static ELF, single-threaded, to its exit status.

## Where crate's time goes, and what vane does instead

crate's `PLAN.md` (§Speed) and `DESIGN.md` publish where its JIT's time goes.
That list is the starting point for vane's design; each row is either a cost
vane does not have by construction, or one it inherits and answers.

| crate's documented cost | vane |
|---|---|
| Stage-1 MMU emulation: TLB refills were 15% of a compile, mostly page walks; a walk cache for the 64 most recent 2 MiB regions | No guest MMU. The host MMU maps vane's **arena** and does the real translation for free. A vane page-table lookup happens only in the slow path: one probe in an open-addressed table, no descriptor walks. |
| TLB maintenance across CPUs: TLBI shootdowns, generation counters, kicks | One thread in v0.1. Later: each address space has an epoch; a thread's TLB entries are valid only for its current epoch, and invalidation bumps it locally. No IPIs. |
| Exits: a syscall or exception leaves translated code for Rust (`spawns 3–5%`) | Syscalls do too, by design: a block ends at `svc` and the dispatcher handles it. v0.1 only pays this; v0.2 turns `svc` into a direct call (see below). |
| Translator speed: decode, emit, install (`boot 4–7%`, `node -e 3–5%`) | No IR and no full decode. One pass classifies each word: pure instructions are copied verbatim after a register-usage check; only instructions that touch the machine emit code. |
| Indirect branches looked up in a jump cache stub (`awk 8–12%`) | v0.1: a direct-mapped lookup in the dispatcher. v0.2: lookup at the site (per-site inline cache), as crate does. |
| A return-address stack for `RET` (`1–4%`) | Calls and returns leave the block in v0.1. Later, calls become host `BL` inside the block, so the CPU's own return predictor works; a software return stack on top is a later measured step. |
| `IC IVAU` without an exit (`node -e 6%`) | `ic ivau Xt` is rewritten to a runtime call that drops the guest page's blocks. v0.1 does it through the dispatcher; later a per-page "translated" bit caught in the store TLB will make stores to translated pages exit. |
| Exit-request check at backward branches (`loops 0–5%`) | v0.1 has no preemption. When signals and threads come: one load-and-test of a per-thread flag at backward branches. |
| Guest `SP` and its page address kept in registers within a block (`gcc/spawn 3–6%`) | v0.1: guest SP lives in state (host SP is the state pointer); instructions naming SP are rewritten with a scratch register. Later: a dedicated host register per block. |
| Code cache shared by CPUs (`boot 5–8%`) | One cache per address space by construction, shared by its threads (with the invalidation rules written down when threads land). |
| An optimizing second tier for hot code (`1.8× → ~1.5×`, a guess) | Not planned for v0.1. In a same-ISA copy engine pure instructions are already the host's own instructions; a second tier could only rewrite memory paths, which are already the fast-path design below. |
| Guest memory mapped by the host MMU (shelved: 47-bit guest VA does not fit, iPhone VA budget) | Necessarily shelved here too, for the same reason: an iOS app gets about 7.5 GiB of VA, a guest sees a 48-bit space. Guest VAs are vane's software; the host arena is 512 MiB of host VA by default. |
| Translated code runs about 1.8× native in a compile | Compute in vane is copied host code (≈1×). Overhead moves to loads/stores (inline TLB check, ~6 instructions) and block exits. `vane-bench` records where it actually lands. |

## The address space

Guest virtual addresses are 48-bit and belong to vane. Each guest process has
an `AddressSpace`:

- **Arena** — host memory, reserved `PROT_NONE` and committed a page at a time
  (`vane-host`). A frame is 4 KiB. Frames are handed out from a free list;
  freeing decommits. The arena is the only host VA guest memory uses.
- **Page table** — `HashMap<vpn, Pte>` where `Pte { frame: u32, perms: u8 }`.
  A probe in the slow path only. `perms` is R/W/X; a store to a page without
  W faults; X is checked when translating code from the page.
- **VMAs** — a `BTreeMap<start, Vma { end, perms, kind }>` with `kind`:
  anonymous, or file-backed (private or shared) with a host fd, offset and the
  file's remaining reference. `mmap`, `mprotect`, `munmap`, `mremap`, `brk`
  and demand paging work on VMAs: a missing PTE is faulted in from the VMA
  (zero frame, or `pread` from the file). Write-faults on private file pages
  copy the frame. Copy-on-write for `fork` will be one more PTE flag.

Address-space layout v0.1: ELF at its `p_vaddr` (ET_EXEC) or a bias near
`0x20_0000_0000` (ET_DYN); `mmap` grows down from `0x7f00_0000_0000`; the
stack is 8 MiB ending at `0x7fff_f000_0000`; `brk` starts at the end of the
gap after the last PT_LOAD.

Path resolution for the guest's files is a separate, simpler space: a host
directory is the guest's `/`, and `..` cannot leave it.

## The software TLB and the register convention

While translated code runs, guest registers live in the host's registers of
the same number: `X0–X14`, `X19–X30` and `V0–V31` are the guest's, and `NZCV`
is the host's. The exceptions:

- `X15–X17` are **scratch**. Their guest values live in state and are written
  through: an instruction naming one loads it first and stores it back after.
  This is what gives the load/store fast paths three free registers.
- `X18` is the platform register on Darwin (the kernel may clobber it) so the
  guest's `X18` lives in state and instructions naming it are rewritten to
  borrow a register.
- `SP` is the **state pointer**: host `SP` points at `CpuState`, so a spill is
  `STP Xn, Xm, [SP, #off]` and every field is one immediate away. The guest's
  SP is a field, and instructions naming SP are rewritten like X18.

### Identity mode (guest VA == host VA)

`vane-run` and anything built on `ProcessOptions` try an **identity address
space** first (`AddressSpace::new_identity`): one host reservation
`[0x40_0000, 0x8000_0000)` taken with a hint (never `MAP_FIXED`), so the
static ET_EXEC images we run keep their link addresses. Inside the window
guest pages are host pages: VMAs and their permissions are backed by host
anonymous mappings, `mprotect`, `munmap`, `brk` and file mappings act on the
host pages directly (file mappings are read in eagerly), and the frame arena,
page table and software TLB are not used. `lookup` derives the page from the
VMA, `deliver` faults stay with the process model of v0.1.

In this mode the translator emits **guest memory instructions without any
check**: `p[rd]` for base+offset forms is the guest's own `LDR/STR` at its
own address, pairs/atomics/structured SIMD are emitted with Rn replaced by
the computed address (and an address-carrying borrow only when an operand
would alias it). `SP`-relative and `X18`-named forms still go through the
usual rewrite (guest SP lives in the state). `VANE_MEM=tlb` forces the framed
space (software TLB), and hosts where the window cannot be reserved (the
Darwin runner: `__PAGEZERO` covers the low 4 GiB) fall back to it
automatically. A guest fault in translated code is reported by the host
SIGSEGV reporter and ends the process with 139, matching v0.1's no-signals
model.

`CpuState` sits directly above two TLB tables in one allocation per thread:

    [ SP - 2*TABLE - 4096, SP - 2*TABLE )   vector save area, misc
    [ SP - 2*TABLE, SP - TABLE )            store TLB   (2048 entries)
    [ SP - TABLE, SP )                      load TLB    (2048 entries)
    [ SP, SP + 0x200 )                      CpuState (X0..X30, fields)

An entry is `{ tag: u64, delta: u64 }`: `tag` is the guest page base
(`vpn << 12`), `delta = host_page - guest_page`. Load slot `j` lives at
`SP - 16*(j + 1)` and store slot `j` at `SP - 16*(j + TLB_ENTRIES + 1)`; the
extra slot is what lets load slot 0 be a real slot just below the state. A
hit is:

    ubfx  s1, last, #12, #52          ; vpn of the access's last byte
    ubfx  s2, s1,   #11, #41          ; vpn >> 11
    add   s1, s1, s2
    add   s1, s1, s2, lsr #11         ; + vpn >> 22
    ubfx  s1, s1,   #0,  #11          ; slot (0..2047)
    add   s1, s1, #1                  ; + 2049 for the store table
    sub   s1, sp, s1, lsl #4          ; &slot
    ldp   s2, s3, [s1]                ; tag, delta
    and   s1, addr, #~0xfff
    cmp   s2, s1
    b.ne  cold
    ldr   wt, [addr, s3]              ; the guest's own access, at the host address

Entries are indexed by a **fold of the vpn**, `(vpn + (vpn >> 11) +
(vpn >> 22)) & 2047`, taken from the page of the access's **last byte**
(`addr + size - 1`) while the tag is compared with the page of its **first**:
an access that crosses a page can then never hit, because adjacent pages
always land in different slots (the fold never maps `vpn` and `vpn + 1` to the
same slot) and one slot holds one tag. Indexing by the low 11 vpn bits alone
is not enough: a stack page and a buffer page whose numbers differ only above
bit 23 then share a slot and evict each other on every access, which turns a
byte loop into a slow-path call per byte. The vector save area below both
tables holds `Q0–Q31` when translated code leaves for Rust (Rust may clobber
every caller-saved vector register).

A load checks the load table, a store the store table; filling an entry is the
slow path's job, so a TLB hit never needs a permission check: the entry's
existence is the permission.

## Blocks, exits, and the dispatcher

A block is translated from one guest PC up to (not including) the first
instruction that leaves it: any branch, `svc`, a system-register instruction
the dispatcher emulates, a page boundary, or 128 instructions. A block never
crosses a 4 KiB guest page, so dropping a page's blocks is exact.

Every block exit stores the exit reason (and, for branches, the next PC) in
the state and jumps to the shared epilogue, which saves the guest GPRs and
flags. A **branch** exit then consults the **jump cache** — a direct-mapped
table of 16 384 `{ tag, target }` entries at a fixed offset above the state,
keyed by `pc ^ (pc >> 16) ^ (pc >> 32)` so PCs a power of two apart do not
always collide, with the low 16 bits of a generation counter in the tag's top
bits. On a hit the epilogue reloads the guest's flags, GPRs and (when
`fp_flag` is set) vectors from the state and branches straight into the
target block: the dispatcher is not called and the host call frame stays
untouched. On a miss, or for any other exit reason, it restores the host
callee-saved registers and returns to Rust; the dispatcher translates the
block, inserts it into the jump cache with the current generation and records
it in the block table. Dropping translations bumps the generation (clearing
the 256 KiB table only when the 16-bit counter wraps), so a stale entry can
never be entered. The first entry of a run still goes through the trampoline;
after that every branch that reaches a translated block chains in generated
code.

Every block ends by storing the guest registers back to `CpuState` (a fixed
sequence shared by all blocks, the **epilogue** at the start of the code
region) and jumps there with an exit reason in state: `BRANCH` (with the next
PC), `SYSCALL`, `SYSTEM` (one instruction for the dispatcher to emulate),
`FAULT`, or `UNSUPPORTED` (with the instruction word, for diagnostics). The
**trampoline** at the region start is the other end: it saves the host's
callee-saved registers, sets `SP` to the state, restores guest `NZCV`, the
vectors and the GPRs, and jumps to the block's entry.

The dispatcher is the Rust loop around `trampoline`/`epilogue`: read the exit
reason, do the thing, find the next block, enter again. Finding a block is a
direct-mapped table of 65536 `{ guest_pc, code }` pairs (v0.1); a miss
translates the block. Blocks are kept in a map per guest PC and a list per
guest page; dropping a page clears its blocks. The bump allocator for code is
reset when the region (default 32 MiB, at most 128 MiB) fills, which drops all
blocks.

What a block emits for the instruction classes that are not copied verbatim:

- **Loads and stores** — all integer, FP/SIMD, pair, literal, exclusive and
  LSE-atomic forms — go through one emitter: compute the effective address
  (addressing mode written out), the fast-path check above with the access's
  size, then the original guest instruction with its base register replaced by
  a scratch holding the host address (so every size, sign, ordering and
  atomicity stays the host's own instruction), then writeback (`pre`/`post`
  index) as an add on the guest base register. Prefetch instructions become
  `NOP`. When an instruction names `X15–X17`, needs more scratch than is free,
  or names `X18`/`SP`, the emitter wraps it in a save/restore envelope that
  borrows registers from `X19–X29` into four dedicated state slots.
- **PC-relative** — `ADR`, `ADRP`, `LDR` literal: the value or address is a
  translation-time constant (the block's guest PC is known), materialised with
  `MOVZ`/`MOVK`.
- **Branches** — `B`, `BL`, `B.cond`, `CBZ/CBNZ`, `TBZ/TBNZ` evaluate the
  condition natively and exit with the next PC; `BR/BLR/RET` read the target
  from state. (`BL` writes the guest's `X30` first.)
- **`SVC #0`** — exit `SYSCALL` with the PC after the instruction.
- **System registers** — `TPIDR_EL0` reads and writes become a load/store of
  the `tls` field; `CTR_EL0` (with DIC and IDC cleared, so libc always issues
  `ic ivau` when it flushes code) and `DCZID_EL0` (DZP=1, no `dc zva`) are
  constants; `NZCV`, `FPCR`, `FPSR` are copied; `CNTVCT`, `CNTFRQ`, `IC IVAU`
  and anything unknown exit `SYSTEM` for the dispatcher. `WFI`/`WFE` and
  `DC CVAU` become `NOP`.
- **`X18`-naming instructions** — any class — are rewritten with a borrowed
  register.

## The slow path

One **slow stub** per region, generated with the trampoline and epilogue. Each
fast-path check's `b.ne cold` branches to a 12-byte site stub that forms the
address of its 32-byte `SiteDesc { insn, kind, guest_pc, retry, done }`
(`ADRP`+`ADD`) and branches to the slow stub. The stub saves every guest GPR,
the flags and all 32 vectors to state (exactly the epilogue's saves), calls
the Rust helper `vane_slow_helper(state, desc)`, and branches to the address
the helper left in `state.slow_resume`; a zero return from the helper means a
fault, and the stub goes to the epilogue with the reason the helper set.

The helper decodes the instruction again (same decoder), computes the
effective address, and walks the page table through the `AddressSpace`:

- **Single page, permitted** (or faulted in from the VMA): fill the entry (or
  entries: load and store) and return the fast path's `retry` — the guest's
  own instruction executes natively with the TLB hot.
- **Crossing a page** (rare, unaligned): perform the access itself, byte-wise
  across frames, write the result and any writeback into state, return `done`.
  Composite accesses that cannot be performed byte-wise (atomics, structured
  SIMD) are an error in v0.1.
- **Not permitted or unmapped**: set exit reason `FAULT` with the faulting
  address and return zero; the dispatcher reports it and ends the process with
  signal 11.

v0.1 performs crossing accesses and faults here; the common case (fill and
retry) leaves the semantics to copied native code.

## System calls and the host

`vane-abi` owns the Linux arm64 ABI: the syscall table (numbers from
`asm-generic/unistd.h`), the Linux structures the guest expects (`struct stat`
is the arm64 one, `linux_dirent64`, `utsname`, `timespec`, ...), the fd table,
the rootfs, the process (pid, brk, TLS, anonymous mmap base) and the auxv.
Syscall results follow arm64: return in `X0`, `-errno` in `-4095..-1` on error.

`vane-host` is the layer under it — the same calls on both hosts, different
syscalls underneath:

| primitive | Linux | Darwin |
|---|---|---|
| open/read/write/pread/pwrite/lseek/close | libc, same errno numbers as the guest | libc, **flags and errno translated** (Linux O_* → Darwin O_*, Darwin errno → Linux errno) |
| stat | libc `stat` → guest `struct stat` | libc `stat` → guest `struct stat` |
| clock, random, sleep | libc | libc |
| arena reserve/commit | `mmap(PROT_NONE)` / `mprotect` | same |
| JIT memory | `memfd_create` + two mappings (RW alias, RX alias) | one `mmap(RWX)` (non-hardened) or the app's region on iOS |

`getdents64` is vane's own on both hosts (entries from `read_dir`, sorted by
name), so directory listings are identical everywhere. On Linux "pass through"
means the host primitives are the host libc's own; the guest-visible
semantics are still vane's.

There is no vDSO (`AT_SYSINFO_EHDR` is not in the auxv) and `AT_HWCAP` is 0:
libc takes baseline paths, everything reaches vane as syscalls.

## Starting a program

`vane-abi`'s loader parses the ELF (ET_EXEC or ET_DYN), maps each PT_LOAD as
a VMA, copies `p_filesz` and zeroes the rest, picks a bias for ET_DYN, then
builds the stack: the strings, `auxv`, `envp`, `argv`, `argc`; `AT_PHDR`,
`AT_PHENT`, `AT_PHNUM`, `AT_PAGESZ`, `AT_ENTRY`, `AT_RANDOM`, `AT_PLATFORM`
("aarch64"), `AT_HWCAP = 0`, `AT_EXECFN`. `X0–X30` are zero, `SP` is the
aligned stack top, `PC` is the entry.

## The C API and iOS

`include/vane.h` is the C API (draft v0): `vane_config` describes a run (root
directory, program, args, env, JIT region, console callbacks, exit callback);
`vane_process` is a created run; `vane_process_run` blocks until the guest
exits. Errors are `vane_status`; `vane_last_error()` is per thread; a panic in
Rust never crosses the boundary. The console callbacks replace host stdio when
set.

On iOS an app cannot make memory executable by itself; as in crate, an app
has a debugger prepare a region and passes it with `vane_config_set_jit_region`
(executable alias and writable alias). On Linux and macOS vane maps its own.
`tools/xcframework.sh` builds `Vane.xcframework` (device, simulator, macOS)
with `include/vane.h` and a module map (`import Cvane`).

## Testing and benchmarks

- **Guest tests**: static musl programs in `tests/guest/`, one per syscall
  area, a printf+malloc stress, a compute test (integer, FP, memcpy/memmove/
  memset, qsort). `run.sh` builds them, runs each natively on the arm64 Linux
  host to record the expected output, then runs each on `vane-run` and diffs
  byte for byte and exit status.
- **busybox**: a pinned static busybox (musl) downloaded at test time; a
  fixed list of applets run native and on vane; the same comparison.
- **Darwin backend**: CI on macOS arm64 downloads the guest binaries and the
  expected output produced on the Linux arm64 runner and runs them through
  vane, since a macOS host cannot run a Linux ELF natively.
- **C API**: `tools/vane-c-test` links `libvane.a`, runs a guest through the
  API with console callbacks, and checks the captured output.
- **Decoder tests**: every encoding class the decoder claims is checked
  against assembler output (binutils), so a wrong mask fails a unit test, not
  a guest.
- **Benchmarks**: `vane-bench` runs a guest benchmark native (on the Linux
  arm64 host) and on vane: syscall round-trips, an integer loop, an FP loop, a
  memory copy, and process startup. CI records the numbers in the job summary
  and as an artifact; no thresholds.

## Limits of v0.1

Single guest process, single thread; static ELFs only; no signals (a fault
ends the process with 139); no `fork`/`exec`; no vDSO; cross-page atomics and
structured SIMD load/store are a fault;
`FPCR`/`FPSR` are not saved across exits; `AT_HWCAP` is 0.
