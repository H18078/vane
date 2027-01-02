# Provenance

vane is written from public specifications only, as crate is.

## Sources

- **Arm Architecture Reference Manual for A-profile** (A64 instruction encodings,
  condition flags, system registers).
- **Arm 64-bit ABI (AAPCS64)** for the register and stack conventions.
- **Linux kernel UAPI headers**, public:
  `include/uapi/asm-generic/{unistd,errno,fcntl,stat,auxvec,prctl,sysinfo,ioctl,mman}.h`
  and `arch/arm64/include/uapi/asm/{unistd,param,elf}.h`,
  `Documentation/arch/arm64/elf_hwcaps.rst`, and the arm64 ELF ABI.
- **Darwin / iOS**: man pages and public headers (`sys/mman.h`, `sys/stat.h`,
  `errno.h`, `sys/icache.h`, `libkern/arm/thread_status.h`) and the documented
  arm64 register conventions (x18 platform register, AAPCS64 for Darwin).
- **musl libc** (public, MIT): read to learn what the kernel ABI is expected to
  provide (auxv, TLS, startup syscalls). Nothing is copied.
- **crate** (github.com/oneamendez/crate, MPL-2.0): `README.md`,
  `docs/PLAN.md`, `docs/DESIGN.md` and `include/crate.h` were read for design
  study. No crate source code was copied into vane; its measurements are cited
  in `docs/DESIGN.md` as published.

## Dependencies

| Crate | License | Why |
|---|---|---|
| libc | MIT OR Apache-2.0 | host syscall wrappers |

Test-only binaries (static busybox) are downloaded at test time into the cache
directory and are not part of the repository or of the built library.
