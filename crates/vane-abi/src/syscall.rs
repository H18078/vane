// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Linux arm64 syscalls.

use crate::abi::*;
use crate::paths;
use crate::process::*;
use std::fs::File;
use std::os::unix::io::{AsRawFd, FromRawFd};
use vane_core::space::AddressSpace;
use vane_host::OpenFlags;
use vane_jit::decode::{decode, Kind, SysReg};
use vane_jit::{CpuState, Flow, SyscallOut, TlbAction};

pub fn handle(
    env: &mut ProcEnv,
    cpu: &mut CpuState,
    space: &mut AddressSpace,
    nr_: u64,
    args: [u64; 6],
) -> SyscallOut {
    if nr_ == nr::EXIT || nr_ == nr::EXIT_GROUP {
        if env.verbose {
            eprintln!("vane: syscall {} (exit) args={:#x?}", nr_, &args[..1]);
        }
        return SyscallOut::Flow(Flow::Exit((args[0] & 0xFF) as i32));
    }
    let out = match dispatch(env, cpu, space, nr_, args) {
        Ok(v) => SyscallOut::Ret(v),
        Err(e) => SyscallOut::Ret(-(e as i64)),
    };
    if env.verbose {
        let rv = match &out {
            SyscallOut::Ret(v) => *v,
            _ => 0,
        };
        // Log at most the first few arguments; syscalls have at most six.
        let mut a = [0u64; 3];
        a.copy_from_slice(&args[..3]);
        eprintln!(
            "vane: syscall {} ({:#x}, {:#x}, {:#x}) -> {}",
            nr_, a[0], a[1], a[2], rv
        );
    }
    out
}

fn dispatch(
    env: &mut ProcEnv,
    _cpu: &mut CpuState,
    space: &mut AddressSpace,
    n: u64,
    args: [u64; 6],
) -> Result<i64, i32> {
    use nr::*;
    match n {
        READ => {
            let fd = args[0] as i32;
            let ptr = args[1];
            let cnt = args[2] as usize;
            if cnt == 0 {
                env.fd_get(fd)?;
                return Ok(0);
            }
            let cnt = cnt.min(1 << 30);
            let mut buf = vec![0u8; cnt];
            let got = env.fd_read(fd, &mut buf)?;
            write_guest(space, ptr, &buf[..got])?;
            Ok(got as i64)
        }
        WRITE => {
            let fd = args[0] as i32;
            let ptr = args[1];
            let cnt = args[2] as usize;
            if cnt == 0 {
                env.fd_get(fd)?;
                return Ok(0);
            }
            let cnt = cnt.min(1 << 30);
            let mut buf = vec![0u8; cnt];
            read_guest(space, ptr, &mut buf)?;
            Ok(env.fd_write(fd, &buf)? as i64)
        }
        READV | WRITEV => {
            let fd = args[0] as i32;
            let iov = args[1];
            let iovcnt = (args[2] as usize).min(1024);
            let mut total = 0usize;
            let mut iovecs = vec![[0u8; 16]; iovcnt];
            for (i, slot) in iovecs.iter_mut().enumerate() {
                read_guest(space, iov + (i * 16) as u64, slot)?;
            }
            for slot in &iovecs {
                let base = u64::from_le_bytes(slot[0..8].try_into().unwrap());
                let len = u64::from_le_bytes(slot[8..16].try_into().unwrap()).min(1 << 30) as usize;
                if len == 0 {
                    continue;
                }
                if n == READV {
                    let mut buf = vec![0u8; len];
                    let got = env.fd_read(fd, &mut buf)?;
                    write_guest(space, base, &buf[..got])?;
                    total += got;
                    if got < len {
                        break;
                    }
                } else {
                    let mut buf = vec![0u8; len];
                    read_guest(space, base, &mut buf)?;
                    let put = env.fd_write(fd, &buf)?;
                    total += put;
                    if put < len {
                        break;
                    }
                }
            }
            Ok(total as i64)
        }
        PREAD64 => {
            let fd = args[0] as i32;
            let ptr = args[1];
            let cnt = (args[2] as usize).min(1 << 30);
            let off = args[3];
            let mut buf = vec![0u8; cnt];
            let got = env.fd_pread(fd, &mut buf, off)?;
            write_guest(space, ptr, &buf[..got])?;
            Ok(got as i64)
        }
        PWRITE64 => {
            let fd = args[0] as i32;
            let ptr = args[1];
            let cnt = (args[2] as usize).min(1 << 30);
            let off = args[3];
            let mut buf = vec![0u8; cnt];
            read_guest(space, ptr, &mut buf)?;
            Ok(env.fd_pwrite(fd, &buf, off)? as i64)
        }
        CLOSE => {
            env.fd_close(args[0] as i32)?;
            Ok(0)
        }
        LSEEK => env.fd_lseek(args[0] as i32, args[1] as i64, args[2] as i32),
        FSTAT => {
            let m = env.fd_meta(args[0] as i32)?;
            write_guest(space, args[1], &stat_bytes(&m))?;
            Ok(0)
        }
        NEWFSTATAT => {
            let dirfd = args[0] as i32;
            let path = read_cstring(space, args[1], 4096)?;
            let statbuf = args[2];
            let flags = args[3] as i32;
            if path.is_empty() {
                if flags & AT_EMPTY_PATH == 0 {
                    return Err(ENOENT);
                }
                let m = env.fd_meta(dirfd)?;
                write_guest(space, statbuf, &stat_bytes(&m))?;
                return Ok(0);
            }
            let (_g, host) = env.resolve(dirfd, &path)?;
            let m =
                vane_host::stat_bytes(&paths::host_bytes(&host), flags & AT_SYMLINK_NOFOLLOW == 0)?;
            write_guest(space, statbuf, &stat_bytes(&m))?;
            Ok(0)
        }
        UTIMENSAT => {
            let dirfd = args[0] as i32;
            let path_ptr = args[1];
            let times_ptr = args[2];
            let times: [(i64, i64); 2] = if times_ptr == 0 {
                [(0, UTIME_NOW), (0, UTIME_NOW)]
            } else {
                let mut b = [0u8; 32];
                read_guest(space, times_ptr, &mut b)?;
                let mut ts = [(0i64, 0i64); 2];
                for (i, t) in ts.iter_mut().enumerate() {
                    let o = i * 16;
                    t.0 = i64::from_le_bytes(b[o..o + 8].try_into().unwrap());
                    t.1 = i64::from_le_bytes(b[o + 8..o + 16].try_into().unwrap());
                }
                ts
            };
            if path_ptr == 0 {
                // futimens(fd): utimensat(fd, NULL, times).
                match &env.fd_get(dirfd)?.kind {
                    FdKind::File(f) => vane_host::set_times_fd(f.as_raw_fd(), times)?,
                    _ => return Err(EBADF),
                }
            } else {
                let path = read_cstring(space, path_ptr, 4096)?;
                let (_g, host) = env.resolve(dirfd, &path)?;
                vane_host::set_times(&paths::host_bytes(&host), times)?;
            }
            Ok(0)
        }
        OPENAT => {
            let dirfd = args[0] as i32;
            let path = read_cstring(space, args[1], 4096)?;
            let flags = args[2] as i32;
            let mode = args[3] as u32;
            Ok(do_openat(env, space, dirfd, path, flags, mode)? as i64)
        }
        GETDENTS64 => do_getdents(env, space, args[0] as i32, args[1], args[2] as usize),
        MKDIRAT => {
            let path = read_cstring(space, args[1], 4096)?;
            let (_g, host) = env.resolve(args[0] as i32, &path)?;
            vane_host::mkdir(&paths::host_bytes(&host), args[2] as u32)?;
            Ok(0)
        }
        UNLINKAT => {
            let path = read_cstring(space, args[1], 4096)?;
            let (_g, host) = env.resolve(args[0] as i32, &path)?;
            let flags = args[2] as i32;
            let hb = paths::host_bytes(&host);
            if flags & AT_REMOVEDIR != 0 {
                vane_host::rmdir(&hb)?;
            } else {
                vane_host::unlink(&hb)?;
            }
            Ok(0)
        }
        RENAMEAT | RENAMEAT2 => {
            let oldp = read_cstring(space, args[1], 4096)?;
            let newp = read_cstring(space, args[3], 4096)?;
            let (_g1, h1) = env.resolve(args[0] as i32, &oldp)?;
            let (_g2, h2) = env.resolve(args[2] as i32, &newp)?;
            vane_host::rename(&paths::host_bytes(&h1), &paths::host_bytes(&h2))?;
            Ok(0)
        }
        FACCESSAT => {
            let path = read_cstring(space, args[1], 4096)?;
            if path.is_empty() {
                env.fd_meta(args[0] as i32)?;
                return Ok(0);
            }
            let (_g, host) = env.resolve(args[0] as i32, &path)?;
            vane_host::stat_bytes(&paths::host_bytes(&host), true)?;
            Ok(0)
        }
        READLINKAT => {
            let path = read_cstring(space, args[1], 4096)?;
            let (_g, host) = env.resolve(args[0] as i32, &path)?;
            let target = vane_host::readlink(&paths::host_bytes(&host))?;
            let bufsiz = args[3] as usize;
            let n = target.len().min(bufsiz);
            write_guest(space, args[2], &target[..n])?;
            Ok(n as i64)
        }
        GETCWD => {
            let buf = args[0];
            let size = args[1] as usize;
            let mut out = env.cwd.clone();
            out.push(0);
            if size < out.len() {
                return Err(ERANGE);
            }
            write_guest(space, buf, &out)?;
            Ok(out.len() as i64)
        }
        CHDIR => {
            let path = read_cstring(space, args[0], 4096)?;
            let (guest, host) = env.resolve(AT_FDCWD, &path)?;
            let m = vane_host::stat_bytes(&paths::host_bytes(&host), true)?;
            if m.mode & 0o170000 != 0o040000 {
                return Err(ENOTDIR);
            }
            env.cwd = guest;
            Ok(0)
        }
        FCHDIR => {
            let e = env.fd_get(args[0] as i32)?;
            if !matches!(e.kind, FdKind::Dir(_)) {
                return Err(ENOTDIR);
            }
            env.cwd = e.guest_path.clone().ok_or(ENOTDIR)?;
            Ok(0)
        }
        UMASK => {
            let old = env.umask;
            env.umask = (args[0] as u32) & 0o777;
            Ok(old as i64)
        }
        PIPE2 => {
            let ptr = args[0];
            let flags = args[1] as i32;
            let mut fds = [0i32; 2];
            // SAFETY: `fds` is a valid array of two `c_int`s for pipe() to
            // fill in.
            let r = unsafe { libc::pipe(fds.as_mut_ptr()) };
            if r != 0 {
                return Err(vane_host::io_errno(&std::io::Error::last_os_error()));
            }
            let _ = flags;
            // SAFETY: pipe() just returned both descriptors and nothing else
            // owns them, so wrapping each in a `File` is the unique owner.
            let f0 = unsafe { File::from_raw_fd(fds[0]) };
            // SAFETY: same as above for the second descriptor.
            let f1 = unsafe { File::from_raw_fd(fds[1]) };
            let fd0 = env.alloc_fd(
                FdEntry {
                    kind: FdKind::File(f0),
                    guest_path: None,
                    host_path: None,
                    flags: oflag::O_RDONLY,
                },
                0,
            )?;
            let fd1 = env.alloc_fd(
                FdEntry {
                    kind: FdKind::File(f1),
                    guest_path: None,
                    host_path: None,
                    flags: oflag::O_WRONLY,
                },
                0,
            )?;
            let mut out = [0u8; 8];
            out[0..4].copy_from_slice(&fd0.to_le_bytes());
            out[4..8].copy_from_slice(&fd1.to_le_bytes());
            write_guest(space, ptr, &out)?;
            Ok(0)
        }
        DUP => Ok(env.fd_dup(args[0] as i32, 0)? as i64),
        DUP3 => {
            let old = args[0] as i32;
            let new = args[1] as i32;
            if old == new || !(0..1024).contains(&new) {
                return Err(EINVAL);
            }
            if old < 0 || env.fd_get(old).is_err() {
                return Err(EBADF);
            }
            if (new as usize) < env.fds.len() {
                env.fds[new as usize] = None;
            }
            let e = env.fd_get(old)?;
            let kind = match &e.kind {
                FdKind::Stdio(k) => FdKind::Stdio(*k),
                FdKind::File(f) => {
                    FdKind::File(f.try_clone().map_err(|err| vane_host::io_errno(&err))?)
                }
                FdKind::Dir(d) => FdKind::Dir(DirState {
                    loaded: d.loaded,
                    entries: d
                        .entries
                        .iter()
                        .map(|x| DirEntryOut {
                            ino: x.ino,
                            dtype: x.dtype,
                            name: x.name.clone(),
                        })
                        .collect(),
                    pos: d.pos,
                }),
            };
            let nf = FdEntry {
                kind,
                guest_path: e.guest_path.clone(),
                host_path: e.host_path.clone(),
                flags: e.flags,
            };
            let got = env.alloc_fd(nf, new as usize)?;
            Ok(got as i64)
        }
        FCNTL => do_fcntl(env, space, args[0] as i32, args[1] as i32, args[2]),
        IOCTL => {
            env.fd_get(args[0] as i32)?;
            Err(ENOTTY)
        }
        FSYNC | FDATASYNC => {
            let e = env.fd_get_mut(args[0] as i32)?;
            if let FdKind::File(f) = &mut e.kind {
                let r = if n == FSYNC {
                    f.sync_all()
                } else {
                    f.sync_data()
                };
                r.map_err(|err| vane_host::io_errno(&err))?;
            }
            Ok(0)
        }
        FTRUNCATE => {
            let e = env.fd_get_mut(args[0] as i32)?;
            match &mut e.kind {
                FdKind::File(f) => {
                    f.set_len(args[1])
                        .map_err(|err| vane_host::io_errno(&err))?;
                    Ok(0)
                }
                _ => Err(EINVAL),
            }
        }
        TRUNCATE => {
            let path = read_cstring(space, args[0], 4096)?;
            let (_g, host) = env.resolve(AT_FDCWD, &path)?;
            let f = vane_host::open_file(
                &paths::host_bytes(&host),
                &OpenFlags {
                    write: true,
                    ..Default::default()
                },
                0,
            )?;
            f.set_len(args[1])
                .map_err(|err| vane_host::io_errno(&err))?;
            Ok(0)
        }
        // ------------------------------------------------ memory
        BRK => {
            let r = space.brk(args[0]);
            // Growing only adds pages, but shrinking returns frames to the
            // allocator: cached translations may point at recycled frames.
            env.pending_tlb = TlbAction::FlushAll;
            Ok(r as i64)
        }
        MMAP => do_mmap(env, space, args),
        MUNMAP => {
            space.unmap(args[0], args[1])?;
            env.pending_tlb = TlbAction::FlushAll;
            Ok(0)
        }
        MPROTECT => {
            let perms = prot_to_perms(args[2]);
            space.protect(args[0], args[1], perms)?;
            env.pending_tlb = TlbAction::FlushAll;
            Ok(0)
        }
        MREMAP => {
            let flags = args[3] as u32;
            if flags & mman::MREMAP_FIXED != 0 {
                return Err(EINVAL);
            }
            let r = space.mremap(args[0], args[1], args[2], flags & mman::MREMAP_MAYMOVE != 0)?;
            env.pending_tlb = TlbAction::FlushAll;
            Ok(r as i64)
        }
        MADVISE => {
            if args[2] as u32 == mman::MADV_DONTNEED {
                space.discard(args[0], args[1])?;
                env.pending_tlb = TlbAction::FlushAll;
            }
            Ok(0)
        }
        MSYNC | FADVISE64 => Ok(0),
        // ------------------------------------------------ system info
        UNAME => {
            write_guest(space, args[0], &utsname_bytes())?;
            Ok(0)
        }
        SYSINFO => {
            let uptime = (vane_host::monotonic_ns() / 1_000_000_000) as i64;
            let total = env.arena_bytes as u64;
            let used = space.used_frames() as u64 * 4096;
            let freeram = total.saturating_sub(used);
            write_guest(space, args[0], &sysinfo_bytes(uptime, total, freeram))?;
            Ok(0)
        }
        GETRANDOM => {
            let buf = args[0];
            let len = (args[1] as usize).min(1 << 30);
            let mut done = 0usize;
            let mut chunk = [0u8; 1024];
            while done < len {
                let n = (len - done).min(chunk.len());
                vane_host::fill_random(&mut chunk[..n])?;
                write_guest(space, buf + done as u64, &chunk[..n])?;
                done += n;
            }
            Ok(done as i64)
        }
        CLOCK_GETTIME => {
            let clk = args[0] as i32;
            let ns = match clk {
                0 | 5 => vane_host::realtime_ns(),
                1 | 2 | 3 | 4 | 6 | 7 => vane_host::monotonic_ns(),
                _ => return Err(EINVAL),
            };
            let (s, nsec) = uid_from_ns(ns);
            write_guest(space, args[1], &timespec_bytes(s, nsec))?;
            Ok(0)
        }
        CLOCK_GETRES => {
            let clk = args[0] as i32;
            if !(0..=7).contains(&clk) {
                return Err(EINVAL);
            }
            write_guest(space, args[1], &timespec_bytes(0, 1))?;
            Ok(0)
        }
        CLOCK_NANOSLEEP => {
            let flags = args[1] as i32;
            let mut req = [0u8; 16];
            read_guest(space, args[2], &mut req)?;
            let sec = i64::from_le_bytes(req[0..8].try_into().unwrap());
            let nsec = i64::from_le_bytes(req[8..16].try_into().unwrap());
            if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
                return Err(EINVAL);
            }
            let dur = sec as u64 * 1_000_000_000 + nsec as u64;
            if flags & 1 != 0 {
                // absolute against CLOCK_MONOTONIC
                let target = dur;
                loop {
                    let now = vane_host::monotonic_ns();
                    if now >= target {
                        break;
                    }
                    sleep_ns(target - now);
                }
            } else {
                sleep_ns(dur);
            }
            Ok(0)
        }
        NANOSLEEP => {
            let mut req = [0u8; 16];
            read_guest(space, args[0], &mut req)?;
            let sec = i64::from_le_bytes(req[0..8].try_into().unwrap());
            let nsec = i64::from_le_bytes(req[8..16].try_into().unwrap());
            if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
                return Err(EINVAL);
            }
            sleep_ns(sec as u64 * 1_000_000_000 + nsec as u64);
            Ok(0)
        }
        GETTIMEOFDAY => {
            let (s, ns) = uid_from_ns(vane_host::realtime_ns());
            write_guest(space, args[0], &timeval_bytes(s, ns / 1000))?;
            Ok(0)
        }
        TIMES => {
            if args[0] != 0 {
                write_guest(space, args[0], &[0u8; 32])?;
            }
            Ok((vane_host::monotonic_ns() / 10_000_000) as i64)
        }
        PRLIMIT64 | GETRLIMIT => {
            let res = if n == PRLIMIT64 {
                args[1] as u32
            } else {
                args[0] as u32
            };
            let old_ptr = if n == PRLIMIT64 { args[3] } else { args[1] };
            let (cur, max): (u64, u64) = match res {
                3 => (8 << 20, u64::MAX),  // RLIMIT_STACK
                7 => (1024, 1024),         // RLIMIT_NOFILE
                9 => (u64::MAX, u64::MAX), // RLIMIT_AS
                0 => (u64::MAX, u64::MAX), // CPU
                _ => (u64::MAX, u64::MAX),
            };
            if old_ptr != 0 {
                let mut b = [0u8; 16];
                b[0..8].copy_from_slice(&cur.to_le_bytes());
                b[8..16].copy_from_slice(&max.to_le_bytes());
                write_guest(space, old_ptr, &b)?;
            }
            Ok(0)
        }
        SETRLIMIT => Ok(0),
        GETRUSAGE => {
            write_guest(space, args[1], &[0u8; 144])?;
            Ok(0)
        }
        SCHED_GETAFFINITY => {
            let len = args[1] as usize;
            if len < 8 {
                return Err(EINVAL);
            }
            let mut mask = [0u8; 8];
            mask[0] = 1;
            write_guest(space, args[2], &mask[..len.min(8)])?;
            Ok(8)
        }
        SCHED_YIELD => Ok(0),
        PERSONALITY => Ok(0),
        GETPID | GETTID => Ok(env.pid as i64),
        GETPPID => Ok(env.ppid as i64),
        GETUID | GETEUID | GETGID | GETEGID => Ok(0),
        GETGROUPS => Ok(0),
        SET_TID_ADDRESS => Ok(env.tid as i64),
        SET_ROBUST_LIST => Ok(0),
        PRCTL => {
            match args[0] as i32 {
                15 => Ok(0), // PR_SET_NAME
                16 => {
                    let mut b = [0u8; 16];
                    b[..4].copy_from_slice(b"vane");
                    write_guest(space, args[1], &b)?;
                    Ok(0)
                }
                _ => Ok(0),
            }
        }
        RT_SIGACTION => {
            if args[2] != 0 {
                write_guest(space, args[2], &[0u8; 32])?;
            }
            Ok(0)
        }
        RT_SIGPROCMASK => Ok(0),
        SIGALTSTACK => {
            if args[1] != 0 {
                write_guest(space, args[1], &[0u8; 24])?;
            }
            Ok(0)
        }
        KILL | TKILL | TGKILL => Ok(0),
        GETPGID => Ok(env.pgid as i64),
        SETPGID | SETSID => Ok(0),
        SETPRIORITY => Ok(0),
        GETPRIORITY => Ok(20),
        RESTART_SYSCALL | FUTEX | RSEQ | CLONE | EXECVE | WAIT4 | STATX | CLOSE_RANGE => {
            Err(ENOSYS)
        }
        _ => {
            if env.verbose {
                eprintln!("vane: unhandled syscall {} (args {:x?})", n, &args[..]);
            }
            Err(ENOSYS)
        }
    }
}

fn prot_to_perms(prot: u64) -> u8 {
    let mut p = 0u8;
    if prot & mman::PROT_READ as u64 != 0 {
        p |= vane_core::space::PERM_R;
    }
    if prot & mman::PROT_WRITE as u64 != 0 {
        p |= vane_core::space::PERM_W;
    }
    if prot & mman::PROT_EXEC as u64 != 0 {
        p |= vane_core::space::PERM_X;
    }
    p
}

fn sleep_ns(ns: u64) {
    let mut rem = ns;
    while rem > 0 {
        let req = libc::timespec {
            tv_sec: (rem / 1_000_000_000) as _,
            tv_nsec: (rem % 1_000_000_000) as _,
        };
        let mut left = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `req` and `left` are initialized `timespec` values on this
        // thread's stack.
        let r = unsafe { libc::nanosleep(&req, &mut left) };
        if r == 0 {
            break;
        }
        let e = vane_host::io_errno(&std::io::Error::last_os_error());
        if e == EINTR {
            rem = left.tv_sec as u64 * 1_000_000_000 + left.tv_nsec as u64;
            continue;
        }
        break;
    }
}

fn do_openat(
    env: &mut ProcEnv,
    _space: &mut AddressSpace,
    dirfd: i32,
    path: Vec<u8>,
    flags: i32,
    mode: u32,
) -> Result<i32, i32> {
    let (guest, host) = env.resolve(dirfd, &path)?;
    let hb = paths::host_bytes(&host);
    let acc = flags & oflag::O_ACCMODE;
    let want_dir = flags & oflag::O_DIRECTORY != 0;
    let meta = vane_host::stat_bytes(&hb, flags & oflag::O_NOFOLLOW == 0);
    let is_dir = matches!(&meta, Ok(m) if (m.mode & 0o170000) == 0o040000);
    if want_dir && !is_dir {
        return Err(ENOTDIR);
    }
    if is_dir && flags & oflag::O_CREAT == 0 {
        if acc != oflag::O_RDONLY || flags & oflag::O_TRUNC != 0 {
            return Err(EISDIR);
        }
        let entry = FdEntry {
            kind: FdKind::Dir(DirState {
                loaded: false,
                entries: Vec::new(),
                pos: 0,
            }),
            guest_path: Some(guest),
            host_path: Some(hb),
            flags,
        };
        return env.alloc_fd(entry, 0);
    }
    let of = OpenFlags {
        read: acc != oflag::O_WRONLY,
        write: acc == oflag::O_WRONLY || acc == oflag::O_RDWR,
        create: flags & oflag::O_CREAT != 0,
        excl: flags & oflag::O_EXCL != 0,
        trunc: flags & oflag::O_TRUNC != 0,
        append: flags & oflag::O_APPEND != 0,
        directory: want_dir,
        nofollow: flags & oflag::O_NOFOLLOW != 0,
        nonblock: flags & oflag::O_NONBLOCK != 0,
        cloexec: flags & oflag::O_CLOEXEC != 0,
        sync: flags & oflag::O_SYNC != 0,
    };
    let f = vane_host::open_file(&hb, &of, mode)?;
    let entry = FdEntry {
        kind: FdKind::File(f),
        guest_path: Some(guest),
        host_path: Some(hb),
        flags,
    };
    env.alloc_fd(entry, 0)
}

fn do_getdents(
    env: &mut ProcEnv,
    space: &mut AddressSpace,
    fd: i32,
    buf: u64,
    count: usize,
) -> Result<i64, i32> {
    env.fd_load_dir(fd)?;
    let e = env.fd_get_mut(fd)?;
    let d = match &mut e.kind {
        FdKind::Dir(d) => d,
        _ => return Err(ENOTDIR),
    };
    let mut out: Vec<u8> = Vec::new();
    let mut pos = d.pos;
    while pos < d.entries.len() {
        let ent = &d.entries[pos];
        let reclen = ((19 + ent.name.len() + 1) + 7) & !7;
        if out.len() + reclen > count {
            if out.is_empty() {
                return Err(EINVAL);
            }
            break;
        }
        let start = out.len();
        out.resize(start + reclen, 0);
        out[start..start + 8].copy_from_slice(&ent.ino.to_le_bytes());
        out[start + 8..start + 16].copy_from_slice(&((pos + 1) as i64).to_le_bytes());
        out[start + 16..start + 18].copy_from_slice(&(reclen as u16).to_le_bytes());
        out[start + 18] = ent.dtype;
        out[start + 19..start + 19 + ent.name.len()].copy_from_slice(&ent.name);
        pos += 1;
    }
    d.pos = pos;
    write_guest(space, buf, &out)?;
    Ok(out.len() as i64)
}

fn do_fcntl(
    env: &mut ProcEnv,
    space: &mut AddressSpace,
    fd: i32,
    cmd: i32,
    arg: u64,
) -> Result<i64, i32> {
    match cmd {
        0 => Ok(env.fd_dup(fd, arg as usize)? as i64), // F_DUPFD
        1030 => Ok(env.fd_dup(fd, arg as usize)? as i64), // F_DUPFD_CLOEXEC
        1 => {
            env.fd_get(fd)?;
            Ok(0) // F_GETFD
        }
        2 => {
            env.fd_get(fd)?;
            Ok(0) // F_SETFD
        }
        3 => {
            let e = env.fd_get(fd)?;
            Ok(e.flags as i64) // F_GETFL
        }
        4 => {
            let e = env.fd_get_mut(fd)?;
            let keep = e.flags & !(oflag::O_APPEND | oflag::O_NONBLOCK);
            e.flags = keep | (arg as i32 & (oflag::O_APPEND | oflag::O_NONBLOCK));
            Ok(0)
        }
        5..=7 => {
            // Advisory locks: report "no lock held" for F_GETLK, accept others.
            if cmd == 5 {
                write_guest(space, arg, &[0u8; 32])?;
            }
            Ok(0)
        }
        _ => Err(EINVAL),
    }
}

fn do_mmap(env: &mut ProcEnv, space: &mut AddressSpace, args: [u64; 6]) -> Result<i64, i32> {
    let addr = args[0];
    let len = args[1];
    let prot = args[2];
    let flags = args[3] as u32;
    let fd = args[4] as i32;
    let off = args[5];
    if len == 0 || len > (1u64 << 40) {
        return Err(EINVAL);
    }
    let perms = prot_to_perms(prot);
    let fixed = flags & mman::MAP_FIXED != 0;
    let anon = flags & mman::MAP_ANONYMOUS != 0;
    let r = if anon {
        space.map_anon(addr, len, perms, fixed)
    } else {
        let e = env.fd_get(fd)?;
        let f = match &e.kind {
            FdKind::File(f) => f.try_clone().map_err(|err| vane_host::io_errno(&err))?,
            _ => return Err(EBADF),
        };
        space.map_file(
            addr,
            len,
            perms,
            fixed,
            std::sync::Arc::new(f),
            off,
            flags & mman::MAP_SHARED != 0,
        )
    };
    match r {
        Ok(a) => {
            env.pending_tlb = TlbAction::FlushAll;
            Ok(a as i64)
        }
        Err(e) => Err(e),
    }
}

/// Emulation of the instructions the translator exits on with `SYSTEM`.
pub fn emulate_system(
    env: &mut ProcEnv,
    cpu: &mut CpuState,
    _space: &mut AddressSpace,
    insn: u32,
    pc: u64,
) -> Flow {
    match decode(insn) {
        Kind::IcIvau { rt } => {
            let addr = if rt == 31 { 0 } else { cpu.x[rt as usize] };
            env.pending_tlb = TlbAction::InvalidatePage(addr);
            Flow::Continue
        }
        Kind::Mrs { reg, rt } => {
            let val: u64 = match reg {
                SysReg::Cntvct => vane_host::monotonic_ns(),
                SysReg::Cntfrq => 1_000_000_000,
                _ => {
                    return Flow::Error(format!(
                        "unhandled system register read {:#010x} at pc {:#x}",
                        insn, pc
                    ));
                }
            };
            if rt != 31 {
                cpu.x[rt as usize] = val;
            }
            Flow::Continue
        }
        Kind::Brk => Flow::Error(format!(
            "guest executed BRK at pc {:#x} (SIGTRAP; signals are not emulated yet)",
            pc
        )),
        _ => Flow::Error(format!(
            "unhandled system instruction {:#010x} at pc {:#x}",
            insn, pc
        )),
    }
}
