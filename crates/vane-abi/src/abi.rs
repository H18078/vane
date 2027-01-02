// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Linux arm64 ABI constants and guest-visible structures. Errno numbers are
//! Linux's on every host.

#![allow(dead_code)]

pub const AT_FDCWD: i32 = -100;
pub const AT_SYMLINK_NOFOLLOW: i32 = 0x100;
pub const AT_REMOVEDIR: i32 = 0x200;
pub const AT_EMPTY_PATH: i32 = 0x1000;

/// `tv_nsec` markers of `utimensat` (Linux encoding, as guests pass them).
pub const UTIME_NOW: i64 = 0x3fff_ffff;
pub const UTIME_OMIT: i64 = 0x3fff_fffe;

// Linux errno values (arm64).
pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const ESRCH: i32 = 3;
pub const EINTR: i32 = 4;
pub const EIO: i32 = 5;
pub const ENXIO: i32 = 6;
pub const E2BIG: i32 = 7;
pub const ENOEXEC: i32 = 8;
pub const EBADF: i32 = 9;
pub const ECHILD: i32 = 10;
pub const EAGAIN: i32 = 11;
pub const ENOMEM: i32 = 12;
pub const EACCES: i32 = 13;
pub const EFAULT: i32 = 14;
pub const EBUSY: i32 = 16;
pub const EEXIST: i32 = 17;
pub const EXDEV: i32 = 18;
pub const ENODEV: i32 = 19;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const EINVAL: i32 = 22;
pub const ENFILE: i32 = 23;
pub const EMFILE: i32 = 24;
pub const ENOTTY: i32 = 25;
pub const ETXTBSY: i32 = 26;
pub const EFBIG: i32 = 27;
pub const ENOSPC: i32 = 28;
pub const ESPIPE: i32 = 29;
pub const EROFS: i32 = 30;
pub const EPIPE: i32 = 32;
pub const ERANGE: i32 = 34;
pub const ENAMETOOLONG: i32 = 36;
pub const ENOSYS: i32 = 38;
pub const ENOTEMPTY: i32 = 39;
pub const ELOOP: i32 = 40;
pub const EOPNOTSUPP: i32 = 95;
pub const EAFNOSUPPORT: i32 = 97;
pub const ECONNRESET: i32 = 104;
pub const ETIMEDOUT: i32 = 110;
pub const ENOTSUP: i32 = 95;

// Syscall numbers (asm-generic, arm64).
pub mod nr {
    pub const GETCWD: u64 = 17;
    pub const DUP: u64 = 23;
    pub const DUP3: u64 = 24;
    pub const FCNTL: u64 = 25;
    pub const IOCTL: u64 = 29;
    pub const MKDIRAT: u64 = 34;
    pub const UNLINKAT: u64 = 35;
    pub const RENAMEAT: u64 = 38;
    pub const STATFS: u64 = 43;
    pub const FSTATFS: u64 = 44;
    pub const TRUNCATE: u64 = 45;
    pub const FTRUNCATE: u64 = 46;
    pub const FACCESSAT: u64 = 48;
    pub const CHDIR: u64 = 49;
    pub const FCHDIR: u64 = 50;
    pub const OPENAT: u64 = 56;
    pub const CLOSE: u64 = 57;
    pub const PIPE2: u64 = 59;
    pub const GETDENTS64: u64 = 61;
    pub const LSEEK: u64 = 62;
    pub const READ: u64 = 63;
    pub const WRITE: u64 = 64;
    pub const READV: u64 = 65;
    pub const WRITEV: u64 = 66;
    pub const PREAD64: u64 = 67;
    pub const PWRITE64: u64 = 68;
    pub const READLINKAT: u64 = 78;
    pub const NEWFSTATAT: u64 = 79;
    pub const FSTAT: u64 = 80;
    pub const FSYNC: u64 = 82;
    pub const UTIMENSAT: u64 = 88;
    pub const FDATASYNC: u64 = 83;
    pub const PERSONALITY: u64 = 92;
    pub const EXIT: u64 = 93;
    pub const EXIT_GROUP: u64 = 94;
    pub const SET_TID_ADDRESS: u64 = 96;
    pub const FUTEX: u64 = 98;
    pub const SET_ROBUST_LIST: u64 = 99;
    pub const NANOSLEEP: u64 = 101;
    pub const CLOCK_GETTIME: u64 = 113;
    pub const CLOCK_GETRES: u64 = 114;
    pub const CLOCK_NANOSLEEP: u64 = 115;
    pub const SCHED_GETAFFINITY: u64 = 123;
    pub const SCHED_YIELD: u64 = 124;
    pub const RESTART_SYSCALL: u64 = 128;
    pub const KILL: u64 = 129;
    pub const TKILL: u64 = 130;
    pub const TGKILL: u64 = 131;
    pub const SIGALTSTACK: u64 = 132;
    pub const RT_SIGACTION: u64 = 134;
    pub const RT_SIGPROCMASK: u64 = 135;
    pub const RT_SIGRETURN: u64 = 139;
    pub const SETPRIORITY: u64 = 140;
    pub const GETPRIORITY: u64 = 141;
    pub const TIMES: u64 = 153;
    pub const SETPGID: u64 = 154;
    pub const GETPGID: u64 = 155;
    pub const SETSID: u64 = 157;
    pub const GETGROUPS: u64 = 158;
    pub const UNAME: u64 = 160;
    pub const GETRLIMIT: u64 = 163;
    pub const SETRLIMIT: u64 = 164;
    pub const GETRUSAGE: u64 = 165;
    pub const UMASK: u64 = 166;
    pub const PRCTL: u64 = 167;
    pub const GETTIMEOFDAY: u64 = 169;
    pub const GETPID: u64 = 172;
    pub const GETPPID: u64 = 173;
    pub const GETUID: u64 = 174;
    pub const GETEUID: u64 = 175;
    pub const GETGID: u64 = 176;
    pub const GETEGID: u64 = 177;
    pub const GETTID: u64 = 178;
    pub const SYSINFO: u64 = 179;
    pub const BRK: u64 = 214;
    pub const MUNMAP: u64 = 215;
    pub const MREMAP: u64 = 216;
    pub const CLONE: u64 = 220;
    pub const EXECVE: u64 = 221;
    pub const MMAP: u64 = 222;
    pub const FADVISE64: u64 = 223;
    pub const MPROTECT: u64 = 226;
    pub const MSYNC: u64 = 227;
    pub const MADVISE: u64 = 233;
    pub const WAIT4: u64 = 260;
    pub const PRLIMIT64: u64 = 261;
    pub const RENAMEAT2: u64 = 276;
    pub const GETRANDOM: u64 = 278;
    pub const STATX: u64 = 291;
    pub const RSEQ: u64 = 293;
    pub const CLOSE_RANGE: u64 = 436;
}

// Linux open flags (arm64, asm-generic).
pub mod oflag {
    pub const O_ACCMODE: i32 = 3;
    pub const O_RDONLY: i32 = 0;
    pub const O_WRONLY: i32 = 1;
    pub const O_RDWR: i32 = 2;
    pub const O_CREAT: i32 = 0x40;
    pub const O_EXCL: i32 = 0x80;
    pub const O_TRUNC: i32 = 0x200;
    pub const O_APPEND: i32 = 0x400;
    pub const O_NONBLOCK: i32 = 0x800;
    pub const O_DSYNC: i32 = 0x1000;
    pub const O_DIRECT: i32 = 0x4000;
    pub const O_DIRECTORY: i32 = 0x10000;
    pub const O_NOFOLLOW: i32 = 0x20000;
    pub const O_NOATIME: i32 = 0x40000;
    pub const O_CLOEXEC: i32 = 0x80000;
    pub const O_SYNC: i32 = 0x101000;
    pub const O_PATH: i32 = 0x200000;
}

pub mod mman {
    pub const PROT_READ: u8 = 1;
    pub const PROT_WRITE: u8 = 2;
    pub const PROT_EXEC: u8 = 4;
    pub const MAP_SHARED: u32 = 0x01;
    pub const MAP_PRIVATE: u32 = 0x02;
    pub const MAP_FIXED: u32 = 0x10;
    pub const MAP_ANONYMOUS: u32 = 0x20;
    pub const MAP_FIXED_NOREPLACE: u32 = 0x100000;
    pub const MREMAP_MAYMOVE: u32 = 1;
    pub const MREMAP_FIXED: u32 = 2;
    pub const MADV_DONTNEED: u32 = 4;
}

// Auxv keys.
pub mod at {
    pub const NULL: u64 = 0;
    pub const PHDR: u64 = 3;
    pub const PHENT: u64 = 4;
    pub const PHNUM: u64 = 5;
    pub const PAGESZ: u64 = 6;
    pub const BASE: u64 = 7;
    pub const FLAGS: u64 = 8;
    pub const ENTRY: u64 = 9;
    pub const UID: u64 = 11;
    pub const EUID: u64 = 12;
    pub const GID: u64 = 13;
    pub const EGID: u64 = 14;
    pub const PLATFORM: u64 = 15;
    pub const HWCAP: u64 = 16;
    pub const SECURE: u64 = 23;
    pub const RANDOM: u64 = 25;
    pub const HWCAP2: u64 = 26;
    pub const EXECFN: u64 = 31;
}

/// The guest's `struct stat` (asm-generic, 64-bit), 128 bytes.
pub fn stat_bytes(m: &vane_host::Meta) -> [u8; 128] {
    let mut b = [0u8; 128];
    b[0..8].copy_from_slice(&m.dev.to_le_bytes());
    b[8..16].copy_from_slice(&m.ino.to_le_bytes());
    b[16..20].copy_from_slice(&m.mode.to_le_bytes());
    b[20..24].copy_from_slice(&m.nlink.to_le_bytes());
    b[24..28].copy_from_slice(&m.uid.to_le_bytes());
    b[28..32].copy_from_slice(&m.gid.to_le_bytes());
    b[32..40].copy_from_slice(&m.rdev.to_le_bytes());
    b[48..56].copy_from_slice(&(m.size as u64).to_le_bytes());
    b[56..60].copy_from_slice(&(m.blksize as i32).to_le_bytes());
    b[64..72].copy_from_slice(&(m.blocks as u64).to_le_bytes());
    b[72..80].copy_from_slice(&(m.atime as u64).to_le_bytes());
    b[80..88].copy_from_slice(&(m.atime_ns as u64).to_le_bytes());
    b[88..96].copy_from_slice(&(m.mtime as u64).to_le_bytes());
    b[96..104].copy_from_slice(&(m.mtime_ns as u64).to_le_bytes());
    b[104..112].copy_from_slice(&(m.ctime as u64).to_le_bytes());
    b[112..120].copy_from_slice(&(m.ctime_ns as u64).to_le_bytes());
    b
}

/// `struct utsname`: six 65-byte fields.
pub fn utsname_bytes() -> [u8; 390] {
    let mut b = [0u8; 390];
    let fields: [&[u8]; 6] = [
        b"Linux",
        b"vane",
        b"6.6.0-vane",
        b"#1 SMP vane",
        b"aarch64",
        b"(none)",
    ];
    for (i, f) in fields.iter().enumerate() {
        b[i * 65..i * 65 + f.len()].copy_from_slice(f);
    }
    b
}

/// `struct sysinfo` as the arm64 kernel lays it out.
pub fn sysinfo_bytes(uptime_s: i64, totalram: u64, freeram: u64) -> [u8; 112] {
    let mut b = [0u8; 112];
    b[0..8].copy_from_slice(&uptime_s.to_le_bytes());
    b[32..40].copy_from_slice(&totalram.to_le_bytes());
    b[40..48].copy_from_slice(&freeram.to_le_bytes());
    b[80..82].copy_from_slice(&1u16.to_le_bytes()); // procs
    b[88..96].copy_from_slice(&totalram.to_le_bytes()); // totalhigh
    b[96..104].copy_from_slice(&freeram.to_le_bytes()); // freehigh
    b[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
    b
}

pub fn timespec_bytes(sec: i64, nsec: i64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..8].copy_from_slice(&sec.to_le_bytes());
    b[8..16].copy_from_slice(&nsec.to_le_bytes());
    b
}

pub fn timeval_bytes(sec: i64, usec: i64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..8].copy_from_slice(&sec.to_le_bytes());
    b[8..16].copy_from_slice(&usec.to_le_bytes());
    b
}

pub fn uid_from_ns(ns: u64) -> (i64, i64) {
    ((ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_layout() {
        let m = vane_host::Meta {
            dev: 1,
            ino: 2,
            mode: 0o100644,
            nlink: 1,
            uid: 0,
            gid: 0,
            rdev: 0,
            size: 42,
            blksize: 4096,
            blocks: 8,
            atime: 100,
            atime_ns: 1,
            mtime: 200,
            mtime_ns: 2,
            ctime: 300,
            ctime_ns: 3,
        };
        let b = stat_bytes(&m);
        assert_eq!(u64::from_le_bytes(b[0..8].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(b[48..56].try_into().unwrap()), 42);
        assert_eq!(u64::from_le_bytes(b[88..96].try_into().unwrap()), 200);
        assert_eq!(u32::from_le_bytes(b[16..20].try_into().unwrap()), 0o100644);
    }
}
