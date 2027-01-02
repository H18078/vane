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
/// Where top-down anonymous mappings start.
pub const MMAP_TOP: u64 = 0x7f00_0000_0000;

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
    pub arena: Arena,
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
            arena: Arena::new(arena_bytes)?,
            pt: BTreeMap::new(),
            vmas: BTreeMap::new(),
            mmap_top: MMAP_TOP,
            brk_start: 0,
            brk: 0,
            brk_limit: 0,
        })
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
        let lo = start >> 12;
        let hi = end >> 12;
        let keys: Vec<u64> = self.pt.range(lo..hi).map(|(k, _)| *k).collect();
        for k in keys {
            if let Some(pte) = self.pt.remove(&k) {
                self.arena.free(pte.frame);
            }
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
        let floor = 0x1_0000u64;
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
            self.unmap_range(hint, hint + len);
            return Ok(hint);
        }
        if hint != 0
            && hint & PAGE_MASK == 0
            && hint + len <= VA_LIMIT
            && self.range_free(hint, hint + len)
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
        let frame = self.arena.alloc().ok_or(Fault { addr, access })?;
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
                        self.arena.free(frame);
                        return Err(Fault { addr, access });
                    }
                }
            }
            self.arena.write_in_frame(frame, 0, &buf);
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
            self.arena
                .read_from_frame(r.frame, off, &mut out[done..done + n]);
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
            self.arena
                .write_in_frame(r.frame, off, &data[done..done + n]);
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
        self.arena.read_from_frame(r.frame, off, &mut b);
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
        self.free_frames_in(addr, end);
        Ok(())
    }

    pub fn used_frames(&self) -> u32 {
        self.arena.used_frames()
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
}
