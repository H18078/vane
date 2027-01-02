// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The instruction classifier. It does not model every instruction: it
//! decides what the translator must do with a word — copy it, rewrite a
//! register or two, translate a memory access, end the block — and which
//! general-purpose registers an instruction names.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// Bit position of the 5-bit register field in the instruction word.
    pub shift: u8,
    /// Whether register number 31 in this field means SP (otherwise XZR).
    pub sp: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimpleFields {
    fields: [Field; 4],
    n: u8,
}

impl SimpleFields {
    pub const NONE: SimpleFields = SimpleFields {
        fields: [Field {
            shift: 0,
            sp: false,
        }; 4],
        n: 0,
    };

    pub fn of(list: &[Field]) -> SimpleFields {
        let mut s = SimpleFields::NONE;
        s.n = list.len() as u8;
        for (i, f) in list.iter().enumerate() {
            s.fields[i] = *f;
        }
        s
    }

    pub fn iter(&self) -> impl Iterator<Item = Field> + '_ {
        self.fields[..self.n as usize].iter().copied()
    }
}

const RD: Field = Field {
    shift: 0,
    sp: false,
};
const RN: Field = Field {
    shift: 5,
    sp: false,
};
const RM: Field = Field {
    shift: 16,
    sp: false,
};
const RA: Field = Field {
    shift: 10,
    sp: false,
};
const RN_SP: Field = Field { shift: 5, sp: true };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysReg {
    TpidrEl0,
    TpidrroEl0,
    Nzcv,
    Fpcr,
    Fpsr,
    CtrEl0,
    DczidEl0,
    Cntvct,
    Cntfrq,
    Rndr,
    Rndrrs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BRegKind {
    Br,
    Blr,
    Ret,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Load,
    Store,
    /// Reads and writes (atomics, CAS, LDADD, SWP).
    Atomic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AMode {
    Base,
    Off(i64),
    Pre(i64),
    Post(i64),
    Reg { rm: u8, option: u8, shift: u8 },
    Literal(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MKind {
    /// One register (integer or FP/SIMD, 1..=16 bytes), emitted through the
    /// encoder.
    Single {
        rt: u8,
        v: bool,
        bytes: u8,
        signed: bool,
        /// LDRSB/LDRSH with a W destination: sign-extend to 32 bits only.
        dest32: bool,
    },
    /// Emitted as the guest's own instruction with the base register swapped
    /// for the host address: pairs, exclusives, atomics, structured SIMD.
    Raw {
        rt: u8,
        rt2: u8,
        bytes: u8,
        pair: bool,
        signed: bool,
        v: bool,
        regs: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemInfo {
    pub access: Access,
    pub kind: MKind,
    pub mode: AMode,
    pub rn: u8,
    /// The instruction word with its addressing fields cleared and Rn zero,
    /// ready to have the host-address scratch register ORed into it.
    pub raw: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Simple(SimpleFields),
    Adr {
        imm: i64,
        rd: u8,
    },
    Adrp {
        imm: i64,
        rd: u8,
    },
    BImm {
        off: i64,
        link: bool,
    },
    BCond {
        off: i64,
        cond: u8,
    },
    Cbz {
        off: i64,
        rt: u8,
        is64: bool,
        nonzero: bool,
    },
    Tbz {
        off: i64,
        rt: u8,
        bit: u8,
        nonzero: bool,
    },
    BReg {
        kind: BRegKind,
        rn: u8,
    },
    Svc,
    Brk,
    Nop,
    Mem(MemInfo),
    Mrs {
        reg: SysReg,
        rt: u8,
    },
    Msr {
        reg: SysReg,
        rt: u8,
    },
    IcIvau {
        rt: u8,
    },
    /// The dispatcher emulates this one instruction.
    Emulate,
    Unsupported,
}

fn sign_ext(v: u32, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((v as i64) << shift) >> shift
}

/// Replace the Rn field (bits 9:5) of a load/store word.
pub fn set_rn(w: u32, rn: u32) -> u32 {
    (w & !(0x1F << 5)) | ((rn & 31) << 5)
}

pub fn decode(w: u32) -> Kind {
    // Loads and stores: bits 27 and 25 are 1 and 0.
    if w & 0x0A00_0000 == 0x0800_0000 {
        return decode_ldst(w);
    }
    // Data processing -- SIMD and FP: bits 27:25 = 111.
    if w & 0x0E00_0000 == 0x0E00_0000 {
        return decode_simd_fp(w);
    }
    // Data processing -- register: bits 27:25 = 101.
    if w & 0x0E00_0000 == 0x0A00_0000 {
        return decode_dp_reg(w);
    }
    match (w >> 26) & 7 {
        4 => decode_dp_imm(w),
        5 => decode_branch_sys(w),
        _ => Kind::Unsupported,
    }
}

fn simple(list: &[Field]) -> Kind {
    Kind::Simple(SimpleFields::of(list))
}

// ---------------------------------------------------------------- DP immediate

fn decode_dp_imm(w: u32) -> Kind {
    match w & 0x1F80_0000 {
        // ADR / ADRP: bits 28:24 are 10000 and bit 23 is already part of
        // immhi, so match only the five fixed bits.
        _ if w & 0x1F00_0000 == 0x1000_0000 => {
            // ADR / ADRP
            let immlo = ((w >> 29) & 3) as i64;
            let immhi = ((w >> 5) & 0x7FFFF) as i64;
            let imm = sign_ext(((immhi << 2) | immlo) as u32, 21);
            let rd = (w & 31) as u8;
            if (w >> 31) & 1 == 0 {
                Kind::Adr { imm, rd }
            } else {
                Kind::Adrp { imm: imm << 12, rd }
            }
        }
        0x1100_0000 => {
            // ADD/SUB (immediate): S at bit 29; rd=31 is SP unless S.
            let s = (w >> 29) & 1;
            simple(&[
                Field {
                    shift: 0,
                    sp: s == 0,
                },
                RN_SP,
            ])
        }
        // Logical (immediate): AND/ORR/EOR/ANDS. Rd=31 is SP for the
        // non-flag-setting forms and XZR for ANDS; Rn=31 is always XZR.
        0x1200_0000 => {
            let opc = (w >> 29) & 3;
            simple(&[
                Field {
                    shift: 0,
                    sp: opc != 3,
                },
                RN,
            ])
        }
        0x1280_0000 => simple(&[RD]),         // Move wide (immediate)
        0x1300_0000 => simple(&[RD, RN]),     // Bitfield
        0x1380_0000 => simple(&[RD, RN, RM]), // Extract
        _ => Kind::Unsupported,
    }
}

// ---------------------------------------------------------------- DP register

fn decode_dp_reg(w: u32) -> Kind {
    match w & 0x1F00_0000 {
        0x0A00_0000 => simple(&[RD, RN, RM]), // AND/BIC/ORR/ORN/EOR/EON/ANDS/BICS (shifted)
        0x0B00_0000 => {
            if (w >> 21) & 1 == 0 {
                simple(&[RD, RN, RM]) // ADD/ADDS/SUB/SUBS (shifted register)
            } else {
                // ADD/ADDS/SUB/SUBS (extended register): SP allowed in rn, and rd unless S.
                let s = (w >> 29) & 1;
                simple(&[
                    Field {
                        shift: 0,
                        sp: s == 0,
                    },
                    RN_SP,
                    RM,
                ])
            }
        }
        0x1B00_0000 => simple(&[RD, RN, RM, RA]), // MADD/MSUB/SMADDL/SMSUBL/SMULH/UMULH
        _ => {
            // The 0x1A000000 family shares its top byte across several groups.
            if w & 0x1F00_0000 != 0x1A00_0000 {
                return Kind::Unsupported;
            }
            if w & 0x1FE0_FC00 == 0x1A00_0000 {
                return simple(&[RD, RN, RM]); // ADC/SBC/ADCS/SBCS
            }
            if w & 0x5FE0_0000 == 0x5AC0_0000 {
                return simple(&[RD, RN]); // RBIT/REV16/REV32/REV/CLZ/CLS
            }
            if w & 0x5FE0_0000 == 0x1AC0_0000 {
                return simple(&[RD, RN, RM]); // UDIV/SDIV/LSLV/LSRV/ASRV/RORV/CRC32*
            }
            if w & 0x1FE0_0000 == 0x1A80_0000 {
                return simple(&[RD, RN, RM]); // CSEL/CSINC/CSINV/CSNEG
            }
            if w & 0x1FE0_0400 == 0x1A40_0000 {
                // CCMP/CCMN: bit 11 selects immediate vs register.
                if (w >> 11) & 1 == 1 {
                    return simple(&[RN]);
                } else {
                    return simple(&[RN, RM]);
                }
            }
            Kind::Unsupported
        }
    }
}

// ---------------------------------------------------------------- SIMD & FP

fn decode_simd_fp(w: u32) -> Kind {
    // Transfers between GPRs and FP/SIMD registers carry one GPR field.
    if w & 0x7F3F_FC00 == 0x1E26_0000 {
        return simple(&[RD]); // FMOV Wd/Xd, Sn/Dn/Hn
    }
    if w & 0x7F3F_FC00 == 0x1E27_0000 {
        return simple(&[RN]); // FMOV Sd/Dd/Hd, Wn/Xn
    }
    if w & 0x7F3F_FC00 == 0x1E38_0000 {
        return simple(&[RD]); // FCVT[ASMNPZ][SU] Wd/Xd, Sn/Dn
    }
    if w & 0x7F3F_FC00 == 0x1E2E_0000 {
        return simple(&[RD]); // FMOV Xd, Vn.D[1]
    }
    if w & 0x7F3F_FC00 == 0x1E2F_0000 {
        return simple(&[RN]); // FMOV Vd.D[1], Xn
    }
    if w & 0x7F3F_FC00 == 0x1E22_0000 {
        return simple(&[RN]); // SCVTF/UCVTF Sd/Dd, Wn/Xn
    }
    if w & 0xBFE0_FC00 == 0x0E00_0C00 {
        return simple(&[RN]); // DUP Vd, Wn/Xn
    }
    if w & 0xBFE0_FC00 == 0x0E00_3C00 {
        return simple(&[RD]); // UMOV Wd/Xd, Vn.<T>[i]
    }
    if w & 0xBFE0_FC00 == 0x0E00_2C00 {
        return simple(&[RD]); // SMOV Wd/Xd, Vn.<T>[i]
    }
    if w & 0xBFE0_FC00 == 0x0E00_1C00 {
        return simple(&[RN]); // INS Vd.<T>[i], Wn/Xn
    }
    // Everything else in this group is pure vector/FP arithmetic: no GPRs.
    simple(&[])
}

// ---------------------------------------------------------------- branches & system

fn decode_branch_sys(w: u32) -> Kind {
    // B / BL
    if w & 0x7C00_0000 == 0x1400_0000 {
        return Kind::BImm {
            off: sign_ext((w & 0x03FF_FFFF) << 2, 28),
            link: (w >> 31) & 1 == 1,
        };
    }
    // CBZ / CBNZ
    if w & 0x7E00_0000 == 0x3400_0000 {
        return Kind::Cbz {
            off: sign_ext(((w >> 5) & 0x7FFFF) << 2, 21),
            rt: (w & 31) as u8,
            is64: (w >> 31) & 1 == 1,
            nonzero: (w >> 24) & 1 == 1,
        };
    }
    // TBZ / TBNZ
    if w & 0x7E00_0000 == 0x3600_0000 {
        return Kind::Tbz {
            off: sign_ext(((w >> 5) & 0x3FFF) << 2, 16),
            rt: (w & 31) as u8,
            bit: ((((w >> 31) & 1) << 5) | ((w >> 19) & 31)) as u8,
            nonzero: (w >> 24) & 1 == 1,
        };
    }
    // B.cond
    if w & 0xFF00_0010 == 0x5400_0000 {
        return Kind::BCond {
            off: sign_ext(((w >> 5) & 0x7FFFF) << 2, 21),
            cond: (w & 15) as u8,
        };
    }
    // Exception generation: SVC, BRK, others.
    if w & 0xFF00_0000 == 0xD400_0000 {
        if w & 0xFFE0_001F == 0xD400_0001 {
            return Kind::Svc;
        }
        if w & 0xFFE0_001F == 0xD420_0000 {
            return Kind::Brk;
        }
        return Kind::Unsupported;
    }
    // Unconditional branch (register): BR, BLR, RET.
    if w & 0xFE00_0000 == 0xD600_0000 {
        let opc = (w >> 21) & 0xF;
        let rn = ((w >> 5) & 31) as u8;
        return match opc {
            0 => Kind::BReg {
                kind: BRegKind::Br,
                rn,
            },
            1 => Kind::BReg {
                kind: BRegKind::Blr,
                rn,
            },
            2 => Kind::BReg {
                kind: BRegKind::Ret,
                rn,
            },
            _ => Kind::Unsupported,
        };
    }
    // System instructions: hints, barriers, MSR immediate, SYS, MRS/MSR.
    if w & 0xFFC0_0000 == 0xD500_0000 {
        return decode_sys(w);
    }
    Kind::Unsupported
}

fn decode_sys(w: u32) -> Kind {
    // Hints (NOP, YIELD, WFE, WFI, SEV, PAC*, BTI, ...): N in bits 11:5.
    if w & 0xFFFF_F81F == 0xD503_201F {
        let n = (w >> 5) & 0x7F;
        return if n == 2 || n == 3 {
            Kind::Nop
        } else {
            simple(&[])
        };
    }
    // Barriers: CLREX, DSB, DMB, ISB, SB.
    if w & 0xFFFF_F01F == 0xD503_301F {
        return simple(&[]);
    }
    // MSR (immediate) PSTATE: DAIFSet/DAIFClr are no-ops here, the rest is
    // not available at EL0 anyway.
    if w & 0xFFFF_F01F == 0xD503_401F {
        return Kind::Nop;
    }
    let l = (w >> 21) & 1;
    let op0 = (w >> 19) & 3;
    let op1 = (w >> 16) & 7;
    let crn = (w >> 12) & 15;
    let crm = (w >> 8) & 15;
    let op2 = (w >> 5) & 7;
    let rt = (w & 31) as u8;

    if op0 == 1 {
        // SYS / SYSL: cache maintenance and address translation.
        if l == 0 {
            if (op1, crn, crm, op2) == (3, 7, 5, 1) {
                return Kind::IcIvau { rt };
            }
            if (op1, crn, crm, op2) == (3, 7, 11, 1) {
                return Kind::Nop; // dc cvau: code invalidation is vane's own
            }
            if crn == 7 && op1 == 3 {
                return Kind::Nop; // other dc cv* hints for the cache
            }
            return Kind::Unsupported;
        }
        return Kind::Unsupported;
    }
    if op0 == 0 {
        // Should have been caught by the hint/barrier/MSR-immediate masks.
        return Kind::Unsupported;
    }

    // MRS / MSR (register): op0 is 2 or 3.
    let key = (op0, op1, crn, crm, op2);
    let mrs = l == 1;
    let reg = match key {
        (3, 3, 13, 0, 2) => SysReg::TpidrEl0,
        (3, 3, 13, 0, 3) => SysReg::TpidrroEl0,
        (3, 3, 4, 2, 0) => SysReg::Nzcv,
        (3, 3, 4, 4, 0) => SysReg::Fpcr,
        (3, 3, 4, 4, 1) => SysReg::Fpsr,
        (3, 3, 0, 0, 1) => SysReg::CtrEl0,
        (3, 3, 0, 0, 7) => SysReg::DczidEl0,
        (3, 3, 14, 0, 2) => SysReg::Cntvct,
        (3, 3, 14, 0, 0) => SysReg::Cntfrq,
        (3, 3, 2, 4, 0) => SysReg::Rndr,
        (3, 3, 2, 4, 1) => SysReg::Rndrrs,
        _ => {
            // An unknown system register: let the dispatcher report a good
            // message (it can decode the word) or emulate a known one.
            return if mrs {
                Kind::Emulate
            } else {
                Kind::Unsupported
            };
        }
    };
    match reg {
        SysReg::TpidrEl0 => {
            if mrs {
                Kind::Mrs { reg, rt }
            } else {
                Kind::Msr { reg, rt }
            }
        }
        SysReg::TpidrroEl0
        | SysReg::CtrEl0
        | SysReg::DczidEl0
        | SysReg::Cntvct
        | SysReg::Cntfrq => {
            if mrs {
                Kind::Mrs { reg, rt }
            } else {
                Kind::Unsupported
            }
        }
        SysReg::Nzcv | SysReg::Fpcr | SysReg::Fpsr | SysReg::Rndr | SysReg::Rndrrs => {
            // Host registers with the guest's own values: copy verbatim.
            simple(&[RD])
        }
    }
}

// ---------------------------------------------------------------- loads & stores

fn decode_ldst(w: u32) -> Kind {
    let b29_24 = (w >> 24) & 0x3F;
    // Load register (literal), including PRFM literal.
    if w & 0x3B00_0000 == 0x1800_0000 {
        let opc = (w >> 30) & 3;
        let v = (w >> 26) & 1;
        let off = sign_ext(((w >> 5) & 0x7FFFF) << 2, 21);
        let rt = (w & 31) as u8;
        if v == 0 && opc == 3 {
            return Kind::Nop; // PRFM (literal)
        }
        let (bytes, signed, vflag) = if v == 0 {
            match opc {
                0 => (4u8, false, false),
                1 => (8, false, false),
                2 => (4, true, false), // LDRSW
                _ => return Kind::Unsupported,
            }
        } else {
            match opc {
                0 => (4u8, false, true), // LDR S
                1 => (8, false, true),   // LDR D
                2 => (16, false, true),  // LDR Q
                _ => return Kind::Unsupported,
            }
        };
        return Kind::Mem(MemInfo {
            access: Access::Load,
            kind: MKind::Single {
                rt,
                v: vflag,
                bytes,
                signed,
                dest32: false,
            },
            mode: AMode::Literal(off),
            rn: 31,
            raw: 0,
        });
    }
    // Load/store exclusive, CAS family: bits 29:24 = 001000.
    if b29_24 == 0x08 {
        return decode_exclusive(w);
    }
    // LSE atomics: bits 29:24 = 111000, bit 21 = 1, bits 11:10 = 00.
    if b29_24 == 0x38 && (w >> 21) & 1 == 1 && (w >> 10) & 3 == 0 {
        let size = (w >> 30) & 3;
        let rt = (w & 31) as u8;
        return Kind::Mem(MemInfo {
            access: Access::Atomic,
            kind: MKind::Raw {
                rt,
                rt2: 31,
                bytes: 1u8 << size,
                pair: false,
                signed: false,
                v: false,
                regs: 1,
            },
            mode: AMode::Base,
            rn: ((w >> 5) & 31) as u8,
            raw: w & !(0x1F << 5),
        });
    }
    // Load/store pair: bits 29:27 = 101 and bit 25 = 0 with V in bit 26.
    if w & 0x3A00_0000 == 0x2800_0000 {
        return decode_pair(w);
    }
    // SIMD load/store multiple structures (LD1/ST1 ...): 001100.
    if w & 0x3F00_0000 == 0x0C00_0000 {
        return decode_structured(w);
    }
    // SIMD single structure (LD1 {v.b}[i], LD1R ...): not handled in v0.1.
    if w & 0x3F00_0000 == 0x0D00_0000 {
        return Kind::Unsupported;
    }
    // Load/store register (single): bits 29:27 = 111 and bit 25 = 0, with
    // the V bit (26) and size (31:30) masked out.
    match w & 0x3B00_0000 {
        0x3900_0000 => return decode_single(w, true),
        0x3800_0000 => return decode_single(w, false),
        _ => {}
    }
    let _ = b29_24;
    Kind::Unsupported
}

fn decode_exclusive(w: u32) -> Kind {
    let size = (w >> 30) & 3;
    let f = (w >> 21) & 7;
    let rs = ((w >> 16) & 31) as u8;
    let rt2 = ((w >> 10) & 31) as u8;
    let rn = ((w >> 5) & 31) as u8;
    let rt = (w & 31) as u8;
    let raw = w & !(0x1F << 5);
    let bytes = 1u8 << size;
    let (access, pair) = match f {
        0b000 => (Access::Store, false),          // STXR/STLXR
        0b010 => (Access::Load, false),           // LDXR/LDAXR
        0b100 => (Access::Store, false),          // STLR/STLLR
        0b110 => (Access::Load, false),           // LDAR
        0b001 => (Access::Store, true),           // STXP/STLXP
        0b011 => (Access::Load, true),            // LDXP/LDAXP
        0b101 | 0b111 => (Access::Atomic, false), // CAS family
        _ => return Kind::Unsupported,
    };
    if pair {
        if size != 3 {
            return Kind::Unsupported;
        }
        return Kind::Mem(MemInfo {
            access,
            kind: MKind::Raw {
                rt,
                rt2,
                bytes: 16,
                pair: true,
                signed: false,
                v: false,
                regs: 2,
            },
            mode: AMode::Base,
            rn,
            raw,
        });
    }
    // CAS reads and writes; its status operand Rs is the expected value.
    let _ = rs;
    Kind::Mem(MemInfo {
        access,
        kind: MKind::Raw {
            rt,
            rt2: 31,
            bytes,
            pair: false,
            signed: false,
            v: false,
            regs: 1,
        },
        mode: AMode::Base,
        rn,
        raw,
    })
}

fn decode_pair(w: u32) -> Kind {
    let opc = (w >> 30) & 3;
    let v = (w >> 26) & 1;
    let mode2 = (w >> 23) & 3;
    let l = (w >> 22) & 1;
    let imm7 = sign_ext((w >> 15) & 0x7F, 7);
    let rt2 = ((w >> 10) & 31) as u8;
    let rn = ((w >> 5) & 31) as u8;
    let rt = (w & 31) as u8;
    let (per, signed) = if v == 1 {
        match opc {
            0 => (4u64, false), // S
            1 => (8, false),    // D
            2 => (16, false),   // Q
            _ => return Kind::Unsupported,
        }
    } else {
        match opc {
            0 => (4u64, false),
            1 => {
                if l == 0 {
                    return Kind::Unsupported; // LDPSW has no store form
                }
                (4, true)
            }
            2 => (8, false),
            _ => return Kind::Unsupported,
        }
    };
    let imm = imm7 * per as i64;
    let (mode, _writeback) = match mode2 {
        0 | 2 => (
            if imm == 0 {
                AMode::Base
            } else {
                AMode::Off(imm)
            },
            false,
        ),
        1 => (AMode::Post(imm), true),
        3 => (AMode::Pre(imm), true),
        _ => return Kind::Unsupported,
    };
    let access = if l == 1 { Access::Load } else { Access::Store };
    let raw = w & !((0x7F << 15) | (0x1F << 5));
    Kind::Mem(MemInfo {
        access,
        kind: MKind::Raw {
            rt,
            rt2,
            bytes: (per * 2) as u8,
            pair: true,
            signed,
            v: v == 1,
            regs: 2,
        },
        mode,
        rn,
        raw,
    })
}

fn decode_structured(w: u32) -> Kind {
    let q = (w >> 30) & 1;
    let post = (w >> 23) & 1;
    let l = (w >> 22) & 1;
    let rt = (w & 31) as u8;
    let rn = ((w >> 5) & 31) as u8;
    let opcode = (w >> 12) & 0xF;
    let regs: u8 = match opcode {
        0x7 => 1,
        0xa => 2,
        0x6 => 3,
        0x2 => 4,
        _ => return Kind::Unsupported,
    };
    let per: u8 = if q == 1 { 16 } else { 8 };
    let total = regs * per;
    let mode = if post == 1 {
        AMode::Post(total as i64)
    } else {
        AMode::Base
    };
    let access = if l == 1 { Access::Load } else { Access::Store };
    Kind::Mem(MemInfo {
        access,
        kind: MKind::Raw {
            rt,
            rt2: 31,
            bytes: total,
            pair: false,
            signed: false,
            v: true,
            regs,
        },
        mode,
        rn,
        raw: w & !(0x1F << 5),
    })
}

fn decode_single(w: u32, uoff: bool) -> Kind {
    let size = (w >> 30) & 3;
    let v = (w >> 26) & 1;
    let opc = (w >> 22) & 3;
    let rt = (w & 31) as u8;
    let rn = ((w >> 5) & 31) as u8;

    // opc for integer forms: 0 store, 1 load, 2 load signed to X,
    // 3 load signed to W (LDRSB/LDRSH only; size 3 opc 2 is PRFM).
    let (bytes, signed, load, dest32) = if v == 0 {
        match (opc, size) {
            (0, _) => (1u8 << size, false, false, false),
            (1, _) => (1u8 << size, false, true, false),
            (2, 3) => return Kind::Nop, // PRFM (unsigned offset / register / unscaled)
            (2, _) => (1u8 << size, true, true, false),
            (3, 0 | 1) => (1u8 << size, true, true, true),
            _ => return Kind::Unsupported,
        }
    } else {
        match opc {
            0 => (1u8 << size, false, false, false),
            1 => (1u8 << size, false, true, false),
            2 | 3 if size == 0 => (16u8, false, opc == 3, false), // Q: 16 bytes
            _ => return Kind::Unsupported,
        }
    };
    let access = if load { Access::Load } else { Access::Store };
    let kind = MKind::Single {
        rt,
        v: v == 1,
        bytes,
        signed,
        dest32,
    };

    let raw: u32;
    let mode;
    if uoff {
        let unit = if v == 1 && opc >= 2 { 4 } else { size };
        let imm = (((w >> 10) & 0xFFF) as i64) << unit;
        mode = if imm == 0 {
            AMode::Base
        } else {
            AMode::Off(imm)
        };
        raw = w & !((0xFFF << 10) | (0x1F << 5));
    } else if (w >> 21) & 1 == 1 {
        // Register offset.
        let rm = ((w >> 16) & 31) as u8;
        let option = ((w >> 13) & 7) as u8;
        let s = (w >> 12) & 1;
        let shift = if s == 1 { size as u8 } else { 0 };
        mode = if rm == 31 {
            AMode::Base
        } else {
            AMode::Reg { rm, option, shift }
        };
        // The host instruction runs at [Rn, #0]: clear the index register.
        raw = ((w & !(0x1F << 16)) | (31 << 16)) & !(0x1F << 5);
    } else {
        let imm9 = sign_ext((w >> 12) & 0x1FF, 9);
        let bits = (w >> 10) & 3;
        mode = match bits {
            0 | 2 => {
                if imm9 == 0 {
                    AMode::Base
                } else {
                    AMode::Off(imm9)
                }
            }
            1 => AMode::Post(imm9),
            3 => AMode::Pre(imm9),
            _ => unreachable!(),
        };
        raw = w & !((0x1FF << 12) | (0x1F << 5));
    }
    Kind::Mem(MemInfo {
        access,
        kind,
        mode,
        rn,
        raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_simple(k: Kind) -> bool {
        matches!(k, Kind::Simple(_))
    }

    #[test]
    fn classify_golden_corpus() {
        // Words produced by GNU as for representative forms (see
        // /tmp/enc in the development log). Each is checked for its class.
        let simple_words: &[u32] = &[
            0xd2824680, 0xf2aacf00, 0x91040020, 0x91440020, 0xd1002020, 0x910043ff, 0xd10083ff,
            0x910023e0, 0x9100003f, 0x910003e0, 0x8b020020, 0x8b020c20, 0xcb420820, 0x8b224820,
            0x8b22c020, 0x8b2163e0, 0x92401c20, 0xb26e0c20, 0xd34c582f, 0x9274cc2f, 0xeb0f021f,
            0xf100143f, 0x9a820020, 0x9a9f07e0, 0xfa411000, 0x9a020020, 0xda020020, 0x9b027c20,
            0x9b020c20, 0x9b028c20, 0x9b427c20, 0x9bc27c20, 0x9ac20820, 0x9ac20c20, 0x9ac22020,
            0x9ac22420, 0x9ac22820, 0x9ac22c20, 0xdac01020, 0xdac00020, 0xdac00c20, 0xdac00820,
            0x9ac25c20, 0x1ac24020, 0x93c20c20, 0xb3780c20, 0x93431c20, 0x93401c20, 0x2a0103e0,
            0x1e622820, 0x1e220820, 0x1e260020, 0x9e660020, 0x1e270020, 0x9e670020, 0x1e604020,
            0x9e780020, 0x1e380020, 0x9e620020, 0x1e220020, 0x4e228420, 0x6e221c20, 0x4e010c20,
            0x4ea11c20, 0x4f00e400, 0x4f095420, 0x6e22a420, 0x4e284820, 0x0e22e020, 0x1ac24820,
            0xd503201f, 0xd503203f, 0xd503209f, 0xd5033f5f, 0xd5033bbf, 0xd5033f9f, 0xd5033fdf,
            0xd53b4200, 0xd51b4200, 0xd53b4400, 0xd53b4420, 0xd53b2400, 0xd503233f, 0xd503245f,
            0x0e013c20, 0x0e063c20, 0x0e043c20, 0x4e183c20, 0x4e011c20, 0x4e012c20, 0x1ee60020,
        ];
        for &w in simple_words {
            let k = decode(w);
            assert!(
                is_simple(k),
                "{:08x} decoded as {:?}, expected Simple",
                w,
                k
            );
        }
        let nop_words: &[u32] = &[
            0xd503205f, 0xd503207f, 0xd50b7b20, 0xf9800000, 0xf9802000, 0xf8a16800, 0xd8000bc0,
        ];
        for &w in nop_words {
            assert_eq!(decode(w), Kind::Nop, "{:08x}", w);
        }
        // ADR / ADRP
        assert!(matches!(decode(0x10000ba0), Kind::Adr { .. }));
        assert!(matches!(decode(0x90000000), Kind::Adrp { .. }));
        // Branches
        assert!(matches!(decode(0x1400005b), Kind::BImm { link: false, .. }));
        assert!(matches!(decode(0x9400005a), Kind::BImm { link: true, .. }));
        assert!(matches!(decode(0x54000b20), Kind::BCond { cond: 0, .. }));
        assert!(matches!(
            decode(0xb4000b00),
            Kind::Cbz {
                is64: true,
                nonzero: false,
                ..
            }
        ));
        assert!(matches!(
            decode(0x35000ae1),
            Kind::Cbz {
                is64: false,
                nonzero: true,
                rt: 1,
                ..
            }
        ));
        assert!(matches!(
            decode(0x36180ac0),
            Kind::Tbz {
                bit: 3,
                nonzero: false,
                ..
            }
        ));
        assert!(matches!(
            decode(0xb7400aa1),
            Kind::Tbz {
                bit: 40,
                nonzero: true,
                ..
            }
        ));
        assert_eq!(
            decode(0xd61f0000),
            Kind::BReg {
                kind: BRegKind::Br,
                rn: 0
            }
        );
        assert_eq!(
            decode(0xd63f0020),
            Kind::BReg {
                kind: BRegKind::Blr,
                rn: 1
            }
        );
        assert_eq!(
            decode(0xd65f03c0),
            Kind::BReg {
                kind: BRegKind::Ret,
                rn: 30
            }
        );
        assert_eq!(
            decode(0xd65f0040),
            Kind::BReg {
                kind: BRegKind::Ret,
                rn: 2
            }
        );
        assert_eq!(decode(0xd4000001), Kind::Svc);
        assert_eq!(decode(0xd4200000), Kind::Brk);
        // System registers
        assert!(matches!(
            decode(0xd53bd040),
            Kind::Mrs {
                reg: SysReg::TpidrEl0,
                rt: 0
            }
        ));
        assert!(matches!(
            decode(0xd51bd040),
            Kind::Msr {
                reg: SysReg::TpidrEl0,
                rt: 0
            }
        ));
        assert!(matches!(
            decode(0xd53bd060),
            Kind::Mrs {
                reg: SysReg::TpidrroEl0,
                rt: 0
            }
        ));
        assert!(matches!(
            decode(0xd53b0020),
            Kind::Mrs {
                reg: SysReg::CtrEl0,
                rt: 0
            }
        ));
        assert!(matches!(
            decode(0xd53b00e0),
            Kind::Mrs {
                reg: SysReg::DczidEl0,
                rt: 0
            }
        ));
        assert!(matches!(
            decode(0xd53be040),
            Kind::Mrs {
                reg: SysReg::Cntvct,
                rt: 0
            }
        ));
        assert!(matches!(
            decode(0xd53be000),
            Kind::Mrs {
                reg: SysReg::Cntfrq,
                rt: 0
            }
        ));
        assert!(is_simple(decode(0xd53b2400))); // mrs x0, rndr: host's own instruction
        assert_eq!(decode(0xd50b7520), Kind::IcIvau { rt: 0 });
        // Unknown system registers go to the dispatcher.
        assert_eq!(decode(0xd5380000), Kind::Emulate); // mrs x0, midr_el1
        assert_eq!(decode(0xd5384240), Kind::Emulate); // mrs x0, currentel
        assert_eq!(decode(0xd5382040), Kind::Emulate); // mrs x0, tcr_el1
        assert_eq!(decode(0xd51b0020), Kind::Unsupported); // msr ctr_el0, x0
    }

    #[test]
    fn classify_memory_forms() {
        let check = |w: u32, want: &dyn Fn(&MemInfo) -> bool| match decode(w) {
            Kind::Mem(m) => assert!(want(&m), "{:08x} decoded as {:?}", w, m),
            other => panic!("{:08x} decoded as {:?}, expected Mem", w, other),
        };
        // ldr x0, [x1] / ldr w0, [x1, #8] / ldr x0, [x1, #32760]
        check(0xf9400020, &|m| {
            m.kind
                == MKind::Single {
                    rt: 0,
                    v: false,
                    bytes: 8,
                    signed: false,
                    dest32: false,
                }
                && m.mode == AMode::Base
                && m.access == Access::Load
        });
        check(0xb9400820, &|m| {
            m.mode == AMode::Off(8)
                && m.kind
                    == MKind::Single {
                        rt: 0,
                        v: false,
                        bytes: 4,
                        signed: false,
                        dest32: false,
                    }
        });
        check(0xf97ffc20, &|m| m.mode == AMode::Off(32760));
        // register offset forms
        check(0xf8626820, &|m| {
            m.mode
                == AMode::Reg {
                    rm: 2,
                    option: 3,
                    shift: 0,
                }
                && (m.raw >> 16) & 31 == 31
        });
        check(0xf8627820, &|m| {
            m.mode
                == AMode::Reg {
                    rm: 2,
                    option: 3,
                    shift: 3,
                }
        });
        check(0xb8625820, &|m| {
            m.mode
                == AMode::Reg {
                    rm: 2,
                    option: 2,
                    shift: 2,
                }
        });
        check(0xf862e820, &|m| {
            m.mode
                == AMode::Reg {
                    rm: 2,
                    option: 7,
                    shift: 0,
                }
        });
        // pre/post/unscaled
        check(0xf8408c20, &|m| m.mode == AMode::Pre(8));
        check(0xf8408420, &|m| m.mode == AMode::Post(8));
        check(0xf85f8020, &|m| m.mode == AMode::Off(-8));
        check(0xb8404420, &|m| m.mode == AMode::Post(4));
        // SIMD single
        check(0x3d800020, &|m| {
            m.kind
                == MKind::Single {
                    rt: 0,
                    v: true,
                    bytes: 16,
                    signed: false,
                    dest32: false,
                }
                && m.access == Access::Store
        });
        check(0x3dc00420, &|m| {
            m.kind
                == MKind::Single {
                    rt: 0,
                    v: true,
                    bytes: 16,
                    signed: false,
                    dest32: false,
                }
                && m.mode == AMode::Off(16)
        });
        check(0xfd400020, &|m| {
            m.kind
                == MKind::Single {
                    rt: 0,
                    v: true,
                    bytes: 8,
                    signed: false,
                    dest32: false,
                }
        });
        check(0x7d400020, &|m| {
            m.kind
                == MKind::Single {
                    rt: 0,
                    v: true,
                    bytes: 2,
                    signed: false,
                    dest32: false,
                }
        });
        check(0x3d400020, &|m| {
            m.kind
                == MKind::Single {
                    rt: 0,
                    v: true,
                    bytes: 1,
                    signed: false,
                    dest32: false,
                }
        });
        check(0x3cc10420, &|m| m.mode == AMode::Post(16));
        // literal
        check(0x58000c40, &|m| {
            m.mode == AMode::Literal(0x188)
                && m.kind
                    == MKind::Single {
                        rt: 0,
                        v: false,
                        bytes: 8,
                        signed: false,
                        dest32: false,
                    }
        });
        check(0x9c000c60, &|m| {
            m.mode == AMode::Literal(0x18c)
                && m.kind
                    == MKind::Single {
                        rt: 0,
                        v: true,
                        bytes: 16,
                        signed: false,
                        dest32: false,
                    }
        });
        // pairs
        check(0xa9bf07e0, &|m| {
            m.mode == AMode::Pre(-16)
                && m.kind
                    == MKind::Raw {
                        rt: 0,
                        rt2: 1,
                        bytes: 16,
                        pair: true,
                        signed: false,
                        v: false,
                        regs: 2,
                    }
        });
        check(0xa8c17bfd, &|m| {
            m.mode == AMode::Post(16)
                && m.kind
                    == MKind::Raw {
                        rt: 29,
                        rt2: 30,
                        bytes: 16,
                        pair: true,
                        signed: false,
                        v: false,
                        regs: 2,
                    }
        });
        check(0xa90107e0, &|m| {
            m.mode == AMode::Off(16) && m.access == Access::Store
        });
        check(0xacc10600, &|m| {
            m.mode == AMode::Post(32)
                && m.kind
                    == MKind::Raw {
                        rt: 0,
                        rt2: 1,
                        bytes: 32,
                        pair: true,
                        signed: false,
                        v: true,
                        regs: 2,
                    }
        });
        check(0x2d400420, &|m| {
            m.kind
                == MKind::Raw {
                    rt: 0,
                    rt2: 1,
                    bytes: 8,
                    pair: true,
                    signed: false,
                    v: true,
                    regs: 2,
                }
        });
        check(0x69400420, &|m| {
            m.kind
                == MKind::Raw {
                    rt: 0,
                    rt2: 1,
                    bytes: 8,
                    pair: true,
                    signed: true,
                    v: false,
                    regs: 2,
                }
        });
        check(0xa8400420, &|m| {
            m.mode == AMode::Base && m.access == Access::Load
        });
        // exclusives
        check(0xc85f7c20, &|m| {
            m.access == Access::Load
                && m.kind
                    == MKind::Raw {
                        rt: 0,
                        rt2: 31,
                        bytes: 8,
                        pair: false,
                        signed: false,
                        v: false,
                        regs: 1,
                    }
        });
        check(0xc8027c20, &|m| {
            m.access == Access::Store
                && m.kind
                    == MKind::Raw {
                        rt: 0,
                        rt2: 31,
                        bytes: 8,
                        pair: false,
                        signed: false,
                        v: false,
                        regs: 1,
                    }
        });
        check(0xc8dffc20, &|m| m.access == Access::Load);
        check(0xc89ffc20, &|m| m.access == Access::Store);
        check(0xc87f0440, &|m| {
            m.kind
                == MKind::Raw {
                    rt: 0,
                    rt2: 1,
                    bytes: 16,
                    pair: true,
                    signed: false,
                    v: false,
                    regs: 2,
                }
                && m.access == Access::Load
        });
        check(0xc8230440, &|m| {
            m.access == Access::Store
                && m.kind
                    == MKind::Raw {
                        rt: 0,
                        rt2: 1,
                        bytes: 16,
                        pair: true,
                        signed: false,
                        v: false,
                        regs: 2,
                    }
        });
        // CAS family
        check(0xc8a07c41, &|m| {
            m.access == Access::Atomic
                && m.kind
                    == MKind::Raw {
                        rt: 1,
                        rt2: 31,
                        bytes: 8,
                        pair: false,
                        signed: false,
                        v: false,
                        regs: 1,
                    }
        });
        check(0x88e0fc41, &|m| {
            m.access == Access::Atomic
                && m.kind
                    == MKind::Raw {
                        rt: 1,
                        rt2: 31,
                        bytes: 4,
                        pair: false,
                        signed: false,
                        v: false,
                        regs: 1,
                    }
        });
        // LSE
        check(0xb8200041, &|m| {
            m.access == Access::Atomic
                && m.kind
                    == MKind::Raw {
                        rt: 1,
                        rt2: 31,
                        bytes: 4,
                        pair: false,
                        signed: false,
                        v: false,
                        regs: 1,
                    }
        });
        check(0xf820005f, &|m| {
            m.access == Access::Atomic
                && m.kind
                    == MKind::Raw {
                        rt: 31,
                        rt2: 31,
                        bytes: 8,
                        pair: false,
                        signed: false,
                        v: false,
                        regs: 1,
                    }
        });
        check(0xf8e00041, &|m| m.access == Access::Atomic);
        check(0xf8208041, &|m| m.access == Access::Atomic); // swp
                                                            // structured SIMD
        check(0x4c407020, &|m| {
            m.kind
                == MKind::Raw {
                    rt: 0,
                    rt2: 31,
                    bytes: 16,
                    pair: false,
                    signed: false,
                    v: true,
                    regs: 1,
                }
                && m.mode == AMode::Base
                && m.access == Access::Load
        });
        check(0x4c40a020, &|m| {
            m.kind
                == MKind::Raw {
                    rt: 0,
                    rt2: 31,
                    bytes: 32,
                    pair: false,
                    signed: false,
                    v: true,
                    regs: 2,
                }
        });
        check(0x4c9fa020, &|m| {
            m.mode == AMode::Post(32) && m.access == Access::Store
        });
        check(0x4c407820, &|m| {
            m.kind
                == MKind::Raw {
                    rt: 0,
                    rt2: 31,
                    bytes: 16,
                    pair: false,
                    signed: false,
                    v: true,
                    regs: 1,
                }
        });
        // single-structure form is not supported
        assert_eq!(decode(0x4d40c020), Kind::Unsupported);
    }
}
