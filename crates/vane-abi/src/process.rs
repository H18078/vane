// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The process: guest address space, fds, rootfs, startup, and the hook
//! object the dispatcher calls back into.

use crate::abi::*;
use crate::paths;
use crate::syscall;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use vane_core::elf::load_elf;
use vane_core::space::{AddressSpace, Fault, PERM_R, PERM_W};
use vane_host::JitRegion;
use vane_jit::{CpuState, Engine, Flow, Hooks, RunResult, SyscallOut, TlbAction};

pub struct ProcessOptions {
    pub root: PathBuf,
    /// Guest path of the program, e.g. `/bin/hello`.
    pub program: Vec<u8>,
    pub argv: Vec<Vec<u8>>,
    pub envp: Vec<Vec<u8>>,
    /// Guest memory arena, in bytes (default 512 MiB).
    pub arena_bytes: usize,
}

impl Default for ProcessOptions {
    fn default() -> Self {
        ProcessOptions {
            root: PathBuf::from("."),
            program: Vec::new(),
            argv: Vec::new(),
            envp: Vec::new(),
            arena_bytes: 512 << 20,
        }
    }
}

pub struct DirState {
    pub loaded: bool,
    pub entries: Vec<DirEntryOut>,
    pub pos: usize,
}

pub struct DirEntryOut {
    pub ino: u64,
    pub dtype: u8,
    pub name: Vec<u8>,
}

pub enum FdKind {
    Stdio(i32),
    File(File),
    Dir(DirState),
}

pub struct FdEntry {
    pub kind: FdKind,
    pub guest_path: Option<Vec<u8>>,
    pub host_path: Option<Vec<u8>>,
    pub flags: i32,
}

pub struct ProcEnv {
    pub root: PathBuf,
    pub cwd: Vec<u8>,
    pub fds: Vec<Option<FdEntry>>,
    pub pid: i32,
    pub ppid: i32,
    pub tid: i32,
    pub pgid: i32,
    pub umask: u32,
    pub argv: Vec<Vec<u8>>,
    pub envp: Vec<Vec<u8>>,
    pub program: Vec<u8>,
    pub pending_tlb: TlbAction,
    pub verbose: bool,
    pub arena_bytes: usize,
}

pub struct Process {
    pub space: Box<AddressSpace>,
    pub engine: Engine,
    pub env: ProcEnv,
}

/// Guest-memory helpers: faults become EFAULT.
pub fn read_guest(space: &mut AddressSpace, addr: u64, buf: &mut [u8]) -> Result<(), i32> {
    if buf.is_empty() {
        return Ok(());
    }
    if addr == 0 {
        return Err(EFAULT);
    }
    space.read_bytes(addr, buf).map_err(|_| EFAULT)
}

pub fn write_guest(space: &mut AddressSpace, addr: u64, data: &[u8]) -> Result<(), i32> {
    if data.is_empty() {
        return Ok(());
    }
    if addr == 0 {
        return Err(EFAULT);
    }
    space.write_bytes(addr, data).map_err(|_| EFAULT)
}

pub fn read_cstring(space: &mut AddressSpace, addr: u64, max: usize) -> Result<Vec<u8>, i32> {
    if addr == 0 {
        return Err(EFAULT);
    }
    let mut out = Vec::new();
    let mut a = addr;
    while out.len() < max {
        let off = (a & 0xFFF) as usize;
        let chunk = (max - out.len()).min(4096 - off);
        let mut buf = vec![0u8; chunk];
        space.read_bytes(a, &mut buf).map_err(|_| EFAULT)?;
        if let Some(pos) = buf.iter().position(|&b| b == 0) {
            out.extend_from_slice(&buf[..pos]);
            return Ok(out);
        }
        out.extend_from_slice(&buf);
        a = a.wrapping_add(chunk as u64);
    }
    Err(ENAMETOOLONG)
}

impl ProcEnv {
    pub fn fd_get(&self, fd: i32) -> Result<&FdEntry, i32> {
        if fd < 0 {
            return Err(EBADF);
        }
        match self.fds.get(fd as usize) {
            Some(Some(e)) => Ok(e),
            _ => Err(EBADF),
        }
    }

    pub fn fd_get_mut(&mut self, fd: i32) -> Result<&mut FdEntry, i32> {
        if fd < 0 {
            return Err(EBADF);
        }
        match self.fds.get_mut(fd as usize) {
            Some(Some(e)) => Ok(e),
            _ => Err(EBADF),
        }
    }

    pub fn alloc_fd(&mut self, entry: FdEntry, min: usize) -> Result<i32, i32> {
        let mut i = min;
        while i < self.fds.len() {
            if self.fds[i].is_none() {
                self.fds[i] = Some(entry);
                return Ok(i as i32);
            }
            i += 1;
        }
        if self.fds.len() >= 1024 {
            return Err(EMFILE);
        }
        self.fds.push(Some(entry));
        Ok((self.fds.len() - 1) as i32)
    }

    pub fn fd_close(&mut self, fd: i32) -> Result<(), i32> {
        if (0..3).contains(&fd) && self.fds.get(fd as usize).is_some_and(|e| e.is_some()) {
            // Closing stdio: drop the mapping but keep the slot.
            self.fds[fd as usize] = None;
            return Ok(());
        }
        if self.fd_get(fd).is_err() {
            return Err(EBADF);
        }
        self.fds[fd as usize] = None;
        Ok(())
    }

    pub fn fd_dup(&mut self, fd: i32, min: usize) -> Result<i32, i32> {
        let e = self.fd_get(fd)?;
        let kind = match &e.kind {
            FdKind::Stdio(n) => FdKind::Stdio(*n),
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
        let ne = FdEntry {
            kind,
            guest_path: e.guest_path.clone(),
            host_path: e.host_path.clone(),
            flags: e.flags,
        };
        self.alloc_fd(ne, min)
    }

    pub fn fd_read(&mut self, fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
        let e = self.fd_get_mut(fd)?;
        match &mut e.kind {
            FdKind::Stdio(n) => host_read(*n, buf),
            FdKind::File(f) => loop {
                match f.read(buf) {
                    Ok(n) => return Ok(n),
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(vane_host::io_errno(&err)),
                }
            },
            FdKind::Dir(_) => Err(EISDIR),
        }
    }

    pub fn fd_write(&mut self, fd: i32, buf: &[u8]) -> Result<usize, i32> {
        let e = self.fd_get_mut(fd)?;
        match &mut e.kind {
            FdKind::Stdio(n) => host_write(*n, buf),
            FdKind::File(f) => loop {
                match f.write(buf) {
                    Ok(n) => return Ok(n),
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(vane_host::io_errno(&err)),
                }
            },
            FdKind::Dir(_) => Err(EBADF),
        }
    }

    pub fn fd_pread(&mut self, fd: i32, buf: &mut [u8], off: u64) -> Result<usize, i32> {
        let e = self.fd_get_mut(fd)?;
        match &mut e.kind {
            FdKind::File(f) => f.read_at(buf, off).map_err(|err| vane_host::io_errno(&err)),
            FdKind::Stdio(_) => Err(ESPIPE),
            FdKind::Dir(_) => Err(EISDIR),
        }
    }

    pub fn fd_pwrite(&mut self, fd: i32, buf: &[u8], off: u64) -> Result<usize, i32> {
        let e = self.fd_get_mut(fd)?;
        match &mut e.kind {
            FdKind::File(f) => f
                .write_at(buf, off)
                .map_err(|err| vane_host::io_errno(&err)),
            FdKind::Stdio(_) => Err(ESPIPE),
            FdKind::Dir(_) => Err(EBADF),
        }
    }

    pub fn fd_lseek(&mut self, fd: i32, off: i64, whence: i32) -> Result<i64, i32> {
        let e = self.fd_get_mut(fd)?;
        match &mut e.kind {
            FdKind::File(f) => {
                let pos = match whence {
                    0 => SeekFrom::Start(off as u64),
                    1 => SeekFrom::Current(off),
                    2 => SeekFrom::End(off),
                    _ => return Err(EINVAL),
                };
                f.seek(pos)
                    .map(|p| p as i64)
                    .map_err(|err| vane_host::io_errno(&err))
            }
            FdKind::Stdio(_) => Err(ESPIPE),
            FdKind::Dir(_) => Err(EINVAL),
        }
    }

    pub fn fd_meta(&mut self, fd: i32) -> Result<vane_host::Meta, i32> {
        let e = self.fd_get_mut(fd)?;
        match &e.kind {
            FdKind::File(f) => f
                .metadata()
                .map(|m| vane_host::meta_from(&m))
                .map_err(|err| vane_host::io_errno(&err)),
            FdKind::Stdio(n) => Ok(stdio_meta(*n)),
            FdKind::Dir(_) => {
                let hp = e.host_path.clone().ok_or(EBADF)?;
                vane_host::stat_bytes(&hp, true)
            }
        }
    }

    /// Fill a dir fd's entries the first time getdents asks: ".", "..", then
    /// the sorted listing, all with Linux DT_* types.
    pub fn fd_load_dir(&mut self, fd: i32) -> Result<(), i32> {
        let e = self.fd_get_mut(fd)?;
        let hp = e.host_path.clone().ok_or(EBADF)?;
        let d = match &mut e.kind {
            FdKind::Dir(d) => d,
            _ => return Err(ENOTDIR),
        };
        if d.loaded {
            return Ok(());
        }
        let mut entries = Vec::new();
        let self_ino = vane_host::stat_bytes(&hp, true).map(|m| m.ino).unwrap_or(0);
        entries.push(DirEntryOut {
            ino: self_ino,
            dtype: 4,
            name: b".".to_vec(),
        });
        entries.push(DirEntryOut {
            ino: self_ino,
            dtype: 4,
            name: b"..".to_vec(),
        });
        for ent in vane_host::list_dir(&hp)? {
            entries.push(DirEntryOut {
                ino: ent.ino,
                dtype: ent.dtype,
                name: ent.name,
            });
        }
        d.entries = entries;
        d.loaded = true;
        Ok(())
    }

    pub fn resolve(&self, dirfd: i32, path: &[u8]) -> Result<(Vec<u8>, PathBuf), i32> {
        let base = if dirfd == AT_FDCWD {
            None
        } else {
            let e = self.fd_get(dirfd)?;
            e.guest_path.clone()
        };
        let guest = paths::normalize(&self.cwd, base.as_deref(), path)?;
        let host = paths::host_path(&self.root, &guest);
        Ok((guest, host))
    }
}

fn stdio_meta(n: i32) -> vane_host::Meta {
    // A character device, so isatty-mindful programs can tell it is not a tty
    // only through ioctl (which answers ENOTTY).
    vane_host::Meta {
        mode: 0o020000 | 0o600,
        nlink: 1,
        blksize: 4096,
        dev: n as u64,
        ino: n as u64,
        ..Default::default()
    }
}

pub fn host_read(n: i32, buf: &mut [u8]) -> Result<usize, i32> {
    loop {
        // SAFETY: `n` is a host stdio descriptor owned by this process and
        // `buf` is a live writable slice of `buf.len()` bytes.
        let r = unsafe { libc::read(n, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if r < 0 {
            let e = vane_host::io_errno(&std::io::Error::last_os_error());
            if e == EINTR {
                continue;
            }
            return Err(e);
        }
        return Ok(r as usize);
    }
}

pub fn host_write(n: i32, buf: &[u8]) -> Result<usize, i32> {
    loop {
        // SAFETY: `n` is a host stdio descriptor owned by this process and
        // `buf` is a live readable slice of `buf.len()` bytes.
        let r = unsafe { libc::write(n, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if r < 0 {
            let e = vane_host::io_errno(&std::io::Error::last_os_error());
            if e == EINTR {
                continue;
            }
            return Err(e);
        }
        return Ok(r as usize);
    }
}

impl Process {
    /// `"identity"` when guest pages are host pages, `"tlb"` for the
    /// frame-based space with a software TLB.
    pub fn memory_mode(&self) -> &'static str {
        if self.space.is_identity() {
            "identity"
        } else {
            "tlb"
        }
    }

    pub fn new(opts: &ProcessOptions, region: JitRegion) -> Result<Process, String> {
        let root = std::fs::canonicalize(&opts.root)
            .map_err(|e| format!("root directory {:?}: {}", opts.root, e))?;
        if !root.is_dir() {
            return Err(format!("root {:?} is not a directory", root));
        }
        let arena_bytes = if opts.arena_bytes == 0 {
            512 << 20
        } else {
            opts.arena_bytes
        };
        // An identity space (guest VA == host VA) is tried first; VANE_MEM=tlb
        // forces the frame-based space (for comparison and for hosts that
        // cannot reserve the window).
        let force_tlb = std::env::var_os("VANE_MEM").is_some_and(|v| v == "tlb");
        let identity = if force_tlb {
            None
        } else {
            AddressSpace::new_identity(
                vane_core::space::IDENTITY_BASE,
                vane_core::space::IDENTITY_LEN,
            )
            .ok()
        };
        let mut space = Box::new(match identity {
            Some(s) => s,
            None => AddressSpace::new(arena_bytes).map_err(|e| format!("arena: errno {}", e))?,
        });

        let guest_prog = paths::normalize(b"/", None, &opts.program)
            .map_err(|e| format!("program path: errno {}", e))?;
        let host_prog = paths::host_path(&root, &guest_prog);
        let image =
            std::fs::read(&host_prog).map_err(|e| format!("program {:?}: {}", host_prog, e))?;
        let info = load_elf(&mut space, &image).map_err(|e| e.to_string())?;
        space.init_brk(info.brk_start);

        let argv = if opts.argv.is_empty() {
            vec![guest_prog.clone()]
        } else {
            opts.argv.clone()
        };
        let sp = setup_stack(&mut space, &info, &argv, &opts.envp, &guest_prog)?;

        let mut engine = Engine::new(region)?;
        {
            let st = engine.state();
            *st = CpuState::new();
            st.pc = info.entry;
            st.sp = sp;
        }

        let env = ProcEnv {
            root,
            cwd: b"/".to_vec(),
            fds: vec![
                Some(FdEntry {
                    kind: FdKind::Stdio(0),
                    guest_path: None,
                    host_path: None,
                    flags: 0,
                }),
                Some(FdEntry {
                    kind: FdKind::Stdio(1),
                    guest_path: None,
                    host_path: None,
                    flags: 1,
                }),
                Some(FdEntry {
                    kind: FdKind::Stdio(2),
                    guest_path: None,
                    host_path: None,
                    flags: 1,
                }),
            ],
            pid: 1,
            ppid: 0,
            tid: 1,
            pgid: 1,
            umask: 0o022,
            argv,
            envp: opts.envp.clone(),
            program: guest_prog,
            pending_tlb: TlbAction::None,
            verbose: false,
            arena_bytes,
        };
        Ok(Process { space, engine, env })
    }

    pub fn run(&mut self) -> RunResult {
        let Process { space, engine, env } = self;
        let mut hooks = Runner { env };
        engine.run(space, &mut hooks)
    }
}

struct Runner<'a> {
    env: &'a mut ProcEnv,
}

impl<'a> Hooks for Runner<'a> {
    fn syscall(
        &mut self,
        cpu: &mut CpuState,
        space: &mut AddressSpace,
        nr: u64,
        args: [u64; 6],
    ) -> SyscallOut {
        syscall::handle(self.env, cpu, space, nr, args)
    }

    fn system(&mut self, cpu: &mut CpuState, space: &mut AddressSpace, insn: u32, pc: u64) -> Flow {
        syscall::emulate_system(self.env, cpu, space, insn, pc)
    }

    fn fault(&mut self, cpu: &CpuState) -> Flow {
        let what = match cpu.exit_extra2 {
            1 => "read",
            2 => "write",
            _ => "access",
        };
        Flow::Error(format!(
            "segmentation fault at pc {:#x}: {} of {:#x} (signal 11)",
            cpu.pc, what, cpu.exit_extra
        ))
    }

    fn unsupported(&mut self, _cpu: &CpuState, pc: u64, insn: u32) -> Flow {
        Flow::Error(format!(
            "unsupported instruction {:#010x} at pc {:#x}",
            insn, pc
        ))
    }

    fn take_tlb_action(&mut self) -> TlbAction {
        let a = self.env.pending_tlb;
        self.env.pending_tlb = TlbAction::None;
        a
    }
}

fn setup_stack(
    space: &mut AddressSpace,
    info: &vane_core::elf::ElfInfo,
    argv: &[Vec<u8>],
    envp: &[Vec<u8>],
    guest_prog: &[u8],
) -> Result<u64, String> {
    let stack_top = space.stack_top();
    const STACK_SIZE: u64 = 8 << 20;
    let base = stack_top - STACK_SIZE;
    space
        .map_anon(base, STACK_SIZE, PERM_R | PERM_W, true)
        .map_err(|e| format!("stack map: errno {}", e))?;

    fn push(space: &mut AddressSpace, sp: &mut u64, data: &[u8]) -> Result<u64, String> {
        *sp -= data.len() as u64;
        space
            .write_bytes(*sp, data)
            .map_err(|f: Fault| format!("stack write fault {:#x}", f.addr))?;
        Ok(*sp)
    }

    let mut sp = stack_top;

    let plat = push(space, &mut sp, b"aarch64\0")?;
    let mut execfn_b = guest_prog.to_vec();
    execfn_b.push(0);
    let execfn = push(space, &mut sp, &execfn_b)?;
    let mut rnd = [0u8; 16];
    vane_host::fill_random(&mut rnd).map_err(|e| format!("getrandom: errno {}", e))?;
    let random = push(space, &mut sp, &rnd)?;

    let mut argv_ptrs = Vec::with_capacity(argv.len());
    for a in argv {
        let mut s = a.clone();
        s.push(0);
        argv_ptrs.push(push(space, &mut sp, &s)?);
    }
    let mut envp_ptrs = Vec::with_capacity(envp.len());
    for e in envp {
        let mut s = e.clone();
        s.push(0);
        envp_ptrs.push(push(space, &mut sp, &s)?);
    }

    let pairs: Vec<(u64, u64)> = vec![
        (at::PHDR, info.phdr),
        (at::PHENT, info.phent as u64),
        (at::PHNUM, info.phnum as u64),
        (at::PAGESZ, 4096),
        (at::BASE, 0),
        (at::FLAGS, 0),
        (at::ENTRY, info.entry),
        (at::UID, 0),
        (at::EUID, 0),
        (at::GID, 0),
        (at::EGID, 0),
        (at::PLATFORM, plat),
        (at::HWCAP, 0),
        (at::SECURE, 0),
        (at::RANDOM, random),
        (at::HWCAP2, 0),
        (at::EXECFN, execfn),
    ];
    // The pointer block below the strings is argc, argv[], NULL, envp[],
    // NULL, auxv[]. Its size is fixed, so align its start such that the final
    // sp lands on a 16-byte boundary (the ABI requires sp 16-aligned at the
    // entry point).
    let block = 8 * (argv_ptrs.len() + envp_ptrs.len() + 3) + 16 * (pairs.len() + 1);
    // After pushing `block` bytes sp will be `(sp - block) & !0xF`, so start
    // the pushes `block` bytes above that.
    sp = ((sp - block as u64) & !0xF) + block as u64;
    // Push descending: terminator, pairs reversed, env NULL, envptrs reversed,
    // argv NULL, argvptrs reversed, argc.
    push(space, &mut sp, &[0u8; 16])?;
    for (k, v) in pairs.iter().rev() {
        let mut b = [0u8; 16];
        b[0..8].copy_from_slice(&k.to_le_bytes());
        b[8..16].copy_from_slice(&v.to_le_bytes());
        push(space, &mut sp, &b)?;
    }
    push(space, &mut sp, &0u64.to_le_bytes())?;
    for p in envp_ptrs.iter().rev() {
        push(space, &mut sp, &p.to_le_bytes())?;
    }
    push(space, &mut sp, &0u64.to_le_bytes())?;
    for p in argv_ptrs.iter().rev() {
        push(space, &mut sp, &p.to_le_bytes())?;
    }
    push(space, &mut sp, &(argv.len() as u64).to_le_bytes())?;
    debug_assert!(sp % 16 == 0);
    Ok(sp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack_layout(argv: &[&[u8]], envp: &[&[u8]]) -> (u64, Box<AddressSpace>) {
        let mut space = Box::new(AddressSpace::new(64 * 4096).unwrap());
        let info = vane_core::elf::ElfInfo {
            entry: 0x400000,
            phdr: 0x400040,
            phent: 56,
            phnum: 2,
            bias: 0,
            brk_start: 0x420000,
            has_dynamic: false,
        };
        let argv: Vec<Vec<u8>> = argv.iter().map(|a| a.to_vec()).collect();
        let envp: Vec<Vec<u8>> = envp.iter().map(|e| e.to_vec()).collect();
        let sp = setup_stack(&mut space, &info, &argv, &envp, b"/bin/x").unwrap();
        (sp, space)
    }

    fn read_u64(space: &mut AddressSpace, addr: u64) -> u64 {
        let mut b = [0u8; 8];
        space.read_bytes(addr, &mut b).unwrap();
        u64::from_le_bytes(b)
    }

    fn read_cstr(space: &mut AddressSpace, addr: u64) -> Vec<u8> {
        let mut out = Vec::new();
        for i in 0..256u64 {
            let mut b = [0u8; 1];
            space.read_bytes(addr + i, &mut b).unwrap();
            if b[0] == 0 {
                break;
            }
            out.push(b[0]);
        }
        out
    }

    #[test]
    fn initial_stack_has_intact_strings_and_pointers() {
        let argv: &[&[u8]] = &[b"/bin/envdump", b"a1", b"b 2"];
        let envp: &[&[u8]] = &[b"HOME=/h", b"PATH=/bin", b"VANE_TEST_VAR=xyz"];
        let (sp, mut space) = stack_layout(argv, envp);
        assert_eq!(sp % 16, 0, "sp must be 16-byte aligned");
        assert_eq!(read_u64(&mut space, sp), 3, "argc");
        for (i, a) in argv.iter().enumerate() {
            let p = read_u64(&mut space, sp + 8 + 8 * i as u64);
            assert_eq!(read_cstr(&mut space, p), *a, "argv[{}]", i);
        }
        assert_eq!(read_u64(&mut space, sp + 8 + 8 * argv.len() as u64), 0);
        for (i, e) in envp.iter().enumerate() {
            let p = read_u64(&mut space, sp + 8 + 8 * (argv.len() + 1 + i) as u64);
            assert_eq!(read_cstr(&mut space, p), *e, "envp[{}]", i);
        }
        assert_eq!(
            read_u64(
                &mut space,
                sp + 8 + 8 * (argv.len() + 1 + envp.len()) as u64
            ),
            0
        );
        // auxv starts after that NULL and ends with AT_NULL.
        let aux = sp + 8 * (argv.len() + envp.len() + 3) as u64;
        let mut a = aux;
        let mut seen = 0;
        loop {
            let k = read_u64(&mut space, a);
            if k == 0 {
                break;
            }
            seen += 1;
            a += 16;
            assert!(seen < 64);
        }
        assert!(seen >= 10, "expected a real auxv, saw {} entries", seen);
    }
}
