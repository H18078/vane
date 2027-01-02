// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Host primitives under vane: guest memory backing, executable memory, time,
//! randomness, files. Everything returns *Linux* errno numbers, on every host,
//! so the ABI layer above never learns which OS it runs on.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub type Errno = i32;

pub const PAGE_SIZE: usize = 4096;

/// Map a host `io::Error` to a Linux errno number.
pub fn io_errno(e: &io::Error) -> Errno {
    let raw = e.raw_os_error().unwrap_or(libc::EIO);
    host_errno_to_linux(raw)
}

#[cfg(target_os = "linux")]
fn host_errno_to_linux(raw: Errno) -> Errno {
    raw
}

#[cfg(target_vendor = "apple")]
fn host_errno_to_linux(e: Errno) -> Errno {
    // Darwin's errno values differ from Linux's for a lot of the VFS and
    // network errors; guests must see Linux's numbers. Inputs are Darwin
    // `libc` constants, outputs are Linux numbers.
    use libc as d;
    match e {
        x if x == d::EPERM => 1,
        x if x == d::ENOENT => 2,
        x if x == d::ESRCH => 3,
        x if x == d::EINTR => 4,
        x if x == d::EIO => 5,
        x if x == d::ENXIO => 6,
        x if x == d::E2BIG => 7,
        x if x == d::ENOEXEC => 8,
        x if x == d::EBADF => 9,
        x if x == d::ECHILD => 10,
        x if x == d::EDEADLK => 35,
        x if x == d::ENOMEM => 12,
        x if x == d::EACCES => 13,
        x if x == d::EFAULT => 14,
        x if x == d::EBUSY => 16,
        x if x == d::EEXIST => 17,
        x if x == d::EXDEV => 18,
        x if x == d::ENODEV => 19,
        x if x == d::ENOTDIR => 20,
        x if x == d::EISDIR => 21,
        x if x == d::EINVAL => 22,
        x if x == d::ENFILE => 23,
        x if x == d::EMFILE => 24,
        x if x == d::ENOTTY => 25,
        x if x == d::EFBIG => 27,
        x if x == d::ENOSPC => 28,
        x if x == d::ESPIPE => 29,
        x if x == d::EROFS => 30,
        x if x == d::EMLINK => 31,
        x if x == d::EPIPE => 32,
        x if x == d::EDOM => 33,
        x if x == d::ERANGE => 34,
        x if x == d::EAGAIN => 11,
        x if x == d::EINPROGRESS => 115,
        x if x == d::EALREADY => 114,
        x if x == d::ENOTSOCK => 88,
        x if x == d::EDESTADDRREQ => 89,
        x if x == d::EMSGSIZE => 90,
        x if x == d::EPROTOTYPE => 91,
        x if x == d::ENOPROTOOPT => 92,
        x if x == d::EPROTONOSUPPORT => 93,
        x if x == d::EOPNOTSUPP => 95,
        x if x == d::EAFNOSUPPORT => 97,
        x if x == d::EADDRINUSE => 98,
        x if x == d::EADDRNOTAVAIL => 99,
        x if x == d::ENETDOWN => 100,
        x if x == d::ENETUNREACH => 101,
        x if x == d::ENETRESET => 102,
        x if x == d::ECONNABORTED => 103,
        x if x == d::ECONNRESET => 104,
        x if x == d::ENOBUFS => 105,
        x if x == d::EISCONN => 106,
        x if x == d::ENOTCONN => 107,
        x if x == d::ETIMEDOUT => 110,
        x if x == d::ECONNREFUSED => 111,
        x if x == d::EHOSTDOWN => 112,
        x if x == d::EHOSTUNREACH => 113,
        x if x == d::ELOOP => 40,
        x if x == d::ENAMETOOLONG => 36,
        x if x == d::ENOTEMPTY => 39,
        x if x == d::ENOLCK => 37,
        x if x == d::ENOSYS => 38,
        x if x == d::EOVERFLOW => 75,
        x if x == d::EILSEQ => 84,
        x if x == d::EBADMSG => 74,
        x if x == d::EIDRM => 43,
        x if x == d::ENOMSG => 42,
        x if x == d::ESTALE => 116,
        x if x == d::EDQUOT => 122,
        x if x == d::ECANCELED => 125,
        x if x == d::EOWNERDEAD => 130,
        x if x == d::ENOTRECOVERABLE => 131,
        x if x == d::ENODATA => 61,
        x if x == d::ETIME => 62,
        _ => e,
    }
}

// ---------------------------------------------------------------- files

/// `struct stat` fields vane needs, in a host-neutral shape.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: i64,
    pub blksize: i64,
    pub blocks: i64,
    pub atime: i64,
    pub atime_ns: i64,
    pub mtime: i64,
    pub mtime_ns: i64,
    pub ctime: i64,
    pub ctime_ns: i64,
}

pub fn meta_from(m: &Metadata) -> Meta {
    Meta {
        dev: m.dev(),
        ino: m.ino(),
        mode: m.mode(),
        nlink: m.nlink() as u32,
        uid: m.uid(),
        gid: m.gid(),
        rdev: m.rdev(),
        size: m.size() as i64,
        blksize: m.blksize() as i64,
        blocks: m.blocks() as i64,
        atime: m.atime(),
        atime_ns: m.atime_nsec(),
        mtime: m.mtime(),
        mtime_ns: m.mtime_nsec(),
        ctime: m.ctime(),
        ctime_ns: m.ctime_nsec(),
    }
}

pub fn path_from_bytes(bytes: &[u8]) -> &Path {
    Path::new(std::ffi::OsStr::from_bytes(bytes))
}

pub fn stat_bytes(path: &[u8], follow: bool) -> Result<Meta, Errno> {
    let p = path_from_bytes(path);
    let m = if follow {
        std::fs::metadata(p)
    } else {
        std::fs::symlink_metadata(p)
    };
    m.map(|m| meta_from(&m)).map_err(|e| io_errno(&e))
}

/// How an `openat` from the guest is given to the host.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenFlags {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub excl: bool,
    pub trunc: bool,
    pub append: bool,
    pub directory: bool,
    pub nofollow: bool,
    pub nonblock: bool,
    pub cloexec: bool,
    pub sync: bool,
}

pub fn open_file(path: &[u8], f: &OpenFlags, mode: u32) -> Result<File, Errno> {
    let p = path_from_bytes(path);
    let mut o = OpenOptions::new();
    o.read(f.read).write(f.write);
    if f.read && !f.write && !f.trunc && !f.create {
        // OpenOptions needs .read(true) only; write(false) is the default.
    }
    if !f.read && !f.write {
        // O_RDONLY is read=true in OpenOptions terms.
        o.read(true);
    }
    o.create(f.create)
        .create_new(f.excl)
        .truncate(f.trunc)
        .append(f.append);
    #[cfg(target_os = "linux")]
    {
        let mut flags: i32 = 0;
        if f.directory {
            flags |= libc::O_DIRECTORY;
        }
        if f.nofollow {
            flags |= libc::O_NOFOLLOW;
        }
        if f.nonblock {
            flags |= libc::O_NONBLOCK;
        }
        if f.cloexec {
            flags |= libc::O_CLOEXEC;
        }
        if f.sync {
            flags |= libc::O_SYNC;
        }
        o.custom_flags(flags);
    }
    #[cfg(target_vendor = "apple")]
    {
        let mut flags: i32 = 0;
        if f.directory {
            flags |= libc::O_DIRECTORY;
        }
        if f.nofollow {
            flags |= libc::O_NOFOLLOW;
        }
        if f.nonblock {
            flags |= libc::O_NONBLOCK;
        }
        if f.cloexec {
            flags |= libc::O_CLOEXEC;
        }
        if f.sync {
            flags |= libc::O_SYNC;
        }
        o.custom_flags(flags);
    }
    if f.create {
        o.mode(mode & 0o7777);
    }
    o.open(p).map_err(|e| io_errno(&e))
}

#[derive(Clone, Debug)]
pub struct DirEntry {
    pub ino: u64,
    pub dtype: u8, // Linux DT_* value
    pub name: Vec<u8>,
}

/// List a directory, sorted by name so the listing is the same on every host.
pub fn list_dir(path: &[u8]) -> Result<Vec<DirEntry>, Errno> {
    let p = path_from_bytes(path);
    let rd = std::fs::read_dir(p).map_err(|e| io_errno(&e))?;
    let mut out = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| io_errno(&e))?;
        let name = ent.file_name();
        let name = name.as_bytes().to_vec();
        let ft = ent.file_type().map_err(|e| io_errno(&e))?;
        let dtype = if ft.is_dir() {
            4 // DT_DIR
        } else if ft.is_file() {
            8 // DT_REG
        } else if ft.is_symlink() {
            10 // DT_LNK
        } else {
            0
        };
        let ino = ent.metadata().map(|m| m.ino()).unwrap_or(0);
        out.push(DirEntry { ino, dtype, name });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn mkdir(path: &[u8], mode: u32) -> Result<(), Errno> {
    use std::os::unix::fs::DirBuilderExt;
    let mut b = std::fs::DirBuilder::new();
    b.mode(mode & 0o7777);
    b.create(path_from_bytes(path)).map_err(|e| io_errno(&e))
}

pub fn unlink(path: &[u8]) -> Result<(), Errno> {
    std::fs::remove_file(path_from_bytes(path)).map_err(|e| io_errno(&e))
}

pub fn rmdir(path: &[u8]) -> Result<(), Errno> {
    std::fs::remove_dir(path_from_bytes(path)).map_err(|e| io_errno(&e))
}

pub fn rename(from: &[u8], to: &[u8]) -> Result<(), Errno> {
    std::fs::rename(path_from_bytes(from), path_from_bytes(to)).map_err(|e| io_errno(&e))
}

/// Linux `UTIME_NOW` / `UTIME_OMIT` as guests encode them in `tv_nsec`.
pub const GUEST_UTIME_NOW: i64 = 0x3fff_ffff;
pub const GUEST_UTIME_OMIT: i64 = 0x3fff_fffe;

#[cfg(target_os = "linux")]
const HOST_UTIME_NOW: i64 = 0x3fff_ffff;
#[cfg(target_os = "linux")]
const HOST_UTIME_OMIT: i64 = 0x3fff_fffe;
#[cfg(target_vendor = "apple")]
const HOST_UTIME_NOW: i64 = -1;
#[cfg(target_vendor = "apple")]
const HOST_UTIME_OMIT: i64 = -2;

/// Converts a guest `(sec, nsec)` pair to a host `timespec`, mapping the
/// guest's `UTIME_NOW` / `UTIME_OMIT` markers to the host's constants.
fn host_ts(sec: i64, nsec: i64) -> libc::timespec {
    let nsec = if nsec == GUEST_UTIME_NOW {
        HOST_UTIME_NOW
    } else if nsec == GUEST_UTIME_OMIT {
        HOST_UTIME_OMIT
    } else {
        nsec
    };
    libc::timespec {
        tv_sec: sec as _,
        tv_nsec: nsec as _,
    }
}

fn cstring_of(bytes: &[u8]) -> Result<std::ffi::CString, Errno> {
    std::ffi::CString::new(bytes).map_err(|_| libc::EINVAL)
}

/// `utimensat(AT_FDCWD, path, times)`: sets a host file's times from the
/// guest's `[atime, mtime]` pairs.
pub fn set_times(path: &[u8], times: [(i64, i64); 2]) -> Result<(), Errno> {
    let cpath = cstring_of(path)?;
    let ts = [
        host_ts(times[0].0, times[0].1),
        host_ts(times[1].0, times[1].1),
    ];
    // SAFETY: `cpath` is a NUL-terminated path and `ts` is a valid 2-element
    // `timespec` array for the duration of the call.
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, cpath.as_ptr(), ts.as_ptr(), 0) };
    if r == 0 {
        Ok(())
    } else {
        Err(io_errno(&io::Error::last_os_error()))
    }
}

/// `futimens(fd, times)`: like `set_times` for an already-open host file.
pub fn set_times_fd(fd: std::os::unix::io::RawFd, times: [(i64, i64); 2]) -> Result<(), Errno> {
    let ts = [
        host_ts(times[0].0, times[0].1),
        host_ts(times[1].0, times[1].1),
    ];
    // SAFETY: `fd` is a live descriptor owned by the caller and `ts` is a
    // valid 2-element `timespec` array for the duration of the call.
    let r = unsafe { libc::futimens(fd, ts.as_ptr()) };
    if r == 0 {
        Ok(())
    } else {
        Err(io_errno(&io::Error::last_os_error()))
    }
}

pub fn readlink(path: &[u8]) -> Result<Vec<u8>, Errno> {
    let p = path_from_bytes(path);
    std::fs::read_link(p)
        .map(|t| t.as_os_str().as_bytes().to_vec())
        .map_err(|e| io_errno(&e))
}

// ---------------------------------------------------------------- time & random

pub fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: CLOCK_MONOTONIC is a valid clock id and `ts` is a valid,
    // writable `timespec` on this thread's stack.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

pub fn realtime_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: CLOCK_REALTIME is a valid clock id and `ts` is a valid,
    // writable `timespec` on this thread's stack.
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

pub fn fill_random(buf: &mut [u8]) -> Result<(), Errno> {
    #[cfg(target_os = "linux")]
    {
        let mut off = 0;
        while off < buf.len() {
            // SAFETY: the pointer and length describe `buf[off..]`, which
            // is a live writable slice, and getrandom writes at most that
            // many bytes into it.
            let r = unsafe {
                libc::getrandom(
                    buf[off..].as_mut_ptr() as *mut libc::c_void,
                    buf.len() - off,
                    0,
                )
            };
            if r > 0 {
                off += r as usize;
                continue;
            }
            let n = io_errno(&io::Error::last_os_error());
            if n == libc::EINTR {
                continue;
            }
            return Err(n);
        }
        Ok(())
    }
    #[cfg(target_vendor = "apple")]
    {
        // getentropy fills at most 256 bytes per call.
        for chunk in buf.chunks_mut(256) {
            // SAFETY: `chunk` is a live writable slice of at most 256 bytes,
            // which is getentropy's documented input limit.
            let r =
                unsafe { libc::getentropy(chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
            if r != 0 {
                return Err(io_errno(&io::Error::last_os_error()));
            }
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = buf;
        Err(libc::ENOSYS)
    }
}

// ---------------------------------------------------------------- memory

#[cfg(target_vendor = "apple")]
extern "C" {
    /// Toggles W^X on MAP_JIT memory: 1 = executable (writes fault),
    /// 0 = writable (execution faults). Provided by libSystem.
    fn pthread_jit_write_protect_np(enabled: libc::c_int);
}

/// Host virtual-memory page size (Apple runs with 16 KiB pages on arm64).
#[cfg(target_vendor = "apple")]
fn host_page_size() -> usize {
    static PAGE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *PAGE.get_or_init(|| {
        // SAFETY: sysconf(_SC_PAGESIZE) takes no pointers and returns the
        // page size or -1.
        let v = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if v > 0 {
            v as usize
        } else {
            4096
        }
    })
}

/// Guest memory: a `PROT_NONE` reservation, committed a page at a time.
pub struct Reservation {
    base: *mut u8,
    size: usize,
}

// SAFETY: a `Reservation` only owns a host mapping (a raw pointer and a
// length); it has no thread affinity and its operations are plain syscalls.
unsafe impl Send for Reservation {}
unsafe impl Sync for Reservation {}

impl Reservation {
    /// Reserve `size` bytes of host address space, inaccessible for now.
    pub fn new(size: usize) -> Result<Reservation, Errno> {
        let size = (size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        // SAFETY: mmap of `size` bytes (page-multiple), no fixed address, an
        // anonymous private inaccessible mapping; MAP_FAILED is checked.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(io_errno(&io::Error::last_os_error()));
        }
        Ok(Reservation {
            base: p as *mut u8,
            size,
        })
    }

    pub fn base(&self) -> *mut u8 {
        self.base
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Make `[off, off+len)` readable and writable (fresh pages are zero).
    pub fn commit(&self, off: usize, len: usize) -> Result<(), Errno> {
        self.assert_in(off, len);
        // Hosts with larger pages (Apple: 16 KiB) only let mprotect change
        // whole host pages. Guest frames are 4 KiB, so the range is widened
        // to host pages; the extra frames are just spare arena memory.
        #[cfg(target_vendor = "apple")]
        let (off, len) = {
            let ps = host_page_size();
            let start = off & !(ps - 1);
            let end = (off + len + ps - 1) & !(ps - 1);
            (start, end - start)
        };
        // SAFETY: the range is inside the live mapping at `self.base`
        // (widened to host pages, which mmap also rounded the mapping up to)
        // and `base.add(off)` is valid for `len` bytes.
        let r = unsafe {
            libc::mprotect(
                self.base.add(off) as *mut libc::c_void,
                len,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        };
        if r != 0 {
            return Err(io_errno(&io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Return pages to the OS and make them inaccessible again.
    pub fn decommit(&self, off: usize, len: usize) -> Result<(), Errno> {
        self.assert_in(off, len);
        #[cfg(target_os = "linux")]
        {
            // SAFETY: `assert_in` checked [off, off+len) is page-aligned and
            // inside the live mapping, which makes it a valid range for both
            // madvise(MADV_DONTNEED) and mprotect.
            unsafe {
                // Best effort: dropping the physical pages first, then removing access.
                libc::madvise(
                    self.base.add(off) as *mut libc::c_void,
                    len,
                    libc::MADV_DONTNEED,
                );
                libc::mprotect(
                    self.base.add(off) as *mut libc::c_void,
                    len,
                    libc::PROT_NONE,
                );
            }
        }
        // Apple: host pages are 16 KiB, so a 4 KiB guest frame cannot be
        // protected on its own; the pages stay mapped and `Arena::alloc`
        // zeroes reused frames explicitly.
        Ok(())
    }

    fn assert_in(&self, off: usize, len: usize) {
        debug_assert!(
            off % PAGE_SIZE == 0 && len % PAGE_SIZE == 0,
            "unaligned reservation op"
        );
        debug_assert!(
            off.checked_add(len)
                .map(|e| e <= self.size)
                .unwrap_or(false),
            "out of reservation"
        );
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // SAFETY: `self.base`/`self.size` are the mapping created by `new`
        // and not unmapped anywhere else.
        unsafe {
            libc::munmap(self.base as *mut libc::c_void, self.size);
        }
    }
}

/// Executable memory for the JIT: an executable alias and a writable alias of
/// the same `size` bytes. Obtained from `map_jit`, or from `from_raw` when the
/// host app supplies the memory (the iOS convention).
#[derive(Clone, Copy, Debug)]
pub struct JitRegion {
    exec: *mut u8,
    write: *mut u8,
    size: usize,
}

// SAFETY: a `JitRegion` is just two host pointers and a length; it owns
// nothing. Whether sharing it across threads is safe depends only on how the
// memory is used, which the engine serializes per thread context.
unsafe impl Send for JitRegion {}
unsafe impl Sync for JitRegion {}

impl JitRegion {
    /// Build a region from caller-supplied memory.
    ///
    /// # Safety
    /// `exec` and `write` must both be valid for `size` bytes for as long as
    /// the region (and every engine built on it) lives; `write` must be
    /// writable, `exec` executable, and both must alias the same bytes.
    pub unsafe fn from_raw(exec: *mut u8, write: *mut u8, size: usize) -> JitRegion {
        JitRegion { exec, write, size }
    }

    /// Base of the executable alias.
    pub fn exec(&self) -> *const u8 {
        self.exec
    }

    /// Base of the writable alias.
    pub fn write(&self) -> *mut u8 {
        self.write
    }

    /// Size in bytes.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Call before writing code into the region. On hosts whose JIT memory
    /// toggles between writable and executable (Apple), this switches the
    /// region to writable; elsewhere it is a no-op (the write alias is
    /// always writable).
    pub fn begin_write(&self) {
        #[cfg(target_vendor = "apple")]
        {
            // SAFETY: pthread_jit_write_protect_np is a libSystem function
            // taking an int; it affects only this thread's MAP_JIT regions.
            unsafe { pthread_jit_write_protect_np(0) };
        }
    }

    /// Call after writing and flushing code, before it runs: switches the
    /// region back to executable on Apple hosts; a no-op elsewhere.
    pub fn end_write(&self) {
        #[cfg(target_vendor = "apple")]
        {
            // SAFETY: same as `begin_write`; 1 restores execute permission.
            unsafe { pthread_jit_write_protect_np(1) };
        }
    }
}

/// Allocate executable memory the host allows. On iOS the app must pass the
/// region in (see `vane_config_set_jit_region`); this function fails there.
pub fn map_jit(size: usize) -> Result<JitRegion, Errno> {
    let size = (size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    #[cfg(target_os = "linux")]
    {
        // A memfd mapped twice: once writable, once executable. W^X, no RWX.
        let name = b"vane-jit\0";
        // SAFETY: `name` is a NUL-terminated byte string literal.
        let fd =
            unsafe { libc::memfd_create(name.as_ptr() as *const libc::c_char, libc::MFD_CLOEXEC) };
        if fd >= 0 {
            // SAFETY: `fd` is a fresh memfd; ftruncate only sets its size.
            if unsafe { libc::ftruncate(fd, size as libc::off_t) } == 0 {
                // SAFETY: `fd` is an open memfd of `size` bytes; the mapping
                // is a shared, page-aligned slice of it.
                let w = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        size,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd,
                        0,
                    )
                };
                // SAFETY: same memfd and offset as the writable mapping.
                let x = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        size,
                        libc::PROT_READ | libc::PROT_EXEC,
                        libc::MAP_SHARED,
                        fd,
                        0,
                    )
                };
                // SAFETY: `fd` is owned by this function and not closed yet.
                unsafe { libc::close(fd) };
                if w != libc::MAP_FAILED && x != libc::MAP_FAILED {
                    return Ok(JitRegion {
                        exec: x as *mut u8,
                        write: w as *mut u8,
                        size,
                    });
                }
                // SAFETY: each mapping is live and `size` bytes long.
                if w != libc::MAP_FAILED {
                    unsafe { libc::munmap(w, size) };
                }
                // SAFETY: same as above.
                if x != libc::MAP_FAILED {
                    unsafe { libc::munmap(x, size) };
                }
            } else {
                // SAFETY: `fd` is owned here and not closed yet.
                unsafe { libc::close(fd) };
            }
        }
        // Fallback: one RWX mapping, where the host allows it.
        // SAFETY: anonymous private RWX mapping of `size` bytes at a
        // host-chosen address; MAP_FAILED is checked.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(io_errno(&io::Error::last_os_error()));
        }
        Ok(JitRegion {
            exec: p as *mut u8,
            write: p as *mut u8,
            size,
        })
    }
    #[cfg(target_vendor = "apple")]
    {
        // MAP_JIT memory: writable or executable per thread, switched with
        // `begin_write`/`end_write`. Hardened iOS processes cannot map it
        // here; they pass a debugger-prepared region via `from_raw` instead.
        // SAFETY: anonymous private RWX+MAP_JIT mapping of `size` bytes at a
        // host-chosen address; MAP_FAILED is checked.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_JIT,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(libc::EPERM);
        }
        Ok(JitRegion {
            exec: p as *mut u8,
            write: p as *mut u8,
            size,
        })
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = size;
        Err(libc::ENOSYS)
    }
}

/// Make freshly written code visible to instruction fetch.
pub fn flush_icache(_addr: *const u8, _len: usize) {
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    // SAFETY: the asm statements only perform cache maintenance on the
    // caller-supplied code range; they declare no memory operands and do not
    // touch the stack or flags. The caller passes its own JIT region.
    unsafe {
        // dc cvau on every cache line, then ic ivau on every line.
        let mut p = (_addr as usize) & !63;
        let end = (_addr as usize) + _len;
        while p < end {
            core::arch::asm!("dc cvau, {0}", in(reg) p, options(nostack));
            p += 64;
        }
        core::arch::asm!("dsb ish", options(nostack));
        let mut p = (_addr as usize) & !63;
        while p < end {
            core::arch::asm!("ic ivau, {0}", in(reg) p, options(nostack));
            p += 64;
        }
        core::arch::asm!("dsb ish", "isb", options(nostack));
    }
    #[cfg(target_vendor = "apple")]
    // SAFETY: sys_icache_invalidate accepts any code range; the caller passes
    // its own JIT region.
    unsafe {
        extern "C" {
            fn sys_icache_invalidate(start: *const libc::c_void, len: usize);
        }
        sys_icache_invalidate(_addr as *const libc::c_void, _len);
    }
}

/// The host CPU's `CTR_EL0`, when it can be read; a conservative default
/// otherwise (64-byte lines, DIC=0 so guests always issue `ic ivau`).
pub fn host_ctr_el0() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let v: u64;
        // SAFETY: CTR_EL0 is readable at EL0 and the asm only writes `v`.
        unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) v) };
        v
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0x8444_c004
    }
}
