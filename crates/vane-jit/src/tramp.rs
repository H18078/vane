// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The fixed code at the start of a JIT region: the trampoline that enters
//! guest code, the epilogue every block exits through, the helper trampoline,
//! and the shared slow-path stub.

use crate::enc::*;
use crate::state::{off, EXIT_BRANCH, JC_BASE, TLB_TABLE};
use vane_host::JitRegion;

pub const OFF_TRAMPOLINE: usize = 0x000;
pub const OFF_EPILOGUE: usize = 0x200;
pub const OFF_HELPER_TRAMP: usize = 0x400;
pub const OFF_SLOW: usize = 0x420;
pub const OFF_BLOCKS: usize = 0x1000;

const VEC_DELTA: u32 = (2 * TLB_TABLE + 512) as u32; // 0x10200

struct Code {
    words: Vec<u32>,
}

impl Code {
    fn new() -> Code {
        Code {
            words: vec![0; OFF_BLOCKS / 4],
        }
    }

    fn at(&self, byte_off: usize) -> usize {
        byte_off / 4
    }

    fn put(&mut self, byte_off: usize, w: u32) {
        let i = self.at(byte_off);
        self.words[i] = w;
    }
}

fn emit_save_gprs(c: &mut Code, mut at: usize) -> usize {
    let pairs: [(u32, u32, usize); 7] = [
        (0, 1, off::x(0)),
        (2, 3, off::x(2)),
        (4, 5, off::x(4)),
        (6, 7, off::x(6)),
        (8, 9, off::x(8)),
        (10, 11, off::x(10)),
        (12, 13, off::x(12)),
    ];
    for (a, b, off) in pairs {
        c.put(at, stp_x(a, b, 31, off as i32));
        at += 4;
    }
    c.put(at, str_x(14, 31, off::x(14) as u32));
    at += 4;
    let hpairs: [(u32, u32, usize); 6] = [
        (19, 20, off::x(19)),
        (21, 22, off::x(21)),
        (23, 24, off::x(23)),
        (25, 26, off::x(25)),
        (27, 28, off::x(27)),
        (29, 30, off::x(29)),
    ];
    for (a, b, off) in hpairs {
        c.put(at, stp_x(a, b, 31, off as i32));
        at += 4;
    }
    at
}

fn emit_load_gprs(c: &mut Code, mut at: usize) -> usize {
    let pairs: [(u32, usize); 7] = [
        (0, off::x(0)),
        (2, off::x(2)),
        (4, off::x(4)),
        (6, off::x(6)),
        (8, off::x(8)),
        (10, off::x(10)),
        (12, off::x(12)),
    ];
    for (i, off) in pairs {
        c.put(at, ldp_x(i, i + 1, 31, off as i32));
        at += 4;
    }
    c.put(at, ldr_x(14, 31, off::x(14) as u32));
    at += 4;
    let hpairs: [(u32, usize); 6] = [
        (19, off::x(19)),
        (21, off::x(21)),
        (23, off::x(23)),
        (25, off::x(25)),
        (27, off::x(27)),
        (29, off::x(29)),
    ];
    for (i, off) in hpairs {
        c.put(at, ldp_x(i, i + 1, 31, off as i32));
        at += 4;
    }
    at
}

fn emit_vec_base(c: &mut Code, at: usize, rd: u32) -> usize {
    let lo = VEC_DELTA & 0xFFFF;
    let hi = VEC_DELTA >> 16;
    c.put(at, movz(rd, lo, 0));
    c.put(at + 4, movk(rd, hi, 16));
    c.put(at + 8, sub_ext(rd, 31, rd, 3, 0));
    at + 12
}

fn emit_save_vecs(c: &mut Code, at: usize) -> usize {
    let mut at = at;
    for q in (0..32).step_by(2) {
        c.put(at, stp_q_post(q, q + 1, 16, 32));
        at += 4;
    }
    at
}

fn emit_load_vecs(c: &mut Code, at: usize) -> usize {
    let mut at = at;
    for q in (0..32).step_by(2) {
        c.put(at, ldp_q_post(q, q + 1, 16, 32));
        at += 4;
    }
    at
}

/// Writes the trampoline, epilogue, helper trampoline and slow stub into the
/// region. `slow_helper` is the address of the Rust slow-path function.
pub fn emit_header(region: JitRegion, slow_helper: usize) -> Result<(), &'static str> {
    if region.size() < OFF_BLOCKS + 4096 {
        return Err("JIT region too small");
    }
    let mut c = Code::new();

    // ---- trampoline (0x000): x0 = state, x1 = entry
    {
        let mut at = OFF_TRAMPOLINE;
        c.put(at, sub_imm(31, 31, 160));
        at += 4;
        let save = [
            (19u32, 20u32, 0u32),
            (21, 22, 16),
            (23, 24, 32),
            (25, 26, 48),
            (27, 28, 64),
            (29, 30, 80),
        ];
        for (a, b, off) in save {
            c.put(at, stp_x(a, b, 31, off as i32));
            at += 4;
        }
        let fsave = [
            (8u32, 9u32, 96u32),
            (10, 11, 112),
            (12, 13, 128),
            (14, 15, 144),
        ];
        for (a, b, off) in fsave {
            c.put(at, stp_d(a, b, 31, off as i32));
            at += 4;
        }
        c.put(at, add_imm(16, 31, 0)); // mov x16, sp
        at += 4;
        c.put(at, mov_reg(17, 1)); // x17 = entry
        at += 4;
        c.put(at, add_imm(31, 0, 0)); // mov sp, x0
        at += 4;
        c.put(at, str_x(16, 31, off::HOST_SP as u32));
        at += 4;
        c.put(at, ldr_x(16, 31, off::NZCV as u32));
        at += 4;
        c.put(at, msr_nzcv(16));
        at += 4;
        // Vector registers are only saved/restored once the guest has
        // executed FP/SIMD code (`fp_flag`).
        c.put(at, ldr_x(16, 31, off::FP_FLAG as u32));
        at += 4;
        let cbnz_fp = at;
        at += 4;
        let b_skip = at;
        at += 4;
        let do_fp = at;
        at = emit_vec_base(&mut c, at, 16);
        at = emit_load_vecs(&mut c, at);
        let skip = at;
        c.words[cbnz_fp / 4] = cbnz(true, 16, do_fp as i64 - cbnz_fp as i64);
        c.words[b_skip / 4] = b(skip as i64 - b_skip as i64);
        at = emit_load_gprs(&mut c, at);
        c.put(at, br(17));
        at += 4;
        debug_assert!(at <= OFF_EPILOGUE);
    }

    // ---- epilogue (0x200)
    {
        let mut at = OFF_EPILOGUE;
        at = emit_save_gprs(&mut c, at);
        c.put(at, mrs_nzcv(16));
        at += 4;
        c.put(at, str_x(16, 31, off::NZCV as u32));
        at += 4;
        // Vector registers are only saved/restored once the guest has
        // executed FP/SIMD code (`fp_flag`).
        c.put(at, ldr_x(16, 31, off::FP_FLAG as u32));
        at += 4;
        let cbnz_fp = at;
        at += 4;
        let b_skip = at;
        at += 4;
        let do_fp = at;
        at = emit_vec_base(&mut c, at, 16);
        at = emit_save_vecs(&mut c, at);
        let skip = at;
        c.words[cbnz_fp / 4] = cbnz(true, 16, do_fp as i64 - cbnz_fp as i64);
        c.words[b_skip / 4] = b(skip as i64 - b_skip as i64);

        // ---- jump cache: a branch exit whose target is cached goes straight
        // into the cached block (guest registers reloaded from the state)
        // instead of returning to the dispatcher.
        c.put(at, ldr_x(16, 31, off::REASON as u32));
        at += 4;
        c.put(at, cmp_imm(16, EXIT_BRANCH as u32));
        at += 4;
        let b_not_branch = at;
        at += 4;
        c.put(at, ldr_x(0, 31, off::PC as u32)); // x0 = pc
        at += 4;
        c.put(at, ldr_x(16, 31, off::JC_GEN as u32));
        at += 4;
        c.put(at, ubfx(16, 16, 0, 16)); // generation (16 bits)
        at += 4;
        c.put(at, lsl_imm(16, 16, 48));
        at += 4;
        c.put(at, orr_reg(16, 0, 16)); // expected tag = pc | gen << 48
        at += 4;
        // slot = (pc ^ pc >> 16 ^ pc >> 32) & (JC_ENTRIES - 1)
        c.put(at, ubfx(1, 0, 16, 48)); // x1 = pc >> 16
        at += 4;
        c.put(at, eor_shift(2, 0, 1, 0, 0)); // x2 = pc ^ pc >> 16
        at += 4;
        c.put(at, ubfx(1, 0, 32, 32)); // x1 = pc >> 32
        at += 4;
        c.put(at, eor_shift(2, 2, 1, 0, 0));
        at += 4;
        c.put(at, ubfx(2, 2, 0, 14));
        at += 4;
        // address = sp + JC_BASE + slot * 16
        c.put(at, add_imm_sh(1, 31, (JC_BASE >> 12) as u32));
        at += 4;
        c.put(at, add_reg(1, 1, 2, 0, 4));
        at += 4;
        c.put(at, ldp_x(2, 3, 1, 0)); // x2 = tag, x3 = target
        at += 4;
        c.put(at, cmp(2, 16));
        at += 4;
        let b_miss = at;
        at += 4;
        c.put(at, mov_reg(17, 3)); // x17 = target (survives the reloads)
        at += 4;
        c.put(at, ldr_x(16, 31, off::STATS_CHAIN as u32));
        at += 4;
        c.put(at, add_imm(16, 16, 1));
        at += 4;
        c.put(at, str_x(16, 31, off::STATS_CHAIN as u32));
        at += 4;
        // hit: restore the guest's flags, vectors and GPRs, then enter the
        // cached block. SP is still the state pointer, so the block starts
        // in exactly the state the trampoline would have handed it.
        c.put(at, ldr_x(16, 31, off::NZCV as u32));
        at += 4;
        c.put(at, msr_nzcv(16));
        at += 4;
        c.put(at, ldr_x(16, 31, off::FP_FLAG as u32));
        at += 4;
        let cbnz_fp = at;
        at += 4;
        let b_skip = at;
        at += 4;
        let do_fp = at;
        at = emit_vec_base(&mut c, at, 16);
        at = emit_load_vecs(&mut c, at);
        let skip = at;
        c.words[cbnz_fp / 4] = cbnz(true, 16, do_fp as i64 - cbnz_fp as i64);
        c.words[b_skip / 4] = b(skip as i64 - b_skip as i64);
        at = emit_load_gprs(&mut c, at);
        c.put(at, br(17));
        at += 4;

        // ---- exit to the dispatcher
        let normal = at;
        c.put(at, ldr_x(0, 31, off::REASON as u32));
        at += 4;
        c.put(at, ldr_x(16, 31, off::HOST_SP as u32));
        at += 4;
        c.put(at, add_imm(31, 16, 0)); // mov sp, x16
        at += 4;
        let restore = [
            (19u32, 20u32, 0i32),
            (21, 22, 16),
            (23, 24, 32),
            (25, 26, 48),
            (27, 28, 64),
            (29, 30, 80),
        ];
        for (a, b, off) in restore {
            c.put(at, ldp_x(a, b, 31, off));
            at += 4;
        }
        let frestore = [
            (8u32, 9u32, 96i32),
            (10, 11, 112),
            (12, 13, 128),
            (14, 15, 144),
        ];
        for (a, b, off) in frestore {
            c.put(at, ldp_d(a, b, 31, off));
            at += 4;
        }
        c.put(at, add_imm(31, 31, 160));
        at += 4;
        c.put(at, ret(30));
        at += 4;
        // b.ne to the dispatcher exit (condition code 1 = NE)
        c.words[b_not_branch / 4] = bcond(1, normal as i64 - b_not_branch as i64);
        c.words[b_miss / 4] = bcond(1, normal as i64 - b_miss as i64);
        debug_assert!(at <= OFF_HELPER_TRAMP);
    }

    // ---- helper trampoline (0x400): ldr x16, [pc, #8]; br x16; .quad helper
    {
        c.put(OFF_HELPER_TRAMP, ldr_lit_x(16, 8));
        c.put(OFF_HELPER_TRAMP + 4, br(16));
        c.words[(OFF_HELPER_TRAMP + 8) / 4] = slow_helper as u32;
        c.words[(OFF_HELPER_TRAMP + 12) / 4] = (slow_helper >> 32) as u32;
    }

    // ---- generic slow stub (0x420)
    {
        let mut at = OFF_SLOW;
        c.put(at, str_x(15, 31, off::SLOW_RESUME as u32)); // stash desc pointer (in X15)
        at += 4;
        at = emit_save_gprs(&mut c, at);
        c.put(at, mrs_nzcv(16));
        at += 4;
        c.put(at, str_x(16, 31, off::NZCV as u32));
        at += 4;
        c.put(at, ldr_x(16, 31, off::FP_FLAG as u32));
        at += 4;
        let cbnz_fp = at;
        at += 4;
        let b_skip = at;
        at += 4;
        let do_fp = at;
        at = emit_vec_base(&mut c, at, 16);
        at = emit_save_vecs(&mut c, at);
        let skip = at;
        c.words[cbnz_fp / 4] = cbnz(true, 16, do_fp as i64 - cbnz_fp as i64);
        c.words[b_skip / 4] = b(skip as i64 - b_skip as i64);
        c.put(at, add_imm(0, 31, 0)); // mov x0, sp (state pointer)
        at += 4;
        c.put(at, ldr_x(1, 31, off::SLOW_RESUME as u32));
        at += 4;
        // Switch to the helper stack below the vector save area: the Rust
        // helper must not run with SP on the CpuState. X29 is callee-saved,
        // so it carries the state pointer across the call.
        c.put(at, add_imm(29, 31, 0)); // mov x29, sp
        at += 4;
        c.put(at, movz(16, VEC_DELTA & 0xFFFF, 0));
        at += 4;
        c.put(at, movk(16, VEC_DELTA >> 16, 16));
        at += 4;
        c.put(at, sub_ext(31, 31, 16, 3, 0)); // sub sp, sp, x16
        at += 4;
        let bl_pc = at;
        c.put(at, bl(OFF_HELPER_TRAMP as i64 - bl_pc as i64));
        at += 4;
        c.put(at, add_imm(31, 29, 0)); // mov sp, x29 (back to the state)
        at += 4;
        let cbnz_at = at;
        at += 4;
        // fault path: resume = epilogue (an absolute address, since the
        // reload path below branches to it with `br x15`)
        let epi = region.exec() as u64 + OFF_EPILOGUE as u64;
        let mut mov = Vec::with_capacity(8);
        emit_mov64(&mut mov, 16, epi);
        for w in mov {
            c.put(at, w);
            at += 4;
        }
        c.put(at, str_x(16, 31, off::SLOW_RESUME as u32));
        at += 4;
        let b_reload_at = at;
        at += 4;
        let ok_at = at;
        c.put(at, str_x(0, 31, off::SLOW_RESUME as u32));
        at += 4;
        let reload_at = at;
        c.put(at, ldr_x(16, 31, off::NZCV as u32));
        at += 4;
        c.put(at, msr_nzcv(16));
        at += 4;
        c.put(at, ldr_x(16, 31, off::FP_FLAG as u32));
        at += 4;
        let cbnz_fp = at;
        at += 4;
        let b_skip = at;
        at += 4;
        let do_fp = at;
        at = emit_vec_base(&mut c, at, 16);
        at = emit_load_vecs(&mut c, at);
        let skip = at;
        c.words[cbnz_fp / 4] = cbnz(true, 16, do_fp as i64 - cbnz_fp as i64);
        c.words[b_skip / 4] = b(skip as i64 - b_skip as i64);
        at = emit_load_gprs(&mut c, at);
        c.put(at, ldr_x(15, 31, off::SLOW_RESUME as u32));
        at += 4;
        c.put(at, br(15));
        at += 4;
        c.words[cbnz_at / 4] = cbnz(true, 0, ok_at as i64 - cbnz_at as i64);
        c.words[b_reload_at / 4] = b(reload_at as i64 - b_reload_at as i64);
        debug_assert!(at <= OFF_BLOCKS);
    }

    // copy into the region through the writable alias
    region.begin_write();
    // SAFETY: the size check above guarantees `write()` is valid for at
    // least OFF_BLOCKS bytes, the region base is page aligned, and
    // `c.words` is exactly OFF_BLOCKS/4 words long, so every store is in
    // bounds.
    unsafe {
        let dst = region.write() as *mut u32;
        for (i, w) in c.words.iter().enumerate() {
            dst.add(i).write_unaligned(*w);
        }
    }
    region.end_write();
    vane_host::flush_icache(region.exec(), OFF_BLOCKS);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{jc_index, CpuState, EXIT_SYSCALL};

    fn region() -> JitRegion {
        vane_host::map_jit(1 << 20).expect("map_jit")
    }

    #[test]
    fn header_trampoline_round_trip() {
        let r = region();
        extern "C" fn dummy(_st: *mut CpuState, _desc: *const crate::slow::SiteDesc) -> u64 {
            0
        }
        emit_header(r, dummy as *const () as usize).unwrap();
        // A tiny hand-written block at OFF_BLOCKS: exit BRANCH to pc 0x1234.
        let mut v = vec![];
        emit_mov64(&mut v, 15, 0x1234);
        v.push(str_x(15, 31, off::PC as u32));
        v.push(movz(16, 1, 0));
        v.push(str_x(16, 31, off::REASON as u32));
        let b_at = OFF_BLOCKS + v.len() * 4;
        v.push(b(OFF_EPILOGUE as i64 - b_at as i64));
        r.begin_write();
        // SAFETY: the hand-written block goes at OFF_BLOCKS, well inside the
        // 1 MiB region, through its writable alias; `v` is far shorter than
        // the space left.
        unsafe {
            let base = (r.write() as *mut u32).add(OFF_BLOCKS / 4);
            for (i, w) in v.iter().enumerate() {
                base.add(i).write_unaligned(*w);
            }
        }
        r.end_write();
        vane_host::flush_icache(r.exec(), OFF_BLOCKS + 64);
        let mut ctx = crate::state::ThreadContext::new();
        {
            // SAFETY: single-threaded test; nothing else borrows `ctx`.
            let st = unsafe { ctx.state_mut() };
            st.x[3] = 0xAAAA;
            st.sp = 0xDEAD_BEEF;
            st.nzcv = 0x6000_0000;
            // SAFETY: the region starts with the trampoline whose ABI is
            // `extern "C" fn(*mut CpuState, u64) -> u64`.
            let enter: extern "C" fn(*mut CpuState, u64) -> u64 =
                unsafe { std::mem::transmute(r.exec().add(OFF_TRAMPOLINE)) };
            let reason = enter(st as *mut CpuState, r.exec() as u64 + OFF_BLOCKS as u64);
            assert_eq!(reason, 1);
            assert_eq!(st.pc, 0x1234);
            assert_eq!(st.x[3], 0xAAAA, "guest x3 survives the round trip");
            assert_eq!(st.nzcv, 0x6000_0000);
            assert_eq!(st.sp, 0xDEAD_BEEF);
        }
    }

    #[test]
    fn jump_cache_chains_branch_exit() {
        let r = region();
        extern "C" fn dummy(_st: *mut CpuState, _desc: *const crate::slow::SiteDesc) -> u64 {
            0
        }
        emit_header(r, dummy as *const () as usize).unwrap();
        let write = |off: usize, words: &[u32]| {
            r.begin_write();
            // SAFETY: every caller writes a short sequence at `OFF_BLOCKS`
            // or `OFF_BLOCKS + 0x100`, inside the 1 MiB region, through its
            // writable alias.
            unsafe {
                let base = (r.write() as *mut u32).add(off / 4);
                for (i, w) in words.iter().enumerate() {
                    base.add(i).write_unaligned(*w);
                }
            }
            r.end_write();
        };
        // Block A: exits BRANCH to pc 0x1234.
        let mut a = vec![];
        emit_mov64(&mut a, 15, 0x1234);
        a.push(movz(16, 1, 0));
        a.push(str_x(16, 31, off::REASON as u32));
        a.push(str_x(15, 31, off::PC as u32));
        let a_at = OFF_BLOCKS + a.len() * 4;
        a.push(b(OFF_EPILOGUE as i64 - a_at as i64));
        write(OFF_BLOCKS, &a);
        // Block B (the jump cache target): exits SYSCALL with pc 0x5678.
        let mut blk = vec![];
        emit_mov64(&mut blk, 15, 0x5678);
        blk.push(str_x(15, 31, off::PC as u32));
        blk.push(movz(16, 2, 0));
        blk.push(str_x(16, 31, off::REASON as u32));
        let b_at = OFF_BLOCKS + 0x100 + blk.len() * 4;
        blk.push(b(OFF_EPILOGUE as i64 - b_at as i64));
        write(OFF_BLOCKS + 0x100, &blk);
        vane_host::flush_icache(r.exec(), OFF_BLOCKS + 0x200);
        let mut ctx = crate::state::ThreadContext::new();
        let jc = ctx.jc();
        {
            // SAFETY: single-threaded test; nothing else borrows `ctx`.
            let st = unsafe { ctx.state_mut() };
            st.x[3] = 0xAAAA;
            let slot = jc_index(0x1234);
            // SAFETY: `slot < JC_ENTRIES`, so this is inside the jump cache
            // and 16-byte aligned.
            unsafe {
                let e = jc.add(slot * crate::state::JC_ENTRY) as *mut u64;
                e.write_unaligned(0x1234 | (st.jc_gen << 48));
                e.add(1)
                    .write_unaligned(r.exec() as u64 + (OFF_BLOCKS + 0x100) as u64);
            }
            // SAFETY: the region starts with the trampoline whose ABI is
            // `extern "C" fn(*mut CpuState, u64) -> u64`.
            let enter: extern "C" fn(*mut CpuState, u64) -> u64 =
                unsafe { std::mem::transmute(r.exec().add(OFF_TRAMPOLINE)) };
            let reason = enter(st as *mut CpuState, r.exec() as u64 + OFF_BLOCKS as u64);
            // Block A's branch exit was served by the jump cache: the
            // dispatcher never saw it, and block B returned SYSCALL itself.
            assert_eq!(reason, EXIT_SYSCALL);
            assert_eq!(st.pc, 0x5678);
            assert_eq!(st.x[3], 0xAAAA);
            assert_eq!(st.stats_chain, 1);
        }
    }
}
