# Plan

## What vane is

An embeddable engine that runs arm64 Linux programs in user mode on arm64
hosts that have no hypervisor (iPhones and iPads), and on Linux and macOS for
development. It is not a virtual machine: there is no guest kernel, no guest
MMU and no devices. vane emulates the Linux system-call interface, gives each
guest process a private address space of its own (software page tables over a
host arena), and translates guest code with an arm64-to-arm64 JIT that copies
instructions and rewrites only what touches the machine.

## Shape

    app (vane-run, vane-ffi, anyone's)
      |  C API (include/vane.h), Rust API
    vane-abi        Linux ABI: syscalls, fd table, rootfs, process startup, ELF env
      |  host primitives (open/read/write, clock, random, host memory, JIT memory)
    vane-host       Linux | Darwin (macOS, iOS)
      |
    vane-jit        decoder, translator, software TLB, code cache, dispatcher
      |
    vane-core       arena, guest page tables, VMAs, ELF loader, CPU state

The CPU backend is an interface: v0.1 ships the JIT backend only; an
interpreter backend (for iOS launches without a debugger) is planned and will
slot in behind the same dispatcher.

## Milestones

| # | Milestone | Status |
|---|---|---|
| 0 | Repository, decisions, design docs, C API draft, workspace, CI skeleton | 2027-01-02 |
| 1 | **v0.1 — static ELF**: ELF loader, guest memory, JIT (decoder, TLB, slow path, dispatcher), Linux syscalls, Linux + Darwin hosts, C API, guest tests + busybox, CI matrix, XCFramework script, benchmarks | Done (single process, single thread); known issues: see docs/BENCH.md |
| 2 | Dynamic linking: PT_INTERP, ld-musl/ld.so startup, file-backed mmap, more syscalls | Not started |
| 3 | Processes: fork (COW page tables), execve, wait4, pipes, more signals; a shell with builtins and applets | Not started |
| 4 | Threads and concurrency: clone, futex, TLS per thread, signal delivery to threads, preemption check at backward branches | Not started |
| 5 | Speed: in-block calls and returns (host BL/RET pairing), inline indirect-branch lookup at the site, chaining, `ic ivau` without exit, SP in a register, multi-thread code cache | Not started |
| 6 | Interpreter backend; iOS sample app; Swift package | Not started |

## v0.1 syscall surface

Enough for musl static programs and busybox's basic applets; every syscall not
listed returns `-ENOSYS` and is logged:

`read write readv writev pread64 pwrite64 close lseek newfstatat fstat
openat getdents64 mkdirat unlinkat renameat faccessat readlinkat getcwd chdir
brk mmap munmap mprotect mremap madvise msync exit exit_group set_tid_address
set_robust_list getpid getppid gettid getuid geteuid getgid getegid getgroups
uname prlimit64 getrlimit setrlimit sched_getaffinity sched_yield sysinfo
getrandom clock_gettime clock_getres clock_nanosleep nanosleep gettimeofday
ioctl fcntl dup dup3 pipe2 umask prctl rt_sigaction rt_sigprocmask
sigaltstack rt_sigreturn kill tgkill tkill restart_syscall futex rseq
setitimer getitimer times truncate ftruncate fsync fdatasync utimensat`

The exact list lives in `crates/vane-abi/src/syscall.rs` and grows as the
guest tests need it; the rule is that every syscall in the list has a test
that runs native and on vane and compares output byte for byte.
