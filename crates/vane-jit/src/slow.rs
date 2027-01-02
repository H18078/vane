// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The slow path: called from the shared stub with every guest register
//! saved in `CpuState`, it refuses or fills a TLB entry, or performs an
//! access the fast path cannot.

use crate::decode::*;
use crate::state::*;
use crate::translate::mem_bytes;
use std::ptr;
use vane_core::space::{AddressSpace, PERM_R, PERM_W};

#[repr(C)]
pub struct SiteDesc {
    pub insn: u32,
    pub kind: u32,
    pub guest_pc: u64,
    /// Host address to resume at when the TLB was filled (fast path retried).
    pub retry: u64,
    /// Host address to resume at when the helper performed the access itself.
    pub done: u64,
}

const _: () = assert!(std::mem::size_of::<SiteDesc>() == 32);

/// # Safety
/// Called only from the generated slow stub with `state` pointing at a valid
/// `CpuState` (whose `host_ctx` is a live `AddressSpace`) and `desc` at a
/// valid `SiteDesc` in the JIT region.
#[no_mangle]
pub unsafe extern "C" fn vane_slow_helper(state: *mut CpuState, desc: *const SiteDesc) -> u64 {
    let st = &mut *state;
    st.stats_slow += 1;

    let d = &*desc;
    if d.kind != 0 {
        return 0;
    }
    match decode(d.insn) {
        Kind::Mem(info) => slow_mem(st, d, &info),
        _ => slow_fault(st, d, 0, Access::Load),
    }
}

fn slow_fault(st: &mut CpuState, d: &SiteDesc, addr: u64, access: Access) -> u64 {
    st.exit_reason = EXIT_FAULT;
    st.pc = d.guest_pc;
    st.exit_extra = addr;
    st.exit_extra2 = match access {
        Access::Load => 1,
        Access::Store => 2,
        Access::Atomic => 3,
    };
    0
}

fn eff_addr(st: &CpuState, info: &MemInfo, guest_pc: u64) -> (u64, Option<(u8, u64)>) {
    let base = if info.rn == 31 {
        st.sp
    } else {
        st.x[info.rn as usize]
    };
    match info.mode {
        AMode::Base => (base, None),
        AMode::Off(imm) => (base.wrapping_add(imm as u64), None),
        AMode::Pre(imm) => {
            let a = base.wrapping_add(imm as u64);
            (a, Some((info.rn, a)))
        }
        AMode::Post(imm) => (base, Some((info.rn, base.wrapping_add(imm as u64)))),
        AMode::Reg { rm, option, shift } => {
            let raw = if rm == 31 { 0 } else { st.x[rm as usize] };
            let sh = shift as u32;
            let ext: u64 = match option {
                0b000 => (raw & 0xFF) << sh,
                0b001 => (raw & 0xFFFF) << sh,
                0b010 => ((raw as u32) as u64) << sh,
                0b011 => raw << sh,
                0b100 => (((raw as u8 as i8) as i64) as u64) << sh,
                0b101 => (((raw as u16 as i16) as i64) as u64) << sh,
                0b110 => (((raw as u32 as i32) as i64) as u64) << sh,
                0b111 => raw << sh,
                _ => raw,
            };
            (base.wrapping_add(ext), None)
        }
        AMode::Literal(off) => (guest_pc.wrapping_add(off as u64), None),
    }
}

fn apply_wb(st: &mut CpuState, wb: Option<(u8, u64)>) {
    if let Some((r, v)) = wb {
        if r == 31 {
            st.sp = v;
        } else {
            st.x[r as usize] = v;
        }
    }
}

fn is_exclusive_word(w: u32) -> bool {
    (w & 0x3F00_0000) == 0x0800_0000
}

fn slow_mem(st: &mut CpuState, d: &SiteDesc, info: &MemInfo) -> u64 {
    // SAFETY: `Engine::run` stores the `&mut AddressSpace` it owns in
    // `host_ctx` right before entering translated code, and uses no other
    // reference to it until the entry returns; this call runs inside that
    // window, so it is the only live reference for the duration of the
    // helper.
    let space = unsafe { &mut *(st.host_ctx as *mut AddressSpace) };
    let w = d.insn;
    let (addr, wb) = eff_addr(st, info, d.guest_pc);
    let bytes = mem_bytes(info) as u64;
    if addr >= (1u64 << 48) || addr.checked_add(bytes).is_none() {
        return slow_fault(st, d, addr, info.access);
    }
    let first = addr >> 12;
    let last = (addr + bytes - 1) >> 12;
    let need = match info.access {
        Access::Load => PERM_R,
        Access::Store => PERM_W,
        Access::Atomic => PERM_R | PERM_W,
    };

    if first == last {
        match space.lookup(first, need) {
            Ok(res) => {
                fill_tlb(st, space, first, res.frame, res.perms);
                st.stats_fill += 1;
                return d.retry;
            }
            Err(f) => return slow_fault(st, d, f.addr, info.access),
        }
    }

    // The access crosses a page: perform it here when it is a plain load or
    // store; composite accesses cannot be and fault.
    emulate_or_fault(st, space, d, info, addr, wb, w)
}

fn emulate_or_fault(
    st: &mut CpuState,
    space: &mut AddressSpace,
    d: &SiteDesc,
    info: &MemInfo,
    addr: u64,
    wb: Option<(u8, u64)>,
    w: u32,
) -> u64 {
    match emulate(st, space, info, addr, w) {
        Ok(()) => {
            apply_wb(st, wb);
            st.stats_done += 1;
            d.done
        }
        Err(a) => slow_fault(st, d, a, info.access),
    }
}

fn emulate(
    st: &mut CpuState,
    space: &mut AddressSpace,
    info: &MemInfo,
    addr: u64,
    w: u32,
) -> Result<(), u64> {
    match info.kind {
        MKind::Single {
            rt,
            v,
            bytes,
            signed,
            dest32,
        } => {
            if matches!(info.access, Access::Atomic) {
                return Err(addr);
            }
            let n = bytes as usize;
            let mut buf = [0u8; 16];
            match info.access {
                Access::Load => {
                    space.read_bytes(addr, &mut buf[..n]).map_err(|f| f.addr)?;
                    if v {
                        vec_write(st, rt, &buf[..n]);
                    } else if rt != 31 {
                        let mut val = extend(&buf[..n], signed);
                        if dest32 {
                            val &= 0xFFFF_FFFF; // W destination writes 32 bits
                        }
                        st.x[rt as usize] = val;
                    }
                }
                Access::Store => {
                    if v {
                        vec_read(st, rt, &mut buf[..n]);
                    } else if rt != 31 {
                        buf[..n].copy_from_slice(&st.x[rt as usize].to_le_bytes()[..n]);
                    }
                    space.write_bytes(addr, &buf[..n]).map_err(|f| f.addr)?;
                }
                Access::Atomic => unreachable!(),
            }
            Ok(())
        }
        MKind::Raw {
            rt,
            rt2,
            pair: true,
            bytes,
            signed,
            v,
            ..
        } => {
            if matches!(info.access, Access::Atomic) || is_exclusive_word(w) {
                return Err(addr);
            }
            let per = (bytes / 2) as usize;
            let mut buf = [0u8; 32];
            match info.access {
                Access::Load => {
                    space
                        .read_bytes(addr, &mut buf[..per * 2])
                        .map_err(|f| f.addr)?;
                    if v {
                        vec_write(st, rt, &buf[..per]);
                        vec_write(st, rt2, &buf[per..per * 2]);
                    } else {
                        let v1 = extend(&buf[..per], signed);
                        let v2 = extend(&buf[per..per * 2], signed);
                        if rt != 31 {
                            st.x[rt as usize] = v1;
                        }
                        if rt2 != 31 {
                            st.x[rt2 as usize] = v2;
                        }
                    }
                }
                Access::Store => {
                    if v {
                        vec_read(st, rt, &mut buf[..per]);
                        vec_read(st, rt2, &mut buf[per..per * 2]);
                    } else {
                        if rt != 31 {
                            buf[..per].copy_from_slice(&st.x[rt as usize].to_le_bytes()[..per]);
                        }
                        if rt2 != 31 {
                            buf[per..per * 2]
                                .copy_from_slice(&st.x[rt2 as usize].to_le_bytes()[..per]);
                        }
                    }
                    space
                        .write_bytes(addr, &buf[..per * 2])
                        .map_err(|f| f.addr)?;
                }
                Access::Atomic => unreachable!(),
            }
            Ok(())
        }
        _ => Err(addr),
    }
}

fn extend(bytes: &[u8], signed: bool) -> u64 {
    let mut b = [0u8; 8];
    b[..bytes.len()].copy_from_slice(bytes);
    let v = u64::from_le_bytes(b);
    if signed {
        let bits = bytes.len() * 8;
        let shift = 64 - bits;
        (((v << shift) as i64) >> shift) as u64
    } else {
        v
    }
}

fn vec_slot(st: &mut CpuState, r: u8) -> *mut u8 {
    let sp = st as *mut CpuState as *mut u8;
    // SAFETY: the state sits inside its 64 KiB-aligned ThreadContext
    // allocation with the 512-byte vector save area directly below the
    // store TLB; `r < 32` keeps the slot inside that area.
    unsafe { sp.sub(2 * TLB_TABLE + 512).add(r as usize * 16) }
}

fn vec_write(st: &mut CpuState, r: u8, bytes: &[u8]) {
    debug_assert!(bytes.len() <= 16);
    // SAFETY: `vec_slot` points at a 16-byte slot inside the allocation and
    // `bytes` is at most 16 bytes long.
    unsafe {
        let p = vec_slot(st, r);
        ptr::write_bytes(p, 0, 16);
        ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    }
}

fn vec_read(st: &mut CpuState, r: u8, out: &mut [u8]) {
    debug_assert!(out.len() <= 16);
    // SAFETY: `vec_slot` points at a 16-byte slot inside the allocation and
    // `out` is at most 16 bytes long.
    unsafe {
        let p = vec_slot(st, r);
        ptr::copy_nonoverlapping(p, out.as_mut_ptr(), out.len());
    }
}

/// TLB slot for a page number: `(vpn + (vpn >> 11) + (vpn >> 22)) &
/// (TLB_ENTRIES - 1)`. The fast path computes the same value; the fold keeps
/// pages that differ only in high bits from colliding, and adjacent pages
/// never share a slot.
fn tlb_index(vpn: u64) -> usize {
    (vpn.wrapping_add(vpn >> 11).wrapping_add(vpn >> 22) & (TLB_ENTRIES as u64 - 1)) as usize
}

fn fill_tlb(st: &mut CpuState, space: &AddressSpace, vpn: u64, frame: u32, perms: u8) {
    let j = tlb_index(vpn);
    let sp = st as *mut CpuState as *mut u8;
    let tag = vpn << 12;
    let delta = space.arena.addr(frame).wrapping_sub(tag);
    // SAFETY: load slots sit at sp - 16*(j + 1) and store slots at
    // sp - 16*(j + TLB_ENTRIES + 1). With j < TLB_ENTRIES both are inside
    // the thread context's two TLB tables below the state (the lowest store
    // slot ends at STATE_OFF - 2*TLB_TABLE relative to the context base);
    // the tag/delta pair is written as two u64s at a 16-byte-aligned
    // address.
    unsafe {
        if perms & PERM_R != 0 {
            let e = sp.sub(16 * (j + 1)) as *mut u64;
            ptr::write_unaligned(e, tag);
            ptr::write_unaligned(e.add(1), delta);
        }
        if perms & PERM_W != 0 {
            let e = sp.sub(16 * (j + TLB_ENTRIES + 1)) as *mut u64;
            ptr::write_unaligned(e, tag);
            ptr::write_unaligned(e.add(1), delta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_pages_never_share_a_slot() {
        for vpn in 0..(1u64 << 22) {
            assert_ne!(
                tlb_index(vpn),
                tlb_index(vpn + 1),
                "vpn {:#x} collides with its neighbour",
                vpn
            );
        }
    }

    #[test]
    fn fold_spreads_high_bits() {
        // Stack and buffer pages that differ only above bit 23 must not
        // hash to the same slot.
        let a = 0x7efffffff000u64 >> 12;
        let b = 0x7fffeffff000u64 >> 12;
        assert_eq!(a & 2047, b & 2047);
        assert_ne!(tlb_index(a), tlb_index(b));
    }
}
