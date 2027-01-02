// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The ELF loader: PT_LOAD segments into the guest address space, the phdr
//! address for auxv, and where the heap starts.

use crate::space::{AddressSpace, PAGE_SIZE, PERM_R, PERM_W, PERM_X};

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;

pub const EM_AARCH64: u16 = 183;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;

/// Where ET_DYN (PIE) images are loaded.
pub const PIE_BASE: u64 = 0x20_0000_0000;

#[derive(Debug)]
pub enum ElfError {
    NotElf,
    Unsupported(&'static str),
    Truncated,
    Io(i32),
}

impl std::fmt::Display for ElfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ElfError::NotElf => write!(f, "not an ELF file"),
            ElfError::Unsupported(s) => write!(f, "unsupported ELF: {}", s),
            ElfError::Truncated => write!(f, "ELF file is truncated or malformed"),
            ElfError::Io(e) => write!(f, "ELF mapping failed (errno {})", e),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ElfInfo {
    pub entry: u64,
    pub phdr: u64,
    pub phent: u32,
    pub phnum: u32,
    pub bias: u64,
    pub brk_start: u64,
    pub has_dynamic: bool,
}

fn u16le(b: &[u8], off: usize) -> Result<u16, ElfError> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or(ElfError::Truncated)
}

fn u32le(b: &[u8], off: usize) -> Result<u32, ElfError> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or(ElfError::Truncated)
}

fn u64le(b: &[u8], off: usize) -> Result<u64, ElfError> {
    b.get(off..off + 8)
        .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
        .ok_or(ElfError::Truncated)
}

struct Ehdr {
    e_type: u16,
    e_entry: u64,
    e_phoff: u64,
    e_phentsize: u16,
    e_phnum: u16,
}

struct Phdr {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

fn read_ehdr(image: &[u8]) -> Result<Ehdr, ElfError> {
    if image.len() < 64 || &image[0..4] != b"\x7fELF" {
        return Err(ElfError::NotElf);
    }
    if image[4] != 2 {
        return Err(ElfError::Unsupported("not 64-bit"));
    }
    if image[5] != 1 {
        return Err(ElfError::Unsupported("not little-endian"));
    }
    let e_type = u16le(image, 16)?;
    let e_machine = u16le(image, 18)?;
    if e_machine != EM_AARCH64 {
        return Err(ElfError::Unsupported("not an aarch64 ELF"));
    }
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err(ElfError::Unsupported("not an executable"));
    }
    let e_entry = u64le(image, 24)?;
    let e_phoff = u64le(image, 32)?;
    let e_phentsize = u16le(image, 54)?;
    let e_phnum = u16le(image, 56)?;
    if e_phentsize != 56 || e_phnum == 0 || e_phnum > 256 {
        return Err(ElfError::Truncated);
    }
    let end = e_phoff
        .checked_add(e_phnum as u64 * 56)
        .ok_or(ElfError::Truncated)?;
    if end > image.len() as u64 {
        return Err(ElfError::Truncated);
    }
    Ok(Ehdr {
        e_type,
        e_entry,
        e_phoff,
        e_phentsize,
        e_phnum,
    })
}

fn read_phdr(image: &[u8], eh: &Ehdr, idx: u16) -> Result<Phdr, ElfError> {
    let off = eh.e_phoff as usize + idx as usize * eh.e_phentsize as usize;
    Ok(Phdr {
        p_type: u32le(image, off)?,
        p_flags: u32le(image, off + 4)?,
        p_offset: u64le(image, off + 8)?,
        p_vaddr: u64le(image, off + 16)?,
        p_filesz: u64le(image, off + 32)?,
        p_memsz: u64le(image, off + 40)?,
        p_align: u64le(image, off + 48)?,
    })
}

/// Load an ELF image (its whole file bytes) into `space`.
pub fn load_elf(space: &mut AddressSpace, image: &[u8]) -> Result<ElfInfo, ElfError> {
    let eh = read_ehdr(image)?;
    let bias: u64 = if eh.e_type == ET_DYN { PIE_BASE } else { 0 };

    let mut loads: Vec<Phdr> = Vec::new();
    let mut has_dynamic = false;
    let mut phdr_vaddr: Option<u64> = None;
    for i in 0..eh.e_phnum {
        let p = read_phdr(image, &eh, i)?;
        match p.p_type {
            PT_LOAD => {
                if p.p_memsz < p.p_filesz {
                    return Err(ElfError::Truncated);
                }
                if p.p_align > 1 && (p.p_vaddr % PAGE_SIZE) != (p.p_offset % PAGE_SIZE) {
                    return Err(ElfError::Unsupported("segment not page-congruent"));
                }
                let end = p
                    .p_vaddr
                    .checked_add(p.p_memsz)
                    .ok_or(ElfError::Truncated)?;
                if end > crate::space::VA_LIMIT {
                    return Err(ElfError::Unsupported(
                        "segment outside the guest address space",
                    ));
                }
                loads.push(p);
            }
            PT_DYNAMIC => has_dynamic = true,
            PT_INTERP => {
                return Err(ElfError::Unsupported(
                    "dynamic ELF (PT_INTERP is not supported yet)",
                ));
            }
            PT_PHDR => phdr_vaddr = Some(p.p_vaddr),
            _ => {}
        }
    }
    if loads.is_empty() {
        return Err(ElfError::Truncated);
    }

    let mut max_end = 0u64;
    for p in &loads {
        let perms = (if p.p_flags & 4 != 0 { PERM_R } else { 0 })
            | (if p.p_flags & 2 != 0 { PERM_W } else { 0 })
            | (if p.p_flags & 1 != 0 { PERM_X } else { 0 });
        let vaddr = bias + p.p_vaddr;
        if p.p_memsz > 0 {
            let map_start = vaddr & !(PAGE_SIZE - 1);
            let map_end = (vaddr + p.p_memsz + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
            // Writable while the kernel fills it; final permissions at the end.
            space
                .map_fixed_merge(map_start, map_end - map_start, perms | PERM_W)
                .map_err(ElfError::Io)?;
            let file_end = p
                .p_offset
                .checked_add(p.p_filesz)
                .ok_or(ElfError::Truncated)?;
            if file_end > image.len() as u64 {
                return Err(ElfError::Truncated);
            }
            if p.p_filesz > 0 {
                let src = &image[p.p_offset as usize..file_end as usize];
                space
                    .write_bytes(vaddr, src)
                    .map_err(|_| ElfError::Io(libc::EFAULT))?;
            }
        }
        max_end = max_end.max(vaddr + p.p_memsz);
    }

    // Final permissions per page: the union of every segment that covers it.
    let mut page_perms: std::collections::BTreeMap<u64, u8> = std::collections::BTreeMap::new();
    for p in &loads {
        if p.p_memsz == 0 {
            continue;
        }
        let perms = (if p.p_flags & 4 != 0 { PERM_R } else { 0 })
            | (if p.p_flags & 2 != 0 { PERM_W } else { 0 })
            | (if p.p_flags & 1 != 0 { PERM_X } else { 0 });
        let vaddr = bias + p.p_vaddr;
        let map_start = vaddr & !(PAGE_SIZE - 1);
        let map_end = (vaddr + p.p_memsz + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        let mut pg = map_start;
        while pg < map_end {
            let e = page_perms.entry(pg).or_insert(0);
            *e |= perms;
            pg += PAGE_SIZE;
        }
    }
    let entries: Vec<(u64, u8)> = page_perms.into_iter().collect();
    let mut i = 0;
    while i < entries.len() {
        let run_start = entries[i].0;
        let run_perms = entries[i].1;
        let mut run_end = run_start + PAGE_SIZE;
        let mut j = i + 1;
        while j < entries.len() && entries[j].0 == run_end && entries[j].1 == run_perms {
            run_end += PAGE_SIZE;
            j += 1;
        }
        space
            .protect(run_start, run_end - run_start, run_perms)
            .map_err(ElfError::Io)?;
        i = j;
    }

    // AT_PHDR: where the program headers are mapped.
    let phdr = if let Some(v) = phdr_vaddr {
        bias + v
    } else {
        let mut found = 0;
        for p in &loads {
            if p.p_offset <= eh.e_phoff && eh.e_phoff < p.p_offset + p.p_filesz {
                found = bias + p.p_vaddr + (eh.e_phoff - p.p_offset);
                break;
            }
        }
        found
    };

    let brk_start = (max_end + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    Ok(ElfInfo {
        entry: bias + eh.e_entry,
        phdr,
        phent: eh.e_phentsize as u32,
        phnum: eh.e_phnum as u32,
        bias,
        brk_start,
        has_dynamic,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::PERM_R;

    /// A tiny static ET_EXEC: a read-only header page at 0x400000 and a code
    /// page at 0x401000 holding two `ret` instructions.
    pub fn tiny_elf() -> Vec<u8> {
        let mut e = vec![0u8; 0x1000 + 8];
        e[0..4].copy_from_slice(b"\x7fELF");
        e[4] = 2; // 64-bit
        e[5] = 1; // LE
        e[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        e[18..20].copy_from_slice(&EM_AARCH64.to_le_bytes());
        e[24..32].copy_from_slice(&0x401000u64.to_le_bytes()); // e_entry
        e[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        e[54..56].copy_from_slice(&56u16.to_le_bytes());
        e[56..58].copy_from_slice(&2u16.to_le_bytes());

        let h = 64;
        e[h..h + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        e[h + 4..h + 8].copy_from_slice(&4u32.to_le_bytes()); // R
        e[h + 8..h + 16].copy_from_slice(&0u64.to_le_bytes()); // offset
        e[h + 16..h + 24].copy_from_slice(&0x400000u64.to_le_bytes()); // vaddr
        e[h + 32..h + 40].copy_from_slice(&0xb0u64.to_le_bytes()); // filesz (header + phdrs)
        e[h + 40..h + 48].copy_from_slice(&0xb0u64.to_le_bytes()); // memsz
        e[h + 48..h + 56].copy_from_slice(&PAGE_SIZE.to_le_bytes());

        let c = 64 + 56;
        e[c..c + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        e[c + 4..c + 8].copy_from_slice(&(4u32 | 1).to_le_bytes()); // R|X
        e[c + 8..c + 16].copy_from_slice(&0x1000u64.to_le_bytes()); // offset
        e[c + 16..c + 24].copy_from_slice(&0x401000u64.to_le_bytes()); // vaddr
        e[c + 32..c + 40].copy_from_slice(&8u64.to_le_bytes());
        e[c + 40..c + 48].copy_from_slice(&8u64.to_le_bytes());
        e[c + 48..c + 56].copy_from_slice(&PAGE_SIZE.to_le_bytes());

        e[0x1000..0x1004].copy_from_slice(&0xd65f03c0u32.to_le_bytes());
        e[0x1004..0x1008].copy_from_slice(&0xd65f03c0u32.to_le_bytes());
        e
    }

    #[test]
    fn loads_tiny_exec() {
        let mut s = AddressSpace::new(16 * PAGE_SIZE as usize).unwrap();
        let info = load_elf(&mut s, &tiny_elf()).unwrap();
        assert_eq!(info.entry, 0x401000);
        assert_eq!(info.bias, 0);
        assert_eq!(info.brk_start, 0x402000);
        assert_eq!(s.fetch_insn(0x401000).unwrap(), 0xd65f03c0);
        // The phdrs are inside the first PT_LOAD at file offset 64 = vaddr 0x40.
        assert_eq!(info.phdr, 0x400040);
        // Writes to the code segment are refused (no W); reads work.
        assert!(s.write_bytes(0x401000, b"x").is_err());
        let mut hdr = [0u8; 4];
        s.read_bytes(0x400000, &mut hdr).unwrap();
        assert_eq!(&hdr, b"\x7fELF");
        let _ = PERM_W | PERM_R;
    }

    #[test]
    fn rejects_other_machines_and_dynamic() {
        let mut e = tiny_elf();
        e[18..20].copy_from_slice(&62u16.to_le_bytes());
        let mut s = AddressSpace::new(16 * PAGE_SIZE as usize).unwrap();
        assert!(matches!(
            load_elf(&mut s, &e),
            Err(ElfError::Unsupported(_))
        ));

        // Same tiny ELF, but ET_DYN with no interp: loaded at PIE_BASE.
        let mut e = tiny_elf();
        e[16..18].copy_from_slice(&3u16.to_le_bytes());
        let info = load_elf(&mut s, &e).unwrap();
        assert_eq!(info.entry, PIE_BASE + 0x401000);
        assert_eq!(info.bias, PIE_BASE);
    }
}
