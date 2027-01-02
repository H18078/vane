// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Probes whether this host lets a process keep an **identity** window: one
//! VM reservation whose addresses are both the guest's and the host's, so a
//! guest load/store can run unchanged.
//!
//! Prints one `key=value` line per check. The window is only reserved when
//! the kernel hands back exactly the requested base (a hint, not MAP_FIXED),
//! so the probe never clobbers anything that is already mapped.

use std::ffi::c_void;

fn main() {
    // SAFETY: `sysconf` has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    println!("page_size={}", page);
    if page == 0 {
        return;
    }

    // A 1 GiB window is enough for the guest images we ship plus stack, heap
    // and mmap area; a low ET_EXEC window only needs its own 4 MiB.
    for (name, base, len) in [
        ("low_4m", 0x40_0000usize, 256 << 20),
        ("low_64m", 0x400_0000, 1 << 30),
        ("high_4g", 0x1_0000_0000, 1 << 30),
        ("high_64g", 0x10_0000_0000, 1 << 30),
        ("high_1t", 0x100_0000_0000, 1 << 30),
        ("high_32t", 0x2000_0000_0000, 1 << 30),
    ] {
        probe(name, base, len, page);
    }

    // What granularity does mprotect accept? Linux hosts round at 4 KiB,
    // Darwin hosts at 16 KiB; an unaligned call fails with EINVAL there.
    // SAFETY: `mmap` with a null hint and a fresh anonymous mapping is
    // always valid.
    let m = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            4 * page,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if m == libc::MAP_FAILED {
        println!("mprotect_block=mmap_failed");
        return;
    }
    for step in [1usize, 2, 4] {
        // SAFETY: `m` is a live mapping of `4 * page` bytes and
        // `step * page <= 4 * page`.
        let r = unsafe {
            libc::mprotect(
                m.cast::<u8>().add(step * page).cast(),
                page,
                libc::PROT_NONE,
            )
        };
        let res = if r == 0 {
            "ok".to_string()
        } else {
            format!("errno={:?}", std::io::Error::last_os_error().raw_os_error())
        };
        println!("mprotect_at_{}_pages={}", step, res);
    }
    // SAFETY: `m` is the mapping made above.
    unsafe { libc::munmap(m, 4 * page) };
}

fn probe(name: &str, base: usize, len: usize, page: usize) {
    // A hint, not MAP_FIXED: the kernel returns `base` only when the range
    // is free, and picks another address (or fails) otherwise.
    // SAFETY: an anonymous private reservation at a hint address is always
    // valid; nothing is mapped into it yet.
    let r = unsafe {
        libc::mmap(
            base as *mut c_void,
            len,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    if r == libc::MAP_FAILED {
        println!(
            "{}=failed errno={:?}",
            name,
            std::io::Error::last_os_error().raw_os_error()
        );
        return;
    }
    if r as usize != base {
        println!("{}={:#x}", name, r as usize);
        // SAFETY: `r` is the mapping made above.
        unsafe { libc::munmap(r, len) };
        return;
    }
    // Commit the first page and touch it at its own address: this is the
    // identity property.
    // SAFETY: `r == base` is a live `len`-byte PROT_NONE mapping.
    let pr = unsafe { libc::mprotect(r, page, libc::PROT_READ | libc::PROT_WRITE) };
    if pr != 0 {
        println!("{}=reserved mprotect_failed", name);
    } else {
        let addr = base as *mut u64;
        // SAFETY: the first page was just made read-write and `addr` is
        // 8-byte aligned for these bases.
        unsafe { addr.write_unaligned(0x1122_3344_5566_7788) };
        // SAFETY: same page, the value was just written.
        let v = unsafe { addr.read_unaligned() };
        println!(
            "{}=identity ok touch_ok={}",
            name,
            v == 0x1122_3344_5566_7788
        );
    }
    // SAFETY: `r` is the mapping made above.
    unsafe { libc::munmap(r, len) };
}
