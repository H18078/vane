// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A guest address space: 48-bit guest virtual addresses, vane's own page
//! table, 4 KiB frames in the arena, VMAs for demand paging.

use crate::arena::{Arena, FRAME_SIZE};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use vane_host::Errno;

pub const PAGE_SIZE: u64 = 4096;
pub const PAGE_MASK: u64 = 0xfff;
pub const PERM_R: u8 = 1;
pub const PERM_W: u8 = 2;
pub const PERM_X: u8 = 4;

/// Guest user address space limit: 48 bits.
pub const VA_LIMIT: u64 = 1 << 48;
/// Where top-down anonymous mappings start (framed mode).
pub const MMAP_TOP: u64 = 0x7f00_0000_0000;
/// Where ET_DYN (PIE) guests are loaded when there is no identity window.
pub const PIE_BASE: u64 = 0x20_0000_0000;
/// Default top of the guest stack (framed mode).
pub const STACK_TOP_DEFAULT: u64 = 0x7fff_f000_0000;
/// The identity window tried on Linux hosts: guest VA == host VA inside
/// `[IDENTITY_BASE, IDENTITY_BASE + IDENTITY_LEN)`. Its base is the link
/// address of a default static ET_EXEC, so existing static binaries fit.
pub const IDENTITY_BASE: u64 = 0x40_0000;
pub const IDENTITY_LEN: u64 = 0x7FC0_0000; // up to 0x8000_0000
/// Stack reserved at the top of an identity window (8 MiB stack + 1 MiB gap).
const STACK_RESERVE: u64 = (8 << 20) + (1 << 20);

/// Host helpers for identity mode: guest pages are host pages inside the
/// space's own window, so mapping, protection and release act on the host
/// directly. Callers check that the range lies inside the window.
fn host_map_fixed(addr: u64, len: u64, prot: i32) -> Result<(), Errno> {
    debug_assert!(addr & PAGE_MASK == 0 && len & PAGE_MASK == 0 && len != 0);
    // SAFETY: `addr`/`len` are page aligned and describe a range inside the
    // space's reserved window (checked by the callers); MAP_FIXED replaces
    // only pages this space already owns, with a fresh anonymous mapping.
    let r = unsafe {
        libc::mmap(
            addr as *mut libc::c_void,
            len as usize,
            prot,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
            -1,
            0,
        )
    };
    if r == libc::MAP_FAILED {
        Err(std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOMEM))
    } else {
        Ok(())
    }
}

fn host_protect(addr: u64, len: u64, prot: i32) -> Result<(), Errno> {
    // SAFETY: the range lies inside the space's window and is page aligned.
    let r = unsafe { libc::mprotect(addr as *mut libc::c_void, len as usize, prot) };
    if r != 0 {
        Err(std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EINVAL))
    } else {
        Ok(())
    }
}

/// Host protection for guest permissions; any access permission implies read.
fn host_prot(perms: u8) -> i32 {
    let mut p = 0;
    if perms & (PERM_R | PERM_W | PERM_X) != 0 {
        p |= libc::PROT_READ;
    }
    if perms & PERM_W != 0 {
        p |= libc::PROT_WRITE;
    }
    if perms & PERM_X != 0 {
        p |= libc::PROT_EXEC;
    }
    p
}

#[derive(Clone, Copy, Debug)]
pub struct Pte {
    pub frame: u32,
    pub perms: u8,
}

#[derive(Clone)]
pub enum VmaKind {
    Anon,
    File {
        file: Arc<File>,
        /// Offset in the file of the byte at `vma.start`.
        offset: u64,
        shared: bool,
    },
}

#[derive(Clone)]
pub struct Vma {
    pub start: u64,
    pub end: u64,
    pub perms: u8,
    pub kind: VmaKind,
}

#[derive(Clone, Copy, Debug)]
pub struct Resolved {
    pub frame: u32,
    pub perms: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Fault {
    pub addr: u64,
    /// The access that faulted: `PERM_R`, `PERM_W` or `PERM_X`.
    pub access: u8,
}

pub struct AddressSpace {
    /// Frame pool (framed mode). `None` in identity mode.
    arena: Option<Arena>,
    /// Set in identity mode: `(base, len)` of the host window that is both
    /// the guest's and the host's address space.
    window: Option<(u64, u64)>,
    pie_base: u64,
    stack_top: u64,
    pt: BTreeMap<u64, Pte>,
    vmas: BTreeMap<u64, Vma>,
    pub mmap_top: u64,
    pub brk_start: u64,
    pub brk: u64,
    pub brk_limit: u64,
}

fn align_up(x: u64, a: u64) -> u64 {
    (x + a - 1) & !(a - 1)
}

impl AddressSpace {
    pub fn new(arena_bytes: usize) -> Result<AddressSpace, Errno> {
        Ok(AddressSpace {
            arena: Some(Arena::new(arena_bytes)?),
            window: None,
            pie_base: PIE_BASE,
            stack_top: STACK_TOP_DEFAULT,
            pt: BTreeMap::new(),
            vmas: BTreeMap::new(),
            mmap_top: MMAP_TOP,
            brk_start: 0,
            brk: 0,
            brk_limit: 0,
        })
    }

    /// Try to make an identity space: guest pages are host pages inside
    /// `[base, base + len)`. The window is reserved with a hint (never
    /// MAP_FIXED), so it fails cleanly when the host has something there and
    /// the caller keeps the frame-based space.
    pub fn new_identity(base: u64, len: u64) -> Result<AddressSpace, Errno> {
        if base & PAGE_MASK != 0 || len == 0 || base.checked_add(len).is_none() {
            return Err(libc::EINVAL);
        }
        // SAFETY: an anonymous reservation at a hint address is always valid;
        // with no MAP_FIXED the kernel relocates instead of replacing.
        let r = unsafe {
            libc::mmap(
                base as *mut libc::c_void,
                len as usize,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if r == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::ENOMEM));
        }
        if r as u64 != base {
            // SAFETY: `r` is the reservation made just above.
            unsafe { libc::munmap(r, len as usize) };
            return Err(libc::ENOMEM);
        }
        let end = base + len;
        Ok(AddressSpace {
            arena: None,
            window: Some((base, len)),
            pie_base: (base + len / 2) & !0xFFFF,
            stack_top: end,
            pt: BTreeMap::new(),
            vmas: BTreeMap::new(),
            mmap_top: end - STACK_RESERVE,
            brk_start: 0,
            brk: 0,
            brk_limit: 0,
        })
    }

    /// Whether guest pages are host pages (identity window).
    pub fn is_identity(&self) -> bool {
        self.window.is_some()
    }

    pub fn stack_top(&self) -> u64 {
        self.stack_top
    }

    pub fn pie_base(&self) -> u64 {
        self.pie_base
    }

    /// Host address of a frame: its arena frame, or (identity) the guest page.
    pub fn frame_addr(&self, frame: u32) -> u64 {
        match &self.arena {
            Some(a) => a.addr(frame),
            None => {
                let (base, _) = self.window.expect("identity window");
                base + u64::from(frame) * PAGE_SIZE
            }
        }
    }

    /// Map/commit `[start, end)` inside the identity window with `perms`.
    fn host_commit(&self, start: u64, end: u64, perms: u8) -> Result<(), Errno> {
        let (base, len) = self.window.expect("identity window");
        if start < base || end > base + len || start & PAGE_MASK != 0 || end < start {
            return Err(libc::EINVAL);
        }
        if end == start {
            return Ok(());
        }
        host_map_fixed(start, end - start, host_prot(perms))
    }

    fn host_protect_range(&self, start: u64, end: u64, perms: u8) -> Result<(), Errno> {
        let (base, len) = self.window.expect("identity window");
        if start < base || end > base + len || start & PAGE_MASK != 0 || end < start {
            return Err(libc::EINVAL);
        }
        if end == start {
            return Ok(());
        }
        host_protect(start, end - start, host_prot(perms))
    }

    fn copy_from_frame(&self, frame: u32, off: usize, out: &mut [u8]) {
        debug_assert!(off + out.len() <= FRAME_SIZE);
        // SAFETY: `frame` came from `lookup` in this space; the frame's page
        // is committed (arena) or mapped by its VMA (identity), and
        // `off + out.len() <= FRAME_SIZE`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (self.frame_addr(frame) as *const u8).add(off),
                out.as_mut_ptr(),
                out.len(),
            );
        }
    }

    fn copy_to_frame(&self, frame: u32, off: usize, data: &[u8]) {
        debug_assert!(off + data.len() <= FRAME_SIZE);
        // SAFETY: as in `copy_from_frame`; the host page is writable because
        // `lookup` checked `PERM_W`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr(),
                (self.frame_addr(frame) as *mut u8).add(off),
                data.len(),
            );
        }
    }

    fn remove_pt(&mut self, start: u64, end: u64) {
        let lo = start >> 12;
        let hi = end >> 12;
        let keys: Vec<u64> = self.pt.range(lo..hi).map(|(k, _)| *k).collect();
        for k in keys {
            if let Some(pte) = self.pt.remove(&k) {
                if let Some(a) = &mut self.arena {
                    a.free(pte.frame);
                }
            }
        }
    }

    // ------------------------------------------------------------ VMAs

    pub fn find_vma(&self, addr: u64) -> Option<&Vma> {
        let (_, v) = self.vmas.range(..=addr).next_back()?;
        if addr < v.end {
            Some(v)
        } else {
            None
        }
    }

    fn overlaps(&self, start: u64, end: u64) -> bool {
        // Any VMA intersecting [start, end)?
        if let Some((_, v)) = self.vmas.range(..end).next_back() {
            if v.end > start {
                return true;
            }
        }
        false
    }

    /// Insert a VMA, splitting nothing; callers guarantee no overlap.
    fn insert_vma(&mut self, vma: Vma) {
        self.vmas.insert(vma.start, vma);
    }

    /// Cut the VMA containing `addr` at `addr` if the cut is strictly inside.
    fn split_at(&mut self, addr: u64) {
        if addr == 0 || addr & PAGE_MASK != 0 {
            return;
        }
        let key = match self.vmas.range(..addr).next_back() {
            Some((&k, v)) if v.start < addr && addr < v.end => k,
            _ => return,
        };
        let Some(mut v) = self.vmas.remove(&key) else {
            return; // unreachable: `key` was just found by the range query
        };
        let right = Vma {
            start: addr,
            end: v.end,
            perms: v.perms,
            kind: v.kind.clone(),
        };
        v.end = addr;
        self.vmas.insert(key, v);
        self.vmas.insert(addr, right);
    }

    fn free_frames_in(&mut self, start: u64, end: u64) {
        self.remove_pt(start, end);
        if self.window.is_some() {
            // Identity: give the host pages back as a PROT_NONE reservation.
            let _ = self.host_commit(start, end, 0);
        }
    }

    /// Remove all VMAs and frames in `[start, end)`, splitting at the edges.
    fn unmap_range(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        self.split_at(start);
        self.split_at(end);
        let keys: Vec<u64> = self
            .vmas
            .range(..end)
            .filter(|(_, v)| v.start >= start)
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            self.vmas.remove(&k);
        }
        self.free_frames_in(start, end);
    }

    // ------------------------------------------------------------ mmap family

    fn range_free(&self, start: u64, end: u64) -> bool {
        !self.overlaps(start, end)
    }

    fn find_gap(&self, len: u64) -> Option<u64> {
        // Top-down below mmap_top, above the first free byte (0x10000).
        let floor = self.window.map_or(0x1_0000u64, |(base, _)| base);
        let mut top = self.mmap_top;
        for (_, v) in self.vmas.iter().rev() {
            if v.end > top {
                continue;
            }
            if top - v.end >= len {
                return Some(top - len);
            }
            top = v.start;
        }
        if top >= floor + len {
            Some(top - len)
        } else {
            None
        }
    }

    fn choose_range(&mut self, hint: u64, len: u64, fixed: bool) -> Result<u64, Errno> {
        if fixed {
            if hint == 0
                || hint & PAGE_MASK != 0
                || hint.checked_add(len).map(|e| e > VA_LIMIT).unwrap_or(true)
            {
                return Err(libc::EINVAL);
            }
            if let Some((wb, wl)) = self.window {
                if hint < wb || hint + len > wb + wl {
                    return Err(libc::EINVAL);
                }
            }
            self.unmap_range(hint, hint + len);
            return Ok(hint);
        }
        if hint != 0
            && hint & PAGE_MASK == 0
            && hint + len <= VA_LIMIT
            && self.range_free(hint, hint + len)
            && match self.window {
                Some((wb, wl)) => hint >= wb && hint + len <= wb + wl,
                None => true,
            }
        {
            return Ok(hint);
        }
        self.find_gap(len).ok_or(libc::ENOMEM)
    }

    pub fn map_anon(&mut self, hint: u64, len: u64, perms: u8, fixed: bool) -> Result<u64, Errno> {
        if len == 0 {
            return Err(libc::EINVAL);
        }
        let len = align_up(len, PAGE_SIZE);
        if len > VA_LIMIT {
            return Err(libc::ENOMEM);
        }
        let base = self.choose_range(hint, len, fixed)?;
        if self.window.is_some() {
            self.host_commit(base, base + len, perms)?;
        }
        self.insert_vma(Vma {
            start: base,
            end: base + len,
            perms,
            kind: VmaKind::Anon,
        });
        Ok(base)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn map_file(
        &mut self,
        hint: u64,
        len: u64,
        perms: u8,
        fixed: bool,
        file: Arc<File>,
        offset: u64,
        shared: bool,
    ) -> Result<u64, Errno> {
        if len == 0 || offset & PAGE_MASK != 0 {
            return Err(libc::EINVAL);
        }
        let len = align_up(len, PAGE_SIZE);
        if len > VA_LIMIT {
            return Err(libc::ENOMEM);
        }
        let base = self.choose_range(hint, len, fixed)?;
        let src = file.clone();
        self.insert_vma(Vma {
            start: base,
            end: base + len,
            perms,
            kind: VmaKind::File {
                file,
                offset,
                shared,
            },
        });
        if self.window.is_some() {
            // Identity: commit the pages writable and read the file in now
            // (v0.1: eager file mapping; no lazy per-page file faults).
            self.host_commit(base, base + len, PERM_R | PERM_W)?;
            let mut done = 0u64;
            while done < len {
                let want = (len - done).min(FRAME_SIZE as u64) as usize;
                let mut buf = [0u8; FRAME_SIZE];
                let mut filled = 0usize;
                while filled < want {
                    match src.read_at(&mut buf[filled..want], offset + done + filled as u64) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            self.unmap_range(base, base + len);
                            return Err(libc::EIO);
                        }
                    }
                }
                if filled > 0 {
                    // SAFETY: `base + done` is inside the window and its
                    // host pages were just committed writable above.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            buf.as_ptr(),
                            (base + done) as *mut u8,
                            filled,
                        );
                    }
                }
                done += want as u64;
            }
            if perms != PERM_R | PERM_W {
                self.host_protect_range(base, base + len, perms)?;
            }
        }
        Ok(base)
    }

    /// Place pages at fixed addresses like PT_LOAD segments do: pages not
    /// mapped yet get a VMA with `perms`, pages already mapped keep their
    /// frames and take the union of permissions.
    pub fn map_fixed_merge(&mut self, start: u64, len: u64, perms: u8) -> Result<(), Errno> {
        let end = start + len;
        let mut p = start;
        while p < end {
            match self.find_vma(p) {
                Some(v) => {
                    let vend = v.end.min(end);
                    let newperms = v.perms | perms;
                    if newperms != v.perms {
                        self.protect(p, vend - p, newperms)?;
                    }
                    p = vend;
                }
                None => {
                    let mut run_end = end;
                    if let Some((&k, _)) = self.vmas.range(p..end).next() {
                        run_end = k;
                    }
                    if self.window.is_some() {
                        // Loader fills the pages right after; keep them writable.
                        self.host_commit(p, run_end, perms | PERM_W)?;
                    }
                    self.insert_vma(Vma {
                        start: p,
                        end: run_end,
                        perms,
                        kind: VmaKind::Anon,
                    });
                    p = run_end;
                }
            }
        }
        Ok(())
    }

    pub fn unmap(&mut self, addr: u64, len: u64) -> Result<(), Errno> {
        if addr & PAGE_MASK != 0 || len == 0 {
            return Err(libc::EINVAL);
        }
        let end = addr
            .checked_add(align_up(len, PAGE_SIZE))
            .ok_or(libc::EINVAL)?;
        if end > VA_LIMIT {
            return Err(libc::EINVAL);
        }
        self.unmap_range(addr, end);
        Ok(())
    }

    pub fn protect(&mut self, addr: u64, len: u64, perms: u8) -> Result<(), Errno> {
        if addr & PAGE_MASK != 0 {
            return Err(libc::EINVAL);
        }
        if len == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(align_up(len, PAGE_SIZE))
            .ok_or(libc::EINVAL)?;
        if end > VA_LIMIT {
            return Err(libc::ENOMEM);
        }
        self.split_at(addr);
        self.split_at(end);
        let starts: Vec<u64> = self
            .vmas
            .range(..end)
            .filter(|(_, v)| v.start >= addr)
            .map(|(&k, _)| k)
            .collect();
        for s in starts {
            if let Some(v) = self.vmas.get_mut(&s) {
                v.perms = perms;
            }
        }
        // Existing pages take the new permissions at once (v0.1: whole pages).
        let lo = addr >> 12;
        let hi = end >> 12;
        for (_, pte) in self.pt.range_mut(lo..hi) {
            pte.perms = perms;
        }
        if self.window.is_some() {
            self.host_protect_range(addr, end, perms)?;
        }
        Ok(())
    }

    pub fn mremap(
        &mut self,
        old: u64,
        old_len: u64,
        new_len: u64,
        may_move: bool,
    ) -> Result<u64, Errno> {
        if old & PAGE_MASK != 0 || old_len == 0 || new_len == 0 {
            return Err(libc::EINVAL);
        }
        let old_len_a = align_up(old_len, PAGE_SIZE);
        let new_len_a = align_up(new_len, PAGE_SIZE);
        let vma = match self.vmas.range(..=old).next_back() {
            Some((_, v)) if v.start <= old && old + old_len_a <= v.end => v.clone(),
            _ => return Err(libc::EFAULT),
        };
        if new_len_a <= old_len_a {
            if new_len_a < old_len_a {
                self.unmap_range(old + new_len_a, old + old_len_a);
            }
            return Ok(old);
        }
        // Grow in place when the VMA covers the whole old range and the space
        // after it is free.
        if vma.start <= old
            && vma.end >= old + old_len_a
            && self.range_free(vma.end, old + new_len_a)
        {
            let mut v = vma.clone();
            v.end = old + new_len_a;
            self.vmas.remove(&vma.start);
            self.vmas.insert(v.start, v);
            return Ok(old);
        }
        if !may_move {
            return Err(libc::ENOMEM);
        }
        let new_base = self.map_anon(0, new_len_a, vma.perms, false)?;
        let copy = old_len_a.min(new_len_a);
        let mut buf = [0u8; PAGE_SIZE as usize];
        let mut done = 0u64;
        let io_fault = |f: Fault| -> Errno {
            let _ = f;
            libc::EFAULT
        };
        while done < copy {
            let n = (copy - done).min(PAGE_SIZE) as usize;
            if let Err(f) = self.read_bytes(old + done, &mut buf[..n]) {
                return Err(io_fault(f));
            }
            if let Err(f) = self.write_bytes(new_base + done, &buf[..n]) {
                return Err(io_fault(f));
            }
            done += n as u64;
        }
        self.unmap_range(old, old + old_len_a);
        Ok(new_base)
    }

    // ------------------------------------------------------------ brk

    /// Sets where the heap begins (page-aligned). The page at `start` is
    /// mapped read-write, as Linux's brk region always has one.
    pub fn init_brk(&mut self, start: u64) {
        let start = align_up(start, PAGE_SIZE);
        self.brk_start = start;
        self.brk = start;
        self.brk_limit = start.saturating_add(1 << 30);
        if self.window.is_some() {
            let _ = self.host_commit(start, start + PAGE_SIZE, PERM_R | PERM_W);
        }
        self.insert_vma(Vma {
            start,
            end: start + PAGE_SIZE,
            perms: PERM_R | PERM_W,
            kind: VmaKind::Anon,
        });
    }

    pub fn brk(&mut self, new: u64) -> u64 {
        if self.brk_start == 0 || new == 0 || new < self.brk_start || new > self.brk_limit {
            return self.brk;
        }
        let old_end = align_up(self.brk.max(self.brk_start), PAGE_SIZE);
        let new_end = align_up(new, PAGE_SIZE);
        if new_end > old_end {
            if self.window.is_some() && self.host_commit(old_end, new_end, PERM_R | PERM_W).is_err()
            {
                return self.brk;
            }
            // Extend the heap VMA (it always starts at brk_start).
            if let Some(v) = self.vmas.get_mut(&self.brk_start) {
                v.end = new_end;
            } else {
                self.insert_vma(Vma {
                    start: self.brk_start,
                    end: new_end,
                    perms: PERM_R | PERM_W,
                    kind: VmaKind::Anon,
                });
            }
        } else if new_end < old_end {
            self.unmap_range(new_end, old_end);
        }
        self.brk = new;
        new
    }

    // ------------------------------------------------------------ paging

    /// Resolve a guest page for an access, faulting it in from its VMA when
    /// needed. The slow path's one page-table probe.
    pub fn lookup(&mut self, vpn: u64, access: u8) -> Result<Resolved, Fault> {
        let addr = vpn << 12;
        if let Some((base, len)) = self.window {
            // Identity: the page is the host page at `addr`; its permissions
            // are the VMA's, and the frame id is the page's offset in the
            // window (so `frame_addr` gives back `addr`).
            let perms = match self.find_vma(addr) {
                Some(v) => v.perms,
                None => return Err(Fault { addr, access }),
            };
            if perms & access != access || addr < base || addr >= base + len {
                return Err(Fault { addr, access });
            }
            let frame = ((addr - base) >> 12) as u32;
            return Ok(Resolved { frame, perms });
        }
        if let Some(pte) = self.pt.get(&vpn) {
            if pte.perms & access == access {
                return Ok(Resolved {
                    frame: pte.frame,
                    perms: pte.perms,
                });
            }
            return Err(Fault { addr, access });
        }
        let (perms, kind) = match self.find_vma(addr) {
            Some(v) => (v.perms, v.kind.clone()),
            None => return Err(Fault { addr, access }),
        };
        let vma_start = self.find_vma(addr).map(|v| v.start).unwrap_or(addr);
        if perms & access != access {
            return Err(Fault { addr, access });
        }
        let frame = self
            .arena
            .as_mut()
            .and_then(|a| a.alloc())
            .ok_or(Fault { addr, access })?;
        if let VmaKind::File { file, offset, .. } = kind {
            let file_off = offset + (addr - vma_start);
            let mut buf = [0u8; FRAME_SIZE];
            let mut filled = 0usize;
            while filled < FRAME_SIZE {
                match file.read_at(&mut buf[filled..], file_off + filled as u64) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        if let Some(a) = &mut self.arena {
                            a.free(frame);
                        }
                        return Err(Fault { addr, access });
                    }
                }
            }
            self.copy_to_frame(frame, 0, &buf);
        }
        self.pt.insert(vpn, Pte { frame, perms });
        Ok(Resolved { frame, perms })
    }

    /// Copy `out.len()` bytes from guest memory, faulting pages in for read.
    pub fn read_bytes(&mut self, addr: u64, out: &mut [u8]) -> Result<(), Fault> {
        let mut done = 0usize;
        while done < out.len() {
            let a = addr.wrapping_add(done as u64);
            if a >= VA_LIMIT {
                return Err(Fault {
                    addr: a,
                    access: PERM_R,
                });
            }
            let vpn = a >> 12;
            let off = (a & PAGE_MASK) as usize;
            let n = out.len().saturating_sub(done).min(FRAME_SIZE - off);
            let r = self.lookup(vpn, PERM_R)?;
            self.copy_from_frame(r.frame, off, &mut out[done..done + n]);
            done += n;
        }
        Ok(())
    }

    /// Copy `data` into guest memory, faulting pages in for write.
    pub fn write_bytes(&mut self, addr: u64, data: &[u8]) -> Result<(), Fault> {
        let mut done = 0usize;
        while done < data.len() {
            let a = addr.wrapping_add(done as u64);
            if a >= VA_LIMIT {
                return Err(Fault {
                    addr: a,
                    access: PERM_W,
                });
            }
            let vpn = a >> 12;
            let off = (a & PAGE_MASK) as usize;
            let n = data.len().saturating_sub(done).min(FRAME_SIZE - off);
            let r = self.lookup(vpn, PERM_W)?;
            self.copy_to_frame(r.frame, off, &data[done..done + n]);
            done += n;
        }
        Ok(())
    }

    /// Fetch one instruction word, requiring execute permission.
    pub fn fetch_insn(&mut self, addr: u64) -> Result<u32, Fault> {
        if addr & 3 != 0 || addr >= VA_LIMIT {
            return Err(Fault {
                addr,
                access: PERM_X,
            });
        }
        let vpn = addr >> 12;
        let off = (addr & PAGE_MASK) as usize;
        let r = self.lookup(vpn, PERM_X)?;
        let mut b = [0u8; 4];
        self.copy_from_frame(r.frame, off, &mut b);
        Ok(u32::from_le_bytes(b))
    }

    /// Drop the resident pages of `[addr, addr+len)` and keep the VMAs:
    /// `MADV_DONTNEED`. The next access faults the pages in afresh.
    pub fn discard(&mut self, addr: u64, len: u64) -> Result<(), Errno> {
        if addr & PAGE_MASK != 0 {
            return Err(libc::EINVAL);
        }
        if len == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(align_up(len, PAGE_SIZE))
            .ok_or(libc::EINVAL)?;
        if end > VA_LIMIT {
            return Err(libc::EINVAL);
        }
        if self.window.is_some() {
            // Identity: fresh zero pages, permissions kept.
            let perms = self.find_vma(addr).map_or(PERM_R | PERM_W, |v| v.perms);
            self.host_commit(addr, end, PERM_R | PERM_W)?;
            self.remove_pt(addr, end);
            if perms != PERM_R | PERM_W {
                self.host_protect_range(addr, end, perms)?;
            }
            return Ok(());
        }
        self.free_frames_in(addr, end);
        Ok(())
    }

    pub fn used_frames(&self) -> u32 {
        self.arena.as_ref().map_or(0, |a| a.used_frames())
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        if let Some((base, len)) = self.window {
            // SAFETY: the window is this space's own reservation; dropping
            // the space drops every guest mapping inside it.
            unsafe { libc::munmap(base as *mut libc::c_void, len as usize) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> AddressSpace {
        AddressSpace::new(32 * FRAME_SIZE).unwrap()
    }

    #[test]
    fn anon_map_demand_zero_and_write() {
        let mut s = space();
        let a = s
            .map_anon(0, 3 * PAGE_SIZE, PERM_R | PERM_W, false)
            .unwrap();
        assert_eq!(a & PAGE_MASK, 0);
        let mut buf = [0xffu8; 16];
        s.read_bytes(a + PAGE_SIZE + 100, &mut buf).unwrap();
        assert_eq!(buf, [0u8; 16]);
        s.write_bytes(a + PAGE_SIZE * 2 + 100, b"hello").unwrap();
        let mut out = [0u8; 5];
        s.read_bytes(a + PAGE_SIZE * 2 + 100, &mut out).unwrap();
        assert_eq!(&out, b"hello");
        assert_eq!(s.used_frames(), 2, "only touched pages are faulted in");
    }

    #[test]
    fn permissions_fault() {
        let mut s = space();
        let a = s.map_anon(0, PAGE_SIZE, PERM_R, false).unwrap();
        let mut b = [0u8; 4];
        s.read_bytes(a, &mut b).unwrap();
        assert!(s.write_bytes(a, b"x").is_err());
        s.protect(a, PAGE_SIZE, PERM_R | PERM_W).unwrap();
        s.write_bytes(a, b"x").unwrap();
        s.protect(a, PAGE_SIZE, PERM_R).unwrap();
        assert!(s.write_bytes(a, b"y").is_err());
    }

    #[test]
    fn unmap_frees_and_remaps() {
        let mut s = space();
        let a = s
            .map_anon(0, 2 * PAGE_SIZE, PERM_R | PERM_W, false)
            .unwrap();
        s.write_bytes(a, b"abc").unwrap();
        let used = s.used_frames();
        assert_eq!(used, 1);
        s.unmap(a, 2 * PAGE_SIZE).unwrap();
        assert!(s.read_bytes(a, &mut [0u8; 1]).is_err());
        assert_eq!(s.used_frames(), 0);
        // Fixed mapping at the same place works again.
        let b = s.map_anon(a, PAGE_SIZE, PERM_R | PERM_W, true).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn mremap_grow_in_place_or_move() {
        let mut s = space();
        let a = s.map_anon(0, PAGE_SIZE, PERM_R | PERM_W, false).unwrap();
        s.write_bytes(a, b"payload").unwrap();
        // A guard page right after blocks growing in place, so it must move.
        let _guard = s.map_anon(a + PAGE_SIZE, PAGE_SIZE, PERM_R, true).unwrap();
        let b = s.mremap(a, PAGE_SIZE, 4 * PAGE_SIZE, true).unwrap();
        assert_ne!(a, b);
        let mut out = [0u8; 7];
        s.read_bytes(b, &mut out).unwrap();
        assert_eq!(&out, b"payload");
        assert!(s.read_bytes(a, &mut out).is_err());
        // Without a guard it grows in place.
        let mut s2 = space();
        let c = s2.map_anon(0, PAGE_SIZE, PERM_R | PERM_W, false).unwrap();
        s2.write_bytes(c, b"inplace").unwrap();
        let d = s2.mremap(c, PAGE_SIZE, 2 * PAGE_SIZE, true).unwrap();
        assert_eq!(c, d);
        let mut o = [0u8; 7];
        s2.read_bytes(d, &mut o).unwrap();
        assert_eq!(&o, b"inplace");
    }

    #[test]
    fn brk_grows_and_shrinks() {
        let mut s = space();
        s.init_brk(0x400000);
        assert_eq!(s.brk(0), 0x400000);
        assert_eq!(s.brk(0x401234), 0x401234);
        s.write_bytes(0x400800, b"heap").unwrap();
        assert_eq!(s.brk(0x400000), 0x400000);
        assert!(s.read_bytes(0x400800, &mut [0u8; 4]).is_err());
    }

    #[test]
    fn fetch_requires_exec() {
        let mut s = space();
        let a = s.map_anon(0, PAGE_SIZE, PERM_R | PERM_W, false).unwrap();
        s.write_bytes(a, &0xd65f03c0u32.to_le_bytes()).unwrap();
        assert!(s.fetch_insn(a).is_err());
        s.protect(a, PAGE_SIZE, PERM_R | PERM_W | PERM_X).unwrap();
        assert_eq!(s.fetch_insn(a).unwrap(), 0xd65f03c0);
    }

    #[test]
    fn identity_window_makes_guest_pages_host_pages() {
        // A window this test process does not use; if the host has something
        // there the constructor fails and the caller keeps the framed space.
        let base = 0x5000_0000u64;
        let len = 16 << 20;
        let Ok(mut s) = AddressSpace::new_identity(base, len) else {
            return;
        };
        assert!(s.is_identity());
        let a = s
            .map_anon(0, 2 * PAGE_SIZE, PERM_R | PERM_W, false)
            .unwrap();
        assert!(a >= base && a + 2 * PAGE_SIZE <= base + len);
        s.write_bytes(a + PAGE_SIZE + 7, b"identity").unwrap();
        let mut out = [0u8; 8];
        s.read_bytes(a + PAGE_SIZE + 7, &mut out).unwrap();
        assert_eq!(&out, b"identity");
        let r = s.lookup((a + PAGE_SIZE) >> 12, PERM_R).unwrap();
        assert_eq!(s.frame_addr(r.frame), (a + PAGE_SIZE) & !PAGE_MASK);
        s.protect(a, PAGE_SIZE, PERM_R).unwrap();
        assert!(s.write_bytes(a, b"x").is_err());
        s.unmap(a, PAGE_SIZE).unwrap();
        assert!(s.read_bytes(a, &mut out[..4]).is_err());
    }
}
