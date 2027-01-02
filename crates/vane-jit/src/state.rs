// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `CpuState`: the guest CPU's registers as translated code sees them, and
//! the thread context that holds the state above its two software TLB tables.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ptr::NonNull;

/// Entries in each software TLB table (load and store).
pub const TLB_ENTRIES: usize = 2048;
pub const TLB_BITS: u32 = 11;
pub const TLB_ENTRY: usize = 16;
pub const TLB_TABLE: usize = TLB_ENTRIES * TLB_ENTRY; // 32 KiB

/// The vector save area ends where the store TLB begins, 512 bytes below it.
pub const VEC_SAVE: usize = 2 * TLB_TABLE + 512;
/// Offset of `CpuState` (and host SP while running guest code) from the base
/// of the data area inside a `ThreadContext` allocation.
pub const STATE_OFF: usize = 2 * TLB_TABLE + 4096; // 0x11000

/// Stack space reserved below the TLB/vector area for the Rust slow-path
/// helper: the helper is called with SP still pointing at `CpuState`, so it
/// switches to this stack for the call.
pub const HELPER_STACK: usize = 0x20000; // 128 KiB

pub const POISON_TAG: u64 = 0xFFFF_FFFF_FFFF_F000;

/// Entries in the jump cache (a power of two). Each entry is `{ tag, target }`:
/// `tag` is a guest PC with the cache generation in its top 16 bits, `target`
/// the host address of the block translated from that PC.
pub const JC_ENTRIES: usize = 1 << 14;
pub const JC_ENTRY: usize = 16;
pub const JC_BYTES: usize = JC_ENTRIES * JC_ENTRY;
/// Offset of the jump cache from the state (which SP points at).
pub const JC_BASE: usize = 0x1000;

/// The jump cache slot for a guest PC: high bits are folded down so PCs a
/// power of two apart do not always collide. Translated code computes the
/// same value from `pc ^ (pc >> 16) ^ (pc >> 32)`.
pub fn jc_index(pc: u64) -> usize {
    ((pc ^ (pc >> 16) ^ (pc >> 32)) & (JC_ENTRIES as u64 - 1)) as usize
}

/// Offset of every `CpuState` field, from the state base (which is SP while
/// guest code runs).
pub mod off {
    pub const POISON: usize = 0x00;
    pub const X0: usize = 0x10;
    pub const XSP_INDEX: usize = 31; // x30 is at X0 + 30*8 = 0x100
    pub const SP: usize = 0x108;
    pub const PC: usize = 0x110;
    pub const TLS: usize = 0x118;
    pub const NZCV: usize = 0x120;
    pub const REASON: usize = 0x128;
    pub const HOST_SP: usize = 0x130;
    pub const EXTRA: usize = 0x138;
    pub const EXTRA2: usize = 0x140;
    pub const SLOW_RESUME: usize = 0x148;
    pub const HOST_CTX: usize = 0x150;
    pub const BORROW: usize = 0x158; // eight slots of 8 bytes
    pub const FP_FLAG: usize = 0x198; // non-zero once the guest used FP/SIMD
    pub const STATS_SLOW: usize = 0x1A0; // slow-path helper calls (profiling)
    pub const STATS_FILL: usize = 0x1A8; // TLB entry fills
    pub const STATS_DONE: usize = 0x1B0; // accesses performed by the helper
    pub const JC_GEN: usize = 0x1B8; // jump cache generation
    pub const STATS_CHAIN: usize = 0x1C0; // branch exits served by the jump cache
    #[inline]
    pub const fn x(i: usize) -> usize {
        X0 + i * 8
    }
}

pub const EXIT_BRANCH: u64 = 1;
pub const EXIT_SYSCALL: u64 = 2;
pub const EXIT_SYSTEM: u64 = 3;
pub const EXIT_FAULT: u64 = 4;
pub const EXIT_UNSUPPORTED: u64 = 5;

#[repr(C)]
#[derive(Clone)]
pub struct CpuState {
    /// Slot 0 of the load TLB is this state's first 16 bytes: an entry whose
    /// tag no guest page can equal, so index 0 always misses.
    pub poison: [u64; 2],
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub tls: u64,
    pub nzcv: u64,
    pub exit_reason: u64,
    pub host_sp: u64,
    pub exit_extra: u64,
    pub exit_extra2: u64,
    pub slow_resume: u64,
    pub host_ctx: u64,
    pub borrow: [u64; 8],
    /// Set by the dispatcher when a block with FP/SIMD instructions is
    /// installed, so vector registers only need saving when they are used.
    pub fp_flag: u64,
    /// Number of calls into the slow-path helper (profiling only).
    pub stats_slow: u64,
    /// TLB entries filled by the slow path (profiling only).
    pub stats_fill: u64,
    /// Accesses the slow path performed itself (profiling only).
    pub stats_done: u64,
    /// Jump cache generation; a nonzero 16-bit value stored in a tag's top
    /// bits, bumped whenever cached blocks stop being valid.
    pub jc_gen: u64,
    /// Branch exits served by the jump cache without the dispatcher
    /// (profiling only).
    pub stats_chain: u64,
    pub reserved: [u64; 2],
}

// The JIT's emitted code depends on these offsets.
const _: () = assert!(std::mem::offset_of!(CpuState, x) == off::X0);
const _: () = assert!(std::mem::offset_of!(CpuState, sp) == off::SP);
const _: () = assert!(std::mem::offset_of!(CpuState, pc) == off::PC);
const _: () = assert!(std::mem::offset_of!(CpuState, tls) == off::TLS);
const _: () = assert!(std::mem::offset_of!(CpuState, nzcv) == off::NZCV);
const _: () = assert!(std::mem::offset_of!(CpuState, exit_reason) == off::REASON);
const _: () = assert!(std::mem::offset_of!(CpuState, host_sp) == off::HOST_SP);
const _: () = assert!(std::mem::offset_of!(CpuState, exit_extra) == off::EXTRA);
const _: () = assert!(std::mem::offset_of!(CpuState, exit_extra2) == off::EXTRA2);
const _: () = assert!(std::mem::offset_of!(CpuState, slow_resume) == off::SLOW_RESUME);
const _: () = assert!(std::mem::offset_of!(CpuState, host_ctx) == off::HOST_CTX);
const _: () = assert!(std::mem::offset_of!(CpuState, borrow) == off::BORROW);
const _: () = assert!(std::mem::offset_of!(CpuState, fp_flag) == off::FP_FLAG);
const _: () = assert!(std::mem::offset_of!(CpuState, stats_slow) == off::STATS_SLOW);
const _: () = assert!(std::mem::offset_of!(CpuState, stats_fill) == off::STATS_FILL);
const _: () = assert!(std::mem::offset_of!(CpuState, stats_done) == off::STATS_DONE);
const _: () = assert!(std::mem::offset_of!(CpuState, jc_gen) == off::JC_GEN);
const _: () = assert!(std::mem::offset_of!(CpuState, stats_chain) == off::STATS_CHAIN);
const _: () = assert!(std::mem::size_of::<CpuState>() <= JC_BASE);
const _: () = assert!(std::mem::size_of::<CpuState>() <= 0x1F8);

impl CpuState {
    pub fn new() -> CpuState {
        CpuState {
            poison: [POISON_TAG, 0],
            x: [0; 31],
            sp: 0,
            pc: 0,
            tls: 0,
            nzcv: 0,
            exit_reason: 0,
            host_sp: 0,
            exit_extra: 0,
            exit_extra2: 0,
            slow_resume: 0,
            host_ctx: 0,
            borrow: [0; 8],
            fp_flag: 0,
            stats_slow: 0,
            stats_fill: 0,
            stats_done: 0,
            jc_gen: 1,
            stats_chain: 0,
            reserved: [0; 2],
        }
    }
}

impl Default for CpuState {
    fn default() -> Self {
        Self::new()
    }
}

/// One per host thread that runs guest code: the two TLB tables, the vector
/// save area, and the `CpuState` that SP points into.
pub struct ThreadContext {
    raw: NonNull<u8>,
    layout: Layout,
}

// SAFETY: a `ThreadContext` is a single heap allocation that owns its memory
// and has no thread affinity; moving it to another thread is sound. It is not
// `Sync`: the state must only be accessed by one thread at a time.
unsafe impl Send for ThreadContext {}

impl ThreadContext {
    pub fn new() -> ThreadContext {
        let size = HELPER_STACK + STATE_OFF + JC_BASE + JC_BYTES;
        let layout = Layout::from_size_align(size, 1 << 16).expect("valid layout");
        // SAFETY: `size` is non-zero (it includes STATE_OFF) and the layout
        // is valid; a null return is handled by the `expect` below.
        let p = unsafe { alloc_zeroed(layout) };
        let raw = NonNull::new(p).expect("out of memory for a thread context");
        // SAFETY: `raw + HELPER_STACK` is inside the allocation (by
        // HELPER_STACK bytes) and keeps the 64 KiB alignment.
        let raw = NonNull::new(unsafe { raw.as_ptr().add(HELPER_STACK) })
            .expect("raw plus HELPER_STACK is non-null");
        let mut ctx = ThreadContext { raw, layout };
        // SAFETY: `raw` is a fresh allocation of `size` bytes, and `state()`
        // lies inside it, 16-byte aligned.
        unsafe {
            // The state starts as a valid CpuState (poison entry included).
            std::ptr::write(ctx.state(), CpuState::new());
        }
        ctx.tlb_flush();
        ctx
    }

    /// The guest state; its address is the SP translated code runs on.
    pub fn state(&self) -> *mut CpuState {
        // SAFETY: the allocation is `STATE_OFF + size_of::<CpuState>()` bytes
        // and its base is 64 KiB aligned, so STATE_OFF is in bounds and
        // 16-byte aligned for `CpuState`.
        unsafe { self.raw.as_ptr().add(STATE_OFF) as *mut CpuState }
    }

    /// Borrow the guest state.
    ///
    /// # Safety
    /// No `&mut CpuState`, and no translated code running on this thread's
    /// context, may exist for the duration of the returned borrow.
    pub unsafe fn state_ref(&self) -> &CpuState {
        // SAFETY: the pointer is valid and aligned (`state`), and the caller
        // guarantees no conflicting access for the borrow's lifetime.
        unsafe { &*self.state() }
    }

    /// Borrow the guest state mutably.
    ///
    /// # Safety
    /// No other reference to the state may exist for the duration of the
    /// returned borrow, and translated code must not run on this context
    /// while it is held.
    pub unsafe fn state_mut(&mut self) -> &mut CpuState {
        // SAFETY: `&mut self` guarantees exclusive access to the context and
        // the caller guarantees no translated code runs; the pointer is valid
        // and aligned (`state`).
        unsafe { &mut *self.state() }
    }

    /// The jump cache (`JC_ENTRIES` entries of 16 bytes), just above the
    /// state at `JC_BASE`.
    pub fn jc(&self) -> *mut u8 {
        // SAFETY: the allocation is `STATE_OFF + JC_BASE + JC_BYTES` bytes
        // above `raw`, and the jump cache fills exactly
        // `[STATE_OFF + JC_BASE, STATE_OFF + JC_BASE + JC_BYTES)`.
        unsafe { self.raw.as_ptr().add(STATE_OFF + JC_BASE) }
    }

    /// The vector save area (512 bytes, 16-byte aligned).
    pub fn vec_save(&self) -> *mut u8 {
        // SAFETY: the save area sits below the store TLB, inside the
        // allocation (its offset is STATE_OFF - 2*TLB_TABLE - 512 > 0).
        unsafe { self.raw.as_ptr().add(STATE_OFF - 2 * TLB_TABLE - 512) }
    }

    /// Make every TLB slot miss.
    ///
    /// Load slot `j` lives at `SP - 16*(j + 1)` and store slot `j` at
    /// `SP - 16*(j + TLB_ENTRIES + 1)`, so the tables fill
    /// `[SP - 2*TLB_TABLE, SP)`; this loop poisons every one of them.
    pub fn tlb_flush(&mut self) {
        // SAFETY: both TLB tables live inside the allocation below
        // STATE_OFF; every access is a 16-byte-strided pair of u64 writes
        // within those tables.
        unsafe {
            let base = self.raw.as_ptr();
            let table = base.add(STATE_OFF - 2 * TLB_TABLE);
            for i in 0..(2 * TLB_ENTRIES) {
                let ent = table.add(i * TLB_ENTRY) as *mut u64;
                *ent = POISON_TAG;
                *ent.add(1) = 0;
            }
        }
    }
}

impl Default for ThreadContext {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ThreadContext {
    fn drop(&mut self) {
        // SAFETY: `raw` is the `alloc_zeroed` pointer plus HELPER_STACK, so
        // subtracting it recovers the original pointer for `self.layout`.
        unsafe { dealloc(self.raw.as_ptr().sub(HELPER_STACK), self.layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_flush() {
        let mut c = ThreadContext::new();
        let sp = c.state() as usize;
        assert_eq!(sp % 16, 0);
        // Fill a TLB slot via the state layout math the JIT will emit.
        // SAFETY: `c` is a live context owned by this test; the slot
        // addresses are computed with the same offsets the JIT uses
        // (16-byte entries below the state) and stay inside the allocation.
        unsafe {
            let st = c.state();
            assert_eq!((*st).poison[0], POISON_TAG);
            // Pretend to fill load slot 5 and store slot 5, then flush.
            let slot = (st as *mut u8).sub(16 * 5) as *mut u64;
            *slot = 0x1234_0000;
            *slot.add(1) = 7;
            let sslot = (st as *mut u8).sub(16 * (5 + TLB_ENTRIES)) as *mut u64;
            *sslot = 0x1234_0000;
            c.tlb_flush();
            assert_eq!(*slot, POISON_TAG);
            assert_eq!(*sslot, POISON_TAG);
        }
        assert_eq!(c.vec_save() as usize + 512, sp - 2 * TLB_TABLE);
    }
}
