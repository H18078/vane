// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Block translation: one pass over a guest basic block, copying pure
//! instructions and emitting code for the rest.

use crate::decode::*;
use crate::enc::*;
use crate::state::{off, EXIT_BRANCH, EXIT_SYSCALL, EXIT_SYSTEM};
use crate::tramp::{OFF_EPILOGUE, OFF_SLOW};
use vane_core::space::{AddressSpace, Fault};

#[derive(Debug)]
pub enum TransErr {
    Fault(Fault),
    Unsupported { pc: u64, insn: u32 },
    RegionFull,
}

/// A slow-path site. The engine fills its descriptor with host addresses once
/// the block's position in the region is known.
#[derive(Clone, Debug)]
pub struct SiteRec {
    pub insn: u32,
    pub guest_pc: u64,
    /// Index (in the fast code) the helper resumes at when it filled the TLB.
    pub retry_idx: usize,
    /// Index the helper resumes at when it performed the access itself.
    pub done_idx: usize,
    /// Index of the `cbnz tag, cold` that branches to this site's stub.
    pub branch_idx: usize,
    /// The scratch register `cbnz` tests.
    pub branch_reg: u8,
}

pub struct BlockOut {
    pub fast: Vec<u32>,
    pub cold: Vec<u32>,
    pub sites: Vec<SiteRec>,
    /// Total bytes the block occupies (fast + cold stubs + descriptors).
    pub total: usize,
    /// Offset from the block start of the descriptor area.
    pub desc_off: usize,
    /// The block contains FP or SIMD instructions (vector state is live).
    pub uses_fp: bool,
}

struct Tr<'a> {
    space: &'a mut AddressSpace,
    pc: u64,
    fast: Vec<u32>,
    /// Indices of `b` instructions that go to the shared epilogue.
    bfix: Vec<usize>,
    sites: Vec<SiteRec>,
    // Per-instruction scratch state.
    named: u32,
    used: u32,
    uses_fp: bool,
    /// The guest address space is the host's (identity window): memory
    /// instructions are emitted without a TLB check or delta.
    identity: bool,
    /// Registers of X19..X29 currently lent out, restored in reverse order.
    borrows: [u8; MAX_BORROWS],
    nborrows: usize,
}

/// At most five scratch registers are live at once (a base, an x18 stand-in
/// and three for the TLB check), and X19..X29 gives eleven to borrow.
const MAX_BORROWS: usize = 8;

impl<'a> Tr<'a> {
    fn new(space: &'a mut AddressSpace, guest_pc: u64) -> Tr<'a> {
        let identity = space.is_identity();
        Tr {
            space,
            pc: guest_pc,
            fast: Vec::with_capacity(256),
            bfix: Vec::new(),
            sites: Vec::new(),
            named: 0,
            used: 0,
            uses_fp: false,
            identity,
            borrows: [0; MAX_BORROWS],
            nborrows: 0,
        }
    }

    fn emit(&mut self, w: u32) {
        self.fast.push(w);
    }

    fn emit_mov64(&mut self, rd: u32, val: u64) {
        emit_mov64(&mut self.fast, rd, val);
    }

    fn ldr_state(&mut self, rd: u32, slot: usize) {
        self.emit(ldr_x(rd, 31, slot as u32));
    }

    fn str_state(&mut self, rt: u32, slot: usize) {
        self.emit(str_x(rt, 31, slot as u32));
    }

    // ------------------------------------------------------------ scratch

    fn begin_insn(&mut self, named: u32) {
        debug_assert!(self.nborrows == 0);
        self.named = named;
        self.used = 0;
    }

    /// Take one scratch register for the current instruction. X15..X17 are
    /// free unless the instruction names them; otherwise a register of
    /// X19..X29 is borrowed and saved into a state slot first.
    fn take_scratch(&mut self) -> u8 {
        for r in 15..=17u8 {
            if (self.named >> r) & 1 == 0 && (self.used >> r) & 1 == 0 {
                self.used |= 1 << r;
                return r;
            }
        }
        for r in 19..=29u8 {
            if (self.named >> r) & 1 == 0 && (self.used >> r) & 1 == 0 {
                let slot = self.nborrows;
                debug_assert!(slot < MAX_BORROWS);
                self.borrows[slot] = r;
                self.nborrows = slot + 1;
                self.used |= 1 << r;
                let off = (off::BORROW + slot * 8) as u32;
                self.emit(str_x(r as u32, 31, off));
                return r;
            }
        }
        panic!("out of scratch registers");
    }

    /// Take a scratch register that must survive a slow-path round trip.
    /// The slow stub and the post-branch reloads clobber X15..X17, but the
    /// stub saves and restores X19..X29 through the guest state, so a
    /// borrowed register still holds its value after the stub returns to
    /// the retry point. Used for values that are live across the TLB check.
    fn take_borrow(&mut self) -> u8 {
        for r in 19..=29u8 {
            if (self.named >> r) & 1 == 0 && (self.used >> r) & 1 == 0 {
                let slot = self.nborrows;
                debug_assert!(slot < MAX_BORROWS);
                self.borrows[slot] = r;
                self.nborrows = slot + 1;
                self.used |= 1 << r;
                let off = (off::BORROW + slot * 8) as u32;
                self.emit(str_x(r as u32, 31, off));
                return r;
            }
        }
        unreachable!("at most six registers are borrowed per instruction, eleven are available");
    }

    fn end_insn(&mut self) {
        for slot in (0..self.nborrows).rev() {
            let r = self.borrows[slot] as u32;
            let off = (off::BORROW + slot * 8) as u32;
            self.emit(ldr_x(r, 31, off));
        }
        self.nborrows = 0;
        self.used = 0;
        self.named = 0;
    }

    // ------------------------------------------------------------ exits

    fn emit_exit(&mut self, reason: u64, pc_val: u64) {
        self.emit_mov64(15, pc_val);
        self.str_state(15, off::PC);
        self.emit(movz(16, reason as u32, 0));
        self.str_state(16, off::REASON);
        let idx = self.fast.len();
        self.emit(0);
        self.bfix.push(idx);
    }

    /// Exit whose next PC is already in x15.
    fn emit_exit_x15(&mut self, reason: u64) {
        self.str_state(15, off::PC);
        self.emit(movz(16, reason as u32, 0));
        self.str_state(16, off::REASON);
        let idx = self.fast.len();
        self.emit(0);
        self.bfix.push(idx);
    }

    fn emit_exit_system(&mut self, pc_val: u64, insn: u32) {
        self.emit_mov64(16, insn as u64);
        self.str_state(16, off::EXTRA);
        self.emit_exit(EXIT_SYSTEM, pc_val);
    }

    // ------------------------------------------------------------ simple instructions

    fn emit_simple(&mut self, w: u32, fields: &SimpleFields) {
        let mut named = 0u32;
        let mut sp_flag = false;
        for f in fields.iter() {
            let r = (w >> f.shift) & 31;
            if r == 31 {
                if f.sp {
                    sp_flag = true;
                }
            } else {
                named |= 1 << r;
            }
        }
        let x18 = named & (1 << 18) != 0;
        let low3 = named & (0x7 << 15) != 0;
        if !x18 && !sp_flag && !low3 {
            self.emit(w);
            return;
        }
        self.begin_insn(named);
        let mut b18 = None;
        let mut bsp = None;
        if x18 {
            let b = self.take_scratch();
            self.ldr_state(b as u32, off::x(18));
            b18 = Some(b);
        }
        if sp_flag {
            let b = self.take_scratch();
            self.ldr_state(b as u32, off::SP);
            bsp = Some(b);
        }
        // Guest X15..X17 are scratch in translated code: the state is their
        // authority between instructions, so load the ones this instruction
        // names before running it (and store them back below).
        for r in 15..=17u8 {
            if named & (1 << r) != 0 {
                self.ldr_state(r as u32, off::x(r as usize));
            }
        }
        let mut rw = w;
        if let Some(b) = b18 {
            for f in fields.iter() {
                if (rw >> f.shift) & 31 == 18 {
                    rw = (rw & !(31 << f.shift)) | ((b as u32) << f.shift);
                }
            }
        }
        if let Some(b) = bsp {
            for f in fields.iter() {
                if f.sp && (rw >> f.shift) & 31 == 31 {
                    rw = (rw & !(31 << f.shift)) | ((b as u32) << f.shift);
                }
            }
        }
        self.emit(rw);
        if let Some(b) = b18 {
            self.str_state(b as u32, off::x(18));
        }
        if let Some(b) = bsp {
            self.str_state(b as u32, off::SP);
        }
        for r in 15..=17u8 {
            if named & (1 << r) != 0 {
                self.str_state(r as u32, off::x(r as usize));
            }
        }
        self.end_insn();
    }

    // ------------------------------------------------------------ ADR / ADRP / MOV

    fn emit_mov_guest(&mut self, rd: u8, val: u64) {
        let rd = rd as u32;
        if (15..=17).contains(&rd) {
            self.begin_insn(1 << rd);
            self.emit_mov64(rd, val);
            self.str_state(rd, off::x(rd as usize));
            self.end_insn();
        } else if rd == 18 {
            self.begin_insn(1 << 18);
            let b = self.take_scratch();
            self.emit_mov64(b as u32, val);
            self.str_state(b as u32, off::x(18));
            self.end_insn();
        } else {
            self.emit_mov64(rd, val);
        }
    }

    // ------------------------------------------------------------ system registers

    fn emit_mrs(&mut self, reg: SysReg, rt: u8) {
        if rt == 31 {
            return; // XZR destination
        }
        let rt = rt as u32;
        let const_val: Option<u64> = match reg {
            SysReg::TpidrroEl0 => Some(0),
            SysReg::CtrEl0 => Some(CTR_VALUE),
            SysReg::DczidEl0 => Some(0x14),
            SysReg::TpidrEl0 => None,
            _ => unreachable!("decoded elsewhere"),
        };
        let special = (15..=17).contains(&rt) || rt == 18;
        if special {
            self.begin_insn(1 << rt);
        }
        let dst: u32 = if rt == 18 {
            let b = self.take_scratch();
            match const_val {
                Some(v) => self.emit_mov64(b as u32, v),
                None => self.ldr_state(b as u32, off::TLS),
            }
            self.str_state(b as u32, off::x(18));
            b as u32
        } else {
            match const_val {
                Some(v) => self.emit_mov64(rt, v),
                None => self.ldr_state(rt, off::TLS),
            }
            if (15..=17).contains(&rt) {
                self.str_state(rt, off::x(rt as usize));
            }
            rt
        };
        let _ = dst;
        if special {
            self.end_insn();
        }
    }

    fn emit_msr_tpidr(&mut self, rt: u8) {
        if rt == 31 {
            self.emit(str_x(31, 31, off::TLS as u32));
            return;
        }
        let rt = rt as u32;
        if (15..=17).contains(&rt) {
            self.begin_insn(1 << rt);
            self.ldr_state(rt, off::x(rt as usize));
            self.str_state(rt, off::TLS);
            self.end_insn();
        } else if rt == 18 {
            self.begin_insn(1 << 18);
            let b = self.take_scratch();
            self.ldr_state(b as u32, off::x(18));
            self.str_state(b as u32, off::TLS);
            self.end_insn();
        } else {
            self.str_state(rt, off::TLS);
        }
    }

    fn emit_add_imm_signed(&mut self, rd: u32, rn: u32, imm: i64) {
        debug_assert!(imm.unsigned_abs() < (1 << 24));
        if imm == 0 {
            if rd != rn {
                self.emit(mov_reg(rd, rn));
            }
            return;
        }
        let neg = imm < 0;
        let mag = imm.unsigned_abs() as u32;
        let lo = mag & 0xFFF;
        let hi = mag >> 12;
        if hi != 0 {
            if neg {
                self.emit(sub_imm_sh(rd, rn, hi));
            } else {
                self.emit(add_imm_sh(rd, rn, hi));
            }
            if lo != 0 {
                if neg {
                    self.emit(sub_imm(rd, rd, lo));
                } else {
                    self.emit(add_imm(rd, rd, lo));
                }
            }
        } else if neg {
            self.emit(sub_imm(rd, rn, lo));
        } else {
            self.emit(add_imm(rd, rn, lo));
        }
    }

    // ------------------------------------------------------------ memory

    fn maybe_sync(&mut self, r: u8, named: u32) {
        if (15..=17).contains(&r) && named & (1 << r) != 0 {
            self.ldr_state(r as u32, off::x(r as usize));
        }
    }

    /// Load the guest values of named X15..X17 into their host registers.
    /// (In the checked path this happens after the TLB branch, because the
    /// scratch registers are busy up to there; identity mode needs it before
    /// the access itself.)
    fn sync_named(&mut self, named: u32) {
        for r in 15..=17u8 {
            if named & (1 << r) != 0 {
                self.ldr_state(r as u32, off::x(r as usize));
            }
        }
    }

    /// Write back named X15..X17 (and an x18 stand-in) to the state and
    /// release the instruction's borrows.
    fn finish_named(&mut self, named: u32, b18: Option<u8>) {
        for r in 15..=17u8 {
            if named & (1 << r) != 0 {
                self.str_state(r as u32, off::x(r as usize));
            }
        }
        if let Some(b) = b18 {
            self.str_state(b as u32, off::x(18));
        }
        self.end_insn();
    }

    /// Emit the access itself in identity mode: the address in `a_reg` is
    /// already a host address, so no delta is added.
    fn emit_host_access(&mut self, info: &MemInfo, a_reg: u8, b18: Option<u8>, has_rs: bool) {
        match info.kind {
            MKind::Single {
                rt,
                v,
                bytes,
                signed,
                dest32,
            } => {
                let (sz, opc, vbit) =
                    single_params(bytes, signed, info.access == Access::Load, v, dest32);
                let rt_actual: u32 = if v {
                    rt as u32
                } else if rt == 18 {
                    b18.expect("x18 data") as u32
                } else {
                    rt as u32
                };
                self.emit(ldst_uoff(sz, opc, vbit, rt_actual, a_reg as u32, 0));
            }
            MKind::Raw {
                rt, rt2, pair, v, ..
            } => {
                // A pair's raw word kept its pre/post-index bits (the offset
                // was cleared): clear them too so the emitted instruction is
                // a plain no-offset access at the computed address.
                let mut mask = !(0x1F << 5);
                let mut force_offset = 0u32;
                if pair {
                    // Emit the plain offset form (mode bits 10), not the
                    // pre/post-index form and not 00 (which is LDNP/STNP or
                    // unallocated for LDPSW): the writeback is done by the
                    // generated code, not by the emitted instruction.
                    mask &= !(0x3 << 23);
                    force_offset = 2 << 23;
                } else if v {
                    // Structured SIMD: clear the post-index bit and its
                    // immediate, for the same reason.
                    mask &= !(0x009F << 16);
                }
                // The base goes straight into the instruction's Rn field.
                // That is only safe when the instruction does not already
                // name that register as an operand (LDP Rt == Rn is
                // unpredictable); then the address moves to a borrowed
                // register first. Borrows never overlap named registers.
                let data_reg = |r: u8| -> u32 {
                    if r == 18 {
                        u32::from(b18.unwrap_or(r))
                    } else {
                        u32::from(r)
                    }
                };
                let rs = ((info.raw >> 16) & 31) as u8;
                let mut base = a_reg;
                if (a_reg as u32 == data_reg(rt))
                    || (pair && a_reg as u32 == data_reg(rt2))
                    || (!v && has_rs && a_reg as u32 == data_reg(rs))
                {
                    let s = self.take_borrow();
                    self.emit(mov_reg(s as u32, a_reg as u32));
                    base = s;
                }
                let mut rw = (info.raw & mask) | force_offset | ((base as u32) << 5);
                if !v {
                    if let Some(b) = b18 {
                        subst_field(&mut rw, 0, b);
                        if pair {
                            subst_field(&mut rw, 10, b);
                        }
                        if has_rs {
                            subst_field(&mut rw, 16, b);
                        }
                    }
                }
                self.emit(rw);
            }
        }
    }

    fn emit_mem(&mut self, w: u32, info: &MemInfo) {
        let has_rs = (w & 0x3F00_0000) == 0x0800_0000
            || ((w & 0x3F00_0000) == 0x3800_0000 && (w >> 21) & 1 == 1 && (w >> 10) & 3 == 0);
        let mut named = 0u32;
        let mark = |r: u8, named: &mut u32| {
            if r != 31 {
                *named |= 1 << r;
            }
        };
        match info.kind {
            MKind::Single { rt, v, .. } => {
                if !v {
                    mark(rt, &mut named);
                }
            }
            MKind::Raw {
                rt, rt2, pair, v, ..
            } => {
                if !v {
                    mark(rt, &mut named);
                    if pair {
                        mark(rt2, &mut named);
                    }
                    if has_rs {
                        mark(((w >> 16) & 31) as u8, &mut named);
                    }
                }
            }
        }
        mark(info.rn, &mut named);
        if let AMode::Reg { rm, .. } = info.mode {
            mark(rm, &mut named);
        }

        self.begin_insn(named);

        let b18: Option<u8> = if named & (1 << 18) != 0 {
            let b = self.take_borrow();
            self.ldr_state(b as u32, off::x(18));
            Some(b)
        } else {
            None
        };

        // Registers the address computation reads must be in place first.
        self.maybe_sync(info.rn, named);
        if let AMode::Reg { rm, .. } = info.mode {
            self.maybe_sync(rm, named);
        }

        let rn = info.rn;
        let base_reg: u8 = if rn == 31 {
            let s = self.take_borrow();
            self.ldr_state(s as u32, off::SP);
            s
        } else if rn == 18 {
            b18.expect("x18 base")
        } else {
            rn
        };
        // Identity mode: a single-register access in base+offset form is
        // the guest's own instruction (guest VA == host VA), no borrows.
        if self.identity {
            if let MKind::Single {
                rt,
                v,
                bytes,
                signed,
                dest32,
            } = info.kind
            {
                let (sz, opc, vbit) =
                    single_params(bytes, signed, info.access == Access::Load, v, dest32);
                // Only a scaled unsigned offset fits the unsigned-offset form;
                // unscaled (LDUR/STUR) and out-of-range offsets take the
                // general path below, which adds the offset into a register.
                let unit = if vbit == 1 && opc >= 2 { 4 } else { sz };
                let direct_off: Option<u32> = match info.mode {
                    AMode::Base => Some(0),
                    AMode::Off(imm)
                        if imm >= 0
                            && (imm as u64) % (1u64 << unit) == 0
                            && ((imm as u64) >> unit) <= 0xFFF =>
                    {
                        Some(imm as u32)
                    }
                    _ => None,
                };
                if let Some(off) = direct_off {
                    self.sync_named(named);
                    let rt_actual: u32 = if v {
                        rt as u32
                    } else if rt == 18 {
                        b18.expect("x18 data") as u32
                    } else {
                        rt as u32
                    };
                    self.emit(ldst_uoff(sz, opc, vbit, rt_actual, base_reg as u32, off));
                    self.finish_named(named, b18);
                    return;
                }
            }
        }
        let mut wb_pre: Option<u8> = None;
        let mut wb_post: Option<(u8, i64)> = None;
        let a_reg: u8;
        match info.mode {
            AMode::Base => a_reg = base_reg,
            AMode::Off(imm) => {
                if imm == 0 {
                    a_reg = base_reg;
                } else {
                    let s = self.take_borrow();
                    self.emit_add_imm_signed(s as u32, base_reg as u32, imm);
                    a_reg = s;
                }
            }
            AMode::Pre(imm) => {
                let s = self.take_borrow();
                self.emit_add_imm_signed(s as u32, base_reg as u32, imm);
                a_reg = s;
                wb_pre = Some(rn);
            }
            AMode::Post(imm) => {
                a_reg = base_reg;
                wb_post = Some((rn, imm));
            }
            AMode::Reg { rm, option, shift } => {
                let rm_actual: u32 = if rm == 31 {
                    31
                } else if rm == 18 {
                    b18.expect("x18 index") as u32
                } else {
                    rm as u32
                };
                let s = self.take_borrow();
                self.emit(add_ext(
                    s as u32,
                    base_reg as u32,
                    rm_actual,
                    option as u32,
                    shift as u32,
                ));
                a_reg = s;
            }
            AMode::Literal(off) => {
                let s = self.take_borrow();
                let target = self.pc.wrapping_add(off as u64);
                self.emit_mov64(s as u32, target);
                a_reg = s;
            }
        }

        // Exclusives and LSE atomics stay on the checked path: the slow path
        // emulates them with host atomics, so the engine never executes an
        // LSE instruction the host CPU may not implement.
        let identity_access = matches!(info.kind, MKind::Single { .. })
            || matches!(
                info.kind,
                MKind::Raw { pair: true, .. } | MKind::Raw { v: true, .. }
            );
        if self.identity && identity_access {
            // Identity: the computed guest address is the host address.
            self.sync_named(named);
            self.emit_host_access(info, a_reg, b18, has_rs);
            if let Some(dest) = wb_pre {
                if dest == 31 {
                    self.str_state(a_reg as u32, off::SP);
                } else {
                    self.emit(mov_reg(dest as u32, a_reg as u32));
                }
            }
            if let Some((dest, imm)) = wb_post {
                self.emit_add_imm_signed(base_reg as u32, base_reg as u32, imm);
                if dest == 31 {
                    self.str_state(base_reg as u32, off::SP);
                }
            }
            self.finish_named(named, b18);
            return;
        }

        // ---- TLB fast path
        let size = mem_bytes(info);
        let store_table = !matches!(info.access, Access::Load);
        // `idx` and `tag` only live up to the branch and may use X15..X17;
        // `delta` is needed after it, so it is borrowed like `a_reg`.
        let idx = self.take_scratch();
        let tag = self.take_scratch();
        let delta = self.take_borrow();
        // The retry point comes after the borrow saves that the allocations
        // above may have emitted: those hold the guest register values and
        // must not run again with whatever the slow stub left in the
        // borrowed registers.
        let retry_idx = self.fast.len();
        // Slot = (vpn + (vpn >> 11) + (vpn >> 22)) & 2047, vpn taken from
        // the page of the access's last byte. Indexing by the low 11 vpn
        // bits alone lets two hot pages whose numbers differ only above
        // bit 23 (a stack page and a buffer page, say) evict each other on
        // every access; the additive fold spreads them. Adjacent vpns always
        // get different slots, so a page-crossing access still never hits.
        let vpn_src = if size > 1 {
            self.emit(add_imm(tag as u32, a_reg as u32, size - 1));
            tag
        } else {
            a_reg
        };
        self.emit(ubfx(idx as u32, vpn_src as u32, 12, 52)); // idx = vpn
        self.emit(ubfx(tag as u32, idx as u32, 11, 41)); // tag = vpn >> 11
        self.emit(add_reg(idx as u32, idx as u32, tag as u32, 0, 0));
        self.emit(add_reg(idx as u32, idx as u32, tag as u32, 1, 11)); // + vpn >> 22
        self.emit(ubfx(idx as u32, idx as u32, 0, 11));
        // Load slots start at 1 and store slots at 2049: slot 0 of the
        // load table sits just below the state and is a real slot.
        let base_slot: u32 = if store_table { 2049 } else { 1 };
        self.emit(add_imm(idx as u32, idx as u32, base_slot));
        // sub idx, sp, idx, lsl #4 (extended register: SP as Rn)
        self.emit(sub_ext(idx as u32, 31, idx as u32, 3, 4));
        self.emit(ldp_x(tag as u32, delta as u32, idx as u32, 0));
        self.emit(and_page(idx as u32, a_reg as u32));
        self.emit(sub_shift(tag as u32, tag as u32, idx as u32, 0, 0));
        let branch_idx = self.fast.len();
        self.emit(0); // cbnz tag, cold (patched in finish)
        let branch_reg = tag;

        // Named X15..X17 come back after the branch: on a miss, the slow
        // stub and the resume path clobber them.
        for r in 15..=17u8 {
            if named & (1 << r) != 0 {
                self.ldr_state(r as u32, off::x(r as usize));
            }
        }

        // ---- the access
        match info.kind {
            MKind::Single {
                rt,
                v,
                bytes,
                signed,
                dest32,
            } => {
                let (sz, opc, vbit) =
                    single_params(bytes, signed, info.access == Access::Load, v, dest32);
                let rt_actual: u32 = if v {
                    rt as u32
                } else if rt == 18 {
                    b18.expect("x18 data") as u32
                } else {
                    rt as u32
                };
                self.emit(ldst_reg(
                    sz,
                    opc,
                    vbit,
                    rt_actual,
                    a_reg as u32,
                    delta as u32,
                ));
            }
            MKind::Raw { pair, v, .. } => {
                // Host address in `tag` (dead after the compare).
                self.emit(add_reg(tag as u32, a_reg as u32, delta as u32, 0, 0));
                let mut rw = (info.raw & !(0x1F << 5)) | ((tag as u32) << 5);
                if !v {
                    if let Some(b) = b18 {
                        subst_field(&mut rw, 0, b);
                        if pair {
                            subst_field(&mut rw, 10, b);
                        }
                        if has_rs {
                            subst_field(&mut rw, 16, b);
                        }
                    }
                }
                self.emit(rw);
            }
        }

        // ---- fast-path writeback
        if let Some(dest) = wb_pre {
            if dest == 31 {
                self.str_state(a_reg as u32, off::SP);
            } else {
                self.emit(mov_reg(dest as u32, a_reg as u32));
            }
        }
        if let Some((dest, imm)) = wb_post {
            self.emit_add_imm_signed(base_reg as u32, base_reg as u32, imm);
            if dest == 31 {
                self.str_state(base_reg as u32, off::SP);
            }
        }

        // jump over the done-path reload block to the tail
        let b_tail_idx = self.fast.len();
        self.emit(0);

        // ---- helper resume: DONE (the helper performed the access itself)
        let done_idx = self.fast.len();
        for r in 0..=30u8 {
            if named & (1 << r) != 0 {
                if r == 18 {
                    let b = b18.expect("x18 named");
                    self.ldr_state(b as u32, off::x(18));
                } else {
                    self.ldr_state(r as u32, off::x(r as usize));
                }
            }
        }
        // ---- tail
        let tail_idx = self.fast.len();
        self.fast[b_tail_idx] = b(((tail_idx - b_tail_idx) * 4) as i64);
        for r in 15..=17u8 {
            if named & (1 << r) != 0 {
                self.str_state(r as u32, off::x(r as usize));
            }
        }
        if let Some(b) = b18 {
            self.str_state(b as u32, off::x(18));
        }
        self.end_insn();

        self.sites.push(SiteRec {
            insn: w,
            guest_pc: self.pc,
            retry_idx,
            done_idx,
            branch_idx,
            branch_reg,
        });
    }

    // ------------------------------------------------------------ finish

    fn finish(mut self, region_off: usize, region_size: usize) -> Result<BlockOut, TransErr> {
        let fast_bytes = self.fast.len() * 4;
        let n = self.sites.len();
        let cold_base = fast_bytes;
        // Site descriptors hold u64 fields, so the area is 8-byte aligned
        // (and block sizes stay multiples of 8 for the next block).
        let desc_off = (fast_bytes + n * 12 + 7) & !7;
        let total = desc_off + n * 32;
        debug_assert_eq!(desc_off % 8, 0);
        if region_off + total > region_size {
            return Err(TransErr::RegionFull);
        }
        let abs = |o: usize| (region_off + o) as i64;
        for idx in &self.bfix {
            let pc = abs(idx * 4);
            self.fast[*idx] = b(OFF_EPILOGUE as i64 - pc);
        }
        for (i, site) in self.sites.iter().enumerate() {
            let stub = abs(cold_base + i * 12);
            let pc = abs(site.branch_idx * 4);
            self.fast[site.branch_idx] = cbnz(true, site.branch_reg as u32, stub - pc);
        }
        let mut cold = Vec::with_capacity(n * 3);
        for i in 0..n {
            let stub_off = abs(cold_base + i * 12);
            let desc = abs(desc_off + i * 32);
            let page_delta = (desc & !0xFFF) - (stub_off & !0xFFF);
            // The descriptor pointer travels in X15: a scratch register the
            // stub and the post-branch reloads already treat as clobbered,
            // never a guest value the stub would save into the state.
            cold.push(adrp(15, page_delta));
            cold.push(add_imm(15, 15, (desc & 0xFFF) as u32));
            cold.push(b(OFF_SLOW as i64 - (stub_off + 8)));
        }
        Ok(BlockOut {
            fast: self.fast,
            cold,
            sites: self.sites,
            total,
            desc_off,
            uses_fp: self.uses_fp,
        })
    }
}

fn subst_field(w: &mut u32, shift: u8, new_reg: u8) {
    if (*w >> shift) & 31 == 18 {
        *w = (*w & !(31 << shift)) | ((new_reg as u32) << shift);
    }
}

pub fn mem_bytes(info: &MemInfo) -> u32 {
    match info.kind {
        MKind::Single { bytes, .. } => bytes as u32,
        MKind::Raw { bytes, .. } => bytes as u32,
    }
}

pub fn single_params(
    bytes: u8,
    signed: bool,
    load: bool,
    v: bool,
    dest32: bool,
) -> (u32, u32, u32) {
    if v {
        if bytes == 16 {
            (0, if load { 3 } else { 2 }, 1)
        } else {
            let sz = match bytes {
                1 => 0,
                2 => 1,
                4 => 2,
                8 => 3,
                _ => panic!("bad SIMD width"),
            };
            (sz, if load { 1 } else { 0 }, 1)
        }
    } else {
        let sz = match bytes {
            1 => 0,
            2 => 1,
            4 => 2,
            8 => 3,
            _ => panic!("bad GPR width"),
        };
        let opc = if load {
            if signed {
                if dest32 {
                    3 // LDRSB/LDRSH to W
                } else {
                    2
                }
            } else {
                1
            }
        } else {
            0
        };
        (sz, opc, 0)
    }
}

pub fn translate(
    space: &mut AddressSpace,
    guest_pc: u64,
    region_off: usize,
    region_size: usize,
) -> Result<BlockOut, TransErr> {
    let mut tr = Tr::new(space, guest_pc);
    let page = guest_pc >> 12;
    let mut insns = 0u32;
    loop {
        if insns >= 128 || (tr.pc >> 12) != page {
            tr.emit_exit(EXIT_BRANCH, tr.pc);
            break;
        }
        let w = match tr.space.fetch_insn(tr.pc) {
            Ok(w) => w,
            Err(f) => {
                if insns == 0 {
                    return Err(TransErr::Fault(f));
                }
                tr.emit_exit(EXIT_BRANCH, tr.pc);
                break;
            }
        };
        if w & 0x0E00_0000 == 0x0E00_0000 {
            tr.uses_fp = true;
        }
        let mut terminal = false;
        match decode(w) {
            Kind::Nop => {}
            Kind::Simple(fields) => tr.emit_simple(w, &fields),
            Kind::Adr { imm, rd } => {
                let val = tr.pc.wrapping_add(imm as u64);
                tr.emit_mov_guest(rd, val);
            }
            Kind::Adrp { imm, rd } => {
                let val = (tr.pc & !0xFFF).wrapping_add(imm as u64);
                tr.emit_mov_guest(rd, val);
            }
            Kind::BImm { off, link } => {
                if link {
                    let x30 = tr.pc.wrapping_add(4);
                    tr.emit_mov64(30, x30);
                }
                let target = tr.pc.wrapping_add(off as u64);
                tr.emit_exit(EXIT_BRANCH, target);
                terminal = true;
            }
            Kind::BCond { off, cond } => {
                let inv = cond ^ 1;
                let br = tr.fast.len();
                tr.emit(0);
                let taken = tr.pc.wrapping_add(off as u64);
                tr.emit_exit(EXIT_BRANCH, taken);
                let rel = ((tr.fast.len() - br) * 4) as i64;
                tr.fast[br] = bcond(inv as u32, rel);
                tr.emit_exit(EXIT_BRANCH, tr.pc.wrapping_add(4));
                terminal = true;
            }
            Kind::Cbz {
                off,
                rt,
                is64,
                nonzero,
            } => {
                let rt_actual = if rt == 18 {
                    tr.emit(ldr_x(16, 31, off::x(18) as u32));
                    16
                } else if (15..=17).contains(&rt) {
                    tr.emit(ldr_x(16, 31, off::x(rt as usize) as u32));
                    16
                } else {
                    rt as u32
                };
                let br = tr.fast.len();
                tr.emit(0);
                let taken = tr.pc.wrapping_add(off as u64);
                tr.emit_exit(EXIT_BRANCH, tr.pc.wrapping_add(4));
                let rel = ((tr.fast.len() - br) * 4) as i64;
                tr.fast[br] = if nonzero {
                    cbnz(is64, rt_actual, rel)
                } else {
                    cbz(is64, rt_actual, rel)
                };
                tr.emit_exit(EXIT_BRANCH, taken);
                terminal = true;
            }
            Kind::Tbz {
                off,
                rt,
                bit,
                nonzero,
            } => {
                let rt_actual = if rt == 18 {
                    tr.emit(ldr_x(16, 31, off::x(18) as u32));
                    16
                } else if (15..=17).contains(&rt) {
                    tr.emit(ldr_x(16, 31, off::x(rt as usize) as u32));
                    16
                } else {
                    rt as u32
                };
                let br = tr.fast.len();
                tr.emit(0);
                let taken = tr.pc.wrapping_add(off as u64);
                tr.emit_exit(EXIT_BRANCH, tr.pc.wrapping_add(4));
                let rel = ((tr.fast.len() - br) * 4) as i64;
                tr.fast[br] = if nonzero {
                    tbnz(rt_actual, bit as u32, rel)
                } else {
                    tbz(rt_actual, bit as u32, rel)
                };
                tr.emit_exit(EXIT_BRANCH, taken);
                terminal = true;
            }
            Kind::BReg { kind, rn } => {
                if rn == 31 {
                    tr.emit(movz(15, 0, 0));
                } else if (15..=17).contains(&rn) {
                    tr.emit(ldr_x(15, 31, off::x(rn as usize) as u32));
                } else if rn == 18 {
                    tr.emit(ldr_x(15, 31, off::x(18) as u32));
                } else {
                    tr.emit(mov_reg(15, rn as u32));
                }
                if matches!(kind, BRegKind::Blr) {
                    let x30 = tr.pc.wrapping_add(4);
                    tr.emit_mov64(30, x30);
                }
                tr.emit_exit_x15(EXIT_BRANCH);
                terminal = true;
            }
            Kind::Svc => {
                tr.emit_exit(EXIT_SYSCALL, tr.pc.wrapping_add(4));
                terminal = true;
            }
            Kind::Brk => {
                tr.emit_exit_system(tr.pc, w);
                terminal = true;
            }
            Kind::Mem(info) => tr.emit_mem(w, &info),
            Kind::Mrs { reg, rt } => match reg {
                SysReg::Cntvct | SysReg::Cntfrq => {
                    tr.emit_exit_system(tr.pc, w);
                    terminal = true;
                }
                _ => tr.emit_mrs(reg, rt),
            },
            Kind::Msr { reg, rt } => {
                debug_assert_eq!(reg, SysReg::TpidrEl0);
                tr.emit_msr_tpidr(rt);
            }
            Kind::IcIvau { .. } | Kind::Emulate => {
                tr.emit_exit_system(tr.pc, w);
                terminal = true;
            }
            Kind::Unsupported => {
                if insns == 0 {
                    return Err(TransErr::Unsupported { pc: tr.pc, insn: w });
                }
                tr.emit_exit(EXIT_BRANCH, tr.pc);
                terminal = true;
            }
        }
        tr.pc = tr.pc.wrapping_add(4);
        insns += 1;
        if terminal {
            break;
        }
    }
    tr.finish(region_off, region_size)
}

pub const CTR_VALUE: u64 = 0x8444_C004;
