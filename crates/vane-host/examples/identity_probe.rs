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
    // How large a single window can get at a free base (a 1 TiB base was the
    // first free hole on the macOS runner). Node/V8 reserves ~128 GiB of
    // lazy PROT_NONE address space; an identity window must hold that.
    for (name, base, len) in [
        ("wide_1t_16g", 0x100_0000_0000usize, 16 << 30),
        ("wide_1t_64g", 0x100_0000_0000, 64 << 30),
        ("wide_1t_128g", 0x100_0000_0000, 128 << 30),
        ("wide_1t_256g", 0x100_0000_0000, 256 << 30),
        ("wide_1t_1t", 0x100_0000_0000, 1024 << 30),
        ("wide_1t_4t", 0x100_0000_0000, 4096 << 30),
        ("wide_16t_1t", 0x1000_0000_0000, 1024 << 30),
    ] {
        probe(name, base, len, page);
    }
    // V8-shaped pieces: a 4 GiB-aligned pointer cage, a readable zero page at
    // address 0 (frames that mprotect it must win), and rlimits.
    probe("cage_4g_aligned", 0x1_0000_0000, 4 << 30, page);
    {
        // SAFETY: mapping one readable page at address 0, if the kernel
        // allows it; it is unmapped right after.
        let guard = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if guard == libc::MAP_FAILED {
            println!(
                "guard_at_0=errno {:?}",
                std::io::Error::last_os_error().raw_os_error()
            );
        } else {
            println!("guard_at_0=ok addr={:#x}", guard as usize);
            // SAFETY: the page was just mapped above.
            unsafe { libc::munmap(guard, page) };
        }
    }
    {
        let mut rl = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `getrlimit` writes into a valid `rlimit`.
        let r = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) };
        if r == 0 {
            println!("nofile_soft={} nofile_hard={}", rl.rlim_cur, rl.rlim_max);
        }
    }
    thread_probe();

    // What granularity does mprotect accept? Linux hosts round at 4 KiB,
    // Darwin hosts at 16 KiB; an unaligned call fails with EINVAL there.
    // SAFETY: `mmap` with a null hint and a fresh anonymous mapping is
    // always valid.
    let m = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            8 * page,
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
        // `step * page + page <= 8 * page`.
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
    unsafe { libc::munmap(m, 8 * page) };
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

fn thread_probe() {
    // How many pthreads can exist at once with a small stack (each guest
    // thread is a host pthread in the identity design).
    use std::sync::{Arc, Condvar, Mutex};
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let mut handles = Vec::new();
    for _ in 0..512 {
        let gate = gate.clone();
        let spawned = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                let (lock, cv) = &*gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            });
        match spawned {
            Ok(h) => handles.push(h),
            Err(_) => break,
        }
    }
    println!("threads_created={}", handles.len());
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    for h in handles {
        let _ = h.join();
    }
}
