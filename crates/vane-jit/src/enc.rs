// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instruction encoders for the handful of arm64 instructions the JIT emits.
//! Every function returns one little-endian instruction word; the test at the
//! bottom pins them to the output of GNU as.

// ---------------------------------------------------------------- moves

pub fn movz(rd: u32, imm16: u32, shift: u32) -> u32 {
    0xD280_0000 | ((shift / 16) << 21) | ((imm16 & 0xFFFF) << 5) | rd
}

pub fn movk(rd: u32, imm16: u32, shift: u32) -> u32 {
    0xF280_0000 | ((shift / 16) << 21) | ((imm16 & 0xFFFF) << 5) | rd
}

/// Append the shortest MOVZ/MOVK sequence that loads `val` into `rd`.
pub fn emit_mov64(out: &mut Vec<u32>, rd: u32, val: u64) {
    let mut started = false;
    for i in 0..4u32 {
        let c = ((val >> (i * 16)) & 0xFFFF) as u32;
        if c != 0 {
            if !started {
                out.push(movz(rd, c, i * 16));
                started = true;
            } else {
                out.push(movk(rd, c, i * 16));
            }
        }
    }
    if !started {
        out.push(movz(rd, 0, 0));
    }
}

// ---------------------------------------------------------------- arithmetic

pub fn add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    debug_assert!(imm12 <= 0xFFF);
    0x9100_0000 | (imm12 << 10) | (rn << 5) | rd
}

pub fn sub_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    debug_assert!(imm12 <= 0xFFF);
    0xD100_0000 | (imm12 << 10) | (rn << 5) | rd
}

/// `add rd, rn, #imm12, lsl #12`.
pub fn add_imm_sh(rd: u32, rn: u32, imm12: u32) -> u32 {
    debug_assert!(imm12 <= 0xFFF);
    0x9140_0000 | (imm12 << 10) | (rn << 5) | rd
}

/// `sub rd, rn, #imm12, lsl #12`.
pub fn sub_imm_sh(rd: u32, rn: u32, imm12: u32) -> u32 {
    debug_assert!(imm12 <= 0xFFF);
    0xD140_0000 | (imm12 << 10) | (rn << 5) | rd
}

/// `add rd, rn, rm, <shift> #amount`; shift_type: 0 LSL, 1 LSR, 2 ASR, 3 ROR.
pub fn add_reg(rd: u32, rn: u32, rm: u32, shift_type: u32, amount: u32) -> u32 {
    0x8B00_0000 | (shift_type << 22) | (rm << 16) | ((amount & 63) << 10) | (rn << 5) | rd
}

pub fn sub_shift(rd: u32, rn: u32, rm: u32, shift_type: u32, amount: u32) -> u32 {
    0xCB00_0000 | (shift_type << 22) | (rm << 16) | ((amount & 63) << 10) | (rn << 5) | rd
}

/// `eor rd, rn, rm, <shift> #amount`; shift_type: 0 LSL, 1 LSR, 2 ASR, 3 ROR.
pub fn eor_shift(rd: u32, rn: u32, rm: u32, shift_type: u32, amount: u32) -> u32 {
    0xCA00_0000 | (shift_type << 22) | (rm << 16) | ((amount & 63) << 10) | (rn << 5) | rd
}

/// `adds rd, rn, rm` (shifted, LSL #0). `subs xzr, rn, rm` is `cmp`.
pub fn subs_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xEB00_0000 | (rm << 16) | (rn << 5) | rd
}

pub fn cmp(rn: u32, rm: u32) -> u32 {
    subs_reg(31, rn, rm)
}

/// `subs xzr, rn, #imm12` = `cmp rn, #imm12`.
pub fn cmp_imm(rn: u32, imm12: u32) -> u32 {
    debug_assert!(imm12 <= 0xFFF);
    0xF100_0000 | (imm12 << 10) | (rn << 5) | 31
}

/// `orr rd, rn, rm` (shifted, LSL #0).
pub fn orr_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xAA00_0000 | (rm << 16) | (rn << 5) | rd
}

/// `lsl rd, rn, #shift` for `shift` in 0..=63.
pub fn lsl_imm(rd: u32, rn: u32, shift: u32) -> u32 {
    debug_assert!(shift < 64);
    let immr = (64 - shift) & 63;
    let imms = 63 - shift;
    0xD340_0000 | (immr << 16) | (imms << 10) | (rn << 5) | rd
}

/// `add rd, rn, rm, <extend> #shift`: option 0b010 UXTW, 0b011 LSL, 0b110 SXTW, 0b111 SXTX.
pub fn add_ext(rd: u32, rn: u32, rm: u32, option: u32, shift: u32) -> u32 {
    0x8B20_0000 | (rm << 16) | ((option & 7) << 13) | ((shift & 7) << 10) | (rn << 5) | rd
}

/// `sub rd, rn, rm, <extend> #shift` (extended register; rn may be SP).
pub fn sub_ext(rd: u32, rn: u32, rm: u32, option: u32, shift: u32) -> u32 {
    0xCB20_0000 | (rm << 16) | ((option & 7) << 13) | ((shift & 7) << 10) | (rn << 5) | rd
}

/// `ubfx rd, rn, #lsb, #width`.
pub fn ubfx(rd: u32, rn: u32, lsb: u32, width: u32) -> u32 {
    debug_assert!(lsb + width <= 64 && width >= 1);
    0xD340_0000 | (1 << 22) | ((lsb & 63) << 16) | (((lsb + width - 1) & 63) << 10) | (rn << 5) | rd
}

/// `and rd, rn, #~0xfff` (clear the page offset).
pub fn and_page(rd: u32, rn: u32) -> u32 {
    0x9274_CC00 | (rn << 5) | rd
}

/// `orr rd, xzr, rm` = `mov rd, rm`.
pub fn mov_reg(rd: u32, rm: u32) -> u32 {
    0xAA00_03E0 | (rm << 16) | rd
}

// ---------------------------------------------------------------- branches

pub fn b(off_bytes: i64) -> u32 {
    debug_assert!(off_bytes % 4 == 0 && (-(1 << 27)..(1 << 27)).contains(&off_bytes));
    0x1400_0000 | (((off_bytes >> 2) as u32) & 0x03FF_FFFF)
}

pub fn bl(off_bytes: i64) -> u32 {
    debug_assert!(off_bytes % 4 == 0);
    0x9400_0000 | (((off_bytes >> 2) as u32) & 0x03FF_FFFF)
}

/// `b.<cond> label`; cond is the A64 condition code (0 eq, 1 ne, ...).
pub fn bcond(cond: u32, off_bytes: i64) -> u32 {
    debug_assert!(off_bytes % 4 == 0);
    0x5400_0000 | ((((off_bytes >> 2) as u32) & 0x7FFFF) << 5) | (cond & 15)
}

pub fn cbz(is64: bool, rt: u32, off_bytes: i64) -> u32 {
    (if is64 { 0xB400_0000 } else { 0x3400_0000 })
        | ((((off_bytes >> 2) as u32) & 0x7FFFF) << 5)
        | rt
}

pub fn cbnz(is64: bool, rt: u32, off_bytes: i64) -> u32 {
    cbz(is64, rt, off_bytes) | 0x0100_0000
}

pub fn tbz(rt: u32, bit: u32, off_bytes: i64) -> u32 {
    0x3600_0000
        | (((bit >> 5) & 1) << 31)
        | ((bit & 31) << 19)
        | ((((off_bytes >> 2) as u32) & 0x3FFF) << 5)
        | rt
}

pub fn tbnz(rt: u32, bit: u32, off_bytes: i64) -> u32 {
    tbz(rt, bit, off_bytes) | 0x0100_0000
}

pub fn br(rn: u32) -> u32 {
    0xD61F_0000 | (rn << 5)
}

pub fn blr(rn: u32) -> u32 {
    0xD63F_0000 | (rn << 5)
}

pub fn ret(rn: u32) -> u32 {
    0xD65F_0000 | (rn << 5)
}

pub fn nop() -> u32 {
    0xD503_201F
}

pub fn brk() -> u32 {
    0xD420_0000
}

/// `adrp rd, page_delta` where page_delta is the byte distance to the target
/// page (a multiple of 4096, within ±4 GiB).
pub fn adrp(rd: u32, page_delta: i64) -> u32 {
    debug_assert!(page_delta % 4096 == 0);
    let imm = page_delta >> 12;
    let immlo = (imm & 3) as u32;
    let immhi = ((imm >> 2) & 0x7FFFF) as u32;
    0x9000_0000 | (immlo << 29) | (immhi << 5) | rd
}

/// `ldr xt, [pc, #off]` (64-bit literal load).
pub fn ldr_lit_x(rt: u32, off_bytes: i64) -> u32 {
    0x5800_0000 | ((((off_bytes >> 2) as u32) & 0x7FFFF) << 5) | rt
}

pub fn mrs_nzcv(rt: u32) -> u32 {
    0xD53B_4200 | rt
}

pub fn msr_nzcv(rt: u32) -> u32 {
    0xD51B_4200 | rt
}

// ---------------------------------------------------------------- loads & stores

/// Load/store register, unsigned offset: `ldr wt, [xn, #off]`. `opc` is the
/// A64 opc field (0 store, 1 load, 2 signed load; for V=1 0 store, 1 load,
/// 2/3 Q store/load). `byte_off` must be a multiple of the access size.
pub fn ldst_uoff(sz: u32, opc: u32, v: u32, rt: u32, rn: u32, byte_off: u32) -> u32 {
    debug_assert!(sz <= 3 && opc <= 3);
    // SIMD Q forms (v=1, opc 2/3) scale the immediate by 16, not by 1<<sz.
    let unit = if v == 1 && opc >= 2 { 4 } else { sz };
    debug_assert!(byte_off % (1 << unit) == 0);
    (sz << 30)
        | (v << 26)
        | (opc << 22)
        | 0x3900_0000
        | (((byte_off >> unit) & 0xFFF) << 10)
        | (rn << 5)
        | rt
}

/// Load/store register, register offset with X index and LSL #0:
/// `ldr wt, [xn, xm]`.
pub fn ldst_reg(sz: u32, opc: u32, v: u32, rt: u32, rn: u32, rm: u32) -> u32 {
    (sz << 30) | (v << 26) | (opc << 22) | 0x3820_6800 | (rm << 16) | (rn << 5) | rt
}

/// `stp xt, xt2, [xn, #off]` (signed offset form, off multiple of 8).
pub fn stp_x(rt: u32, rt2: u32, rn: u32, off: i32) -> u32 {
    debug_assert!(off % 8 == 0 && (-512..=504).contains(&off));
    0xA900_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
}

pub fn ldp_x(rt: u32, rt2: u32, rn: u32, off: i32) -> u32 {
    debug_assert!(off % 8 == 0 && (-512..=504).contains(&off));
    0xA940_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
}

/// `stp dt, dt2, [xn, #off]` (SIMD D pair, signed offset form).
pub fn stp_d(rt: u32, rt2: u32, rn: u32, off: i32) -> u32 {
    debug_assert!(off % 8 == 0 && (-512..=504).contains(&off));
    0x6D00_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
}

pub fn ldp_d(rt: u32, rt2: u32, rn: u32, off: i32) -> u32 {
    debug_assert!(off % 8 == 0 && (-512..=504).contains(&off));
    0x6D40_0000 | ((((off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
}

/// `stp qt, qt2, [xn], #bytes` (SIMD Q pair, post-index).
pub fn stp_q_post(rt: u32, rt2: u32, rn: u32, bytes: u32) -> u32 {
    debug_assert!(bytes % 16 == 0 && bytes <= 1024);
    0xAC80_0000 | (((bytes / 16) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
}

pub fn ldp_q_post(rt: u32, rt2: u32, rn: u32, bytes: u32) -> u32 {
    debug_assert!(bytes % 16 == 0 && bytes <= 1024);
    0xACC0_0000 | (((bytes / 16) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
}

/// `ldr xt, [xn, #off]` / `str xt, [xn, #off]` shortcuts.
pub fn ldr_x(rt: u32, rn: u32, off: u32) -> u32 {
    ldst_uoff(3, 1, 0, rt, rn, off)
}

pub fn str_x(rt: u32, rn: u32, off: u32) -> u32 {
    ldst_uoff(3, 0, 0, rt, rn, off)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_gnu_as() {
        // (word, expected) pairs taken from `as`/`objdump` output.
        let cases: Vec<(u32, u32)> = vec![
            (movz(0, 0x1234, 0), 0xd2824680),
            (movk(0, 0x5678, 16), 0xf2aacf00),
            (movk(0, 0x9abc, 32), 0xf2d35780),
            (movk(0, 0xdef0, 48), 0xf2fbde00),
            (add_imm(0, 1, 0x100), 0x91040020),
            (sub_imm(0, 1, 8), 0xd1002020),
            (add_imm(31, 31, 16), 0x910043ff),
            (sub_imm(31, 31, 32), 0xd10083ff),
            (add_imm(0, 31, 8), 0x910023e0),
            (add_imm(31, 1, 0), 0x9100003f), // mov sp, x1
            (add_reg(0, 1, 2, 0, 0), 0x8b020020),
            (add_reg(0, 1, 2, 0, 3), 0x8b020c20),
            (sub_shift(0, 1, 2, 1, 2), 0xcb420820),
            (sub_ext(15, 31, 15, 3, 4), 0xcb2f73ef),
            (sub_ext(16, 31, 16, 3, 0), 0xcb3063f0),
            (add_ext(0, 1, 2, 2, 2), 0x8b224820),
            (add_ext(0, 1, 2, 6, 0), 0x8b22c020),
            (add_ext(0, 31, 1, 3, 0), 0x8b2163e0),
            (ubfx(15, 1, 12, 11), 0xd34c582f),
            (ubfx(15, 1, 12, 12), 0xd34c5c2f),
            (and_page(15, 1), 0x9274cc2f),
            (cmp(16, 15), 0xeb0f021f),
            (b(0), 0x14000000),
            (bl(0), 0x94000000),
            (bcond(1, 8), 0x54000041),
            (cbz(true, 0, 0), 0xb4000000),
            (cbnz(false, 1, 0), 0x35000001),
            (tbz(0, 3, 0), 0x36180000),
            (tbnz(1, 40, 0), 0xb7400001),
            (br(0), 0xd61f0000),
            (blr(1), 0xd63f0020),
            (ret(30), 0xd65f03c0),
            (nop(), 0xd503201f),
            (mrs_nzcv(0), 0xd53b4200),
            (msr_nzcv(0), 0xd51b4200),
            (ldr_x(0, 1, 0), 0xf9400020),
            (ldst_uoff(2, 1, 0, 0, 1, 8), 0xb9400820),
            (ldr_x(0, 1, 32760), 0xf97ffc20),
            (ldst_reg(3, 1, 0, 0, 1, 2), 0xf8626820),
            (ldst_reg(2, 1, 0, 0, 1, 2), 0xb8626820),
            (ldst_reg(2, 0, 0, 0, 1, 2), 0xb8226820),
            (ldst_reg(0, 2, 1, 0, 1, 2), 0x3ca26820), // str q0, [x1, x2]
            (ldst_uoff(0, 2, 1, 0, 1, 0), 0x3d800020), // str q0, [x1]
            (ldst_uoff(0, 3, 1, 0, 1, 16), 0x3dc00420), // ldr q0, [x1, #16]
            (ldst_uoff(0, 1, 1, 0, 1, 0), 0x3d400020), // ldr b0, [x1]
            (ldst_uoff(1, 1, 1, 0, 1, 0), 0x7d400020), // ldr h0, [x1]
            (ldst_uoff(2, 1, 1, 0, 1, 0), 0xbd400020), // ldr s0, [x1]
            (ldst_uoff(3, 1, 1, 0, 1, 0), 0xfd400020), // ldr d0, [x1]
            (ldst_uoff(2, 0, 1, 0, 1, 4), 0xbd000420), // str s0, [x1, #4]
            (stp_x(0, 1, 31, 16), 0xa90107e0),
            (ldp_x(29, 30, 31, 16), 0xa9417bfd), // offset form
            (stp_d(8, 9, 31, 96), 0x6d0627e8),
            (ldp_d(14, 15, 31, 144), 0x6d493fee),
            (add_imm_sh(0, 1, 0x100), 0x91440020),
            (sub_imm(31, 31, 160), 0xd10283ff),
            (ldst_uoff(3, 0, 0, 31, 31, 0x118), 0xf9008fff),
            (stp_q_post(0, 1, 16, 32), 0xac810600),
            (ldp_q_post(0, 1, 16, 32), 0xacc10600),
        ];
        for (got, want) in cases {
            assert_eq!(
                got, want,
                "encoding mismatch: got {:08x}, want {:08x}",
                got, want
            );
        }
    }

    #[test]
    fn mov64_sequences() {
        let mut v = vec![];
        emit_mov64(&mut v, 15, 0x1234);
        assert_eq!(v, vec![movz(15, 0x1234, 0)]);
        let mut v = vec![];
        emit_mov64(&mut v, 15, 0x0000_0001_2345_6789);
        assert_eq!(
            v,
            vec![movz(15, 0x6789, 0), movk(15, 0x2345, 16), movk(15, 1, 32)]
        );
        let mut v = vec![];
        emit_mov64(&mut v, 15, 0);
        assert_eq!(v, vec![movz(15, 0, 0)]);
    }
}
