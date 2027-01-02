// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Frame allocator over a host reservation: the physical memory of every
//! guest address space.

use vane_host::{Errno, Reservation};

pub const FRAME_SIZE: usize = 4096;
pub const FRAME_SHIFT: usize = 12;

/// A pool of 4 KiB frames backed by one host reservation. Frames are handed
/// out from a free list and a bump pointer; freeing returns the host pages.
pub struct Arena {
    res: Reservation,
    total: u32,
    next: u32,
    free: Vec<u32>,
    used: u32,
}

impl Arena {
    pub fn new(size_bytes: usize) -> Result<Arena, Errno> {
        let res = Reservation::new(size_bytes)?;
        let total = (res.size() / FRAME_SIZE) as u32;
        Ok(Arena {
            res,
            total,
            next: 0,
            free: Vec::new(),
            used: 0,
        })
    }

    pub fn total_frames(&self) -> u32 {
        self.total
    }

    pub fn used_frames(&self) -> u32 {
        self.used
    }

    /// Allocate a frame. Committed pages are zero-filled.
    pub fn alloc(&mut self) -> Option<u32> {
        if let Some(id) = self.free.pop() {
            if self.commit(id).is_ok() {
                self.zero(id);
                self.used += 1;
                return Some(id);
            }
            // Could not recommit; put it back and try the bump pointer.
            self.free.push(id);
        }
        if self.next < self.total {
            let id = self.next;
            if self.commit(id).is_ok() {
                self.next += 1;
                self.used += 1;
                return Some(id);
            }
        }
        None
    }

    /// Free a frame: its host pages go back to the OS.
    pub fn free(&mut self, id: u32) {
        debug_assert!(id < self.total);
        let off = id as usize * FRAME_SIZE;
        let _ = self.res.decommit(off, FRAME_SIZE);
        self.free.push(id);
        self.used = self.used.saturating_sub(1);
    }

    fn commit(&self, id: u32) -> Result<(), Errno> {
        self.res.commit(id as usize * FRAME_SIZE, FRAME_SIZE)
    }

    /// Zero a committed frame. Hosts that cannot drop 4 KiB pages on free
    /// (Apple) rely on this to give reused frames fresh zeros.
    fn zero(&self, id: u32) {
        // SAFETY: `id` was allocated (inside the reservation) and its host
        // pages are committed (mapped readable and writable).
        unsafe {
            std::ptr::write_bytes(self.res.base().add(id as usize * FRAME_SIZE), 0, FRAME_SIZE);
        }
    }

    /// Host address of a frame.
    pub fn addr(&self, id: u32) -> u64 {
        debug_assert!(id < self.total);
        // SAFETY: `id < self.total`, so the frame lies inside the arena's
        // committed reservation; the offset cannot overflow.
        unsafe { self.res.base().add(id as usize * FRAME_SIZE) as u64 }
    }

    pub fn ptr(&self, id: u32) -> *mut u8 {
        self.addr(id) as *mut u8
    }

    /// Copy `src` into the frame at byte offset `off` (within the frame).
    pub fn write_in_frame(&self, id: u32, off: usize, src: &[u8]) {
        debug_assert!(off + src.len() <= FRAME_SIZE);
        // SAFETY: `ptr(id)` is valid for FRAME_SIZE bytes and the caller's
        // debug assertion documents off+len <= FRAME_SIZE; src is a live
        // slice that cannot overlap the arena.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), self.ptr(id).add(off), src.len());
        }
    }

    /// Copy out of the frame at byte offset `off`.
    pub fn read_from_frame(&self, id: u32, off: usize, dst: &mut [u8]) {
        debug_assert!(off + dst.len() <= FRAME_SIZE);
        // SAFETY: `ptr(id)` is valid for FRAME_SIZE bytes and off+len is
        // within the frame; dst is a live, disjoint slice.
        unsafe {
            std::ptr::copy_nonoverlapping(self.ptr(id).add(off), dst.as_mut_ptr(), dst.len());
        }
    }

    /// Zero a range inside a frame.
    pub fn zero_in_frame(&self, id: u32, off: usize, len: usize) {
        debug_assert!(off + len <= FRAME_SIZE);
        // SAFETY: `ptr(id)` is valid for FRAME_SIZE bytes and off+len is
        // within the frame.
        unsafe {
            std::ptr::write_bytes(self.ptr(id).add(off), 0, len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_write_free_reuse_zeroes() {
        let mut a = Arena::new(64 * FRAME_SIZE).unwrap();
        let f0 = a.alloc().unwrap();
        let f1 = a.alloc().unwrap();
        assert_ne!(f0, f1);
        a.write_in_frame(f0, 8, &[1, 2, 3, 4]);
        let mut out = [0u8; 4];
        a.read_from_frame(f0, 8, &mut out);
        assert_eq!(out, [1, 2, 3, 4]);
        a.free(f0);
        assert_eq!(a.used_frames(), 1);
        // A reused frame must come back zeroed.
        let f2 = a.alloc().unwrap();
        assert_eq!(f2, f0);
        let mut whole = [9u8; 16];
        a.read_from_frame(f2, 8, &mut whole);
        assert_eq!(whole, [0u8; 16]);
    }

    #[test]
    fn exhaustion_returns_none() {
        let mut a = Arena::new(3 * FRAME_SIZE).unwrap();
        assert!(a.alloc().is_some());
        assert!(a.alloc().is_some());
        assert!(a.alloc().is_some());
        assert!(a.alloc().is_none());
        a.free(1);
        assert!(a.alloc().is_some());
    }
}
