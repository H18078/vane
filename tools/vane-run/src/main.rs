// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! vane-run: run one arm64 Linux program on vane.
//!
//!     vane-run --root DIR [--verbose] [--env K=V]... [--] /bin/prog args...

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use vane_abi::process::{Process, ProcessOptions};
use vane_jit::RunResult;

fn main() {
    install_segv_reporter();
    let raw: Vec<OsString> = std::env::args_os().collect();
    let mut root: Option<PathBuf> = None;
    let mut verbose = false;
    let mut arena_mb: usize = 512;
    let mut jit_mb: usize = 32;
    let mut envs: Vec<Vec<u8>> = Vec::new();
    let mut rest: Vec<Vec<u8>> = Vec::new();
    let mut i = 1;
    while i < raw.len() {
        let a = raw[i].as_bytes().to_vec();
        if a == b"--root" && i + 1 < raw.len() {
            root = Some(PathBuf::from(&raw[i + 1]));
            i += 2;
        } else if a == b"--verbose" {
            verbose = true;
            i += 1;
        } else if a == b"--arena-mb" && i + 1 < raw.len() {
            arena_mb = raw[i + 1].to_string_lossy().parse().unwrap_or(512);
            i += 2;
        } else if a == b"--jit-mb" && i + 1 < raw.len() {
            jit_mb = raw[i + 1].to_string_lossy().parse().unwrap_or(32);
            i += 2;
        } else if a == b"--env" && i + 1 < raw.len() {
            envs.push(raw[i + 1].as_bytes().to_vec());
            i += 2;
        } else if a == b"--" {
            i += 1;
            while i < raw.len() {
                rest.push(raw[i].as_bytes().to_vec());
                i += 1;
            }
        } else {
            rest.push(a);
            i += 1;
        }
    }
    let root = match root {
        Some(r) => r,
        None => {
            eprintln!("usage: vane-run --root DIR [--verbose] [--env K=V]... /bin/prog [args...]");
            std::process::exit(2);
        }
    };
    if rest.is_empty() {
        eprintln!("vane-run: no program given");
        std::process::exit(2);
    }
    let program = rest.remove(0);
    let mut argv = vec![program.clone()];
    argv.extend(rest);
    if envs.is_empty() {
        envs = vec![
            b"PATH=/bin:/sbin:/usr/bin:/usr/sbin".to_vec(),
            b"HOME=/".to_vec(),
            b"TERM=dumb".to_vec(),
        ];
    }
    let region = match vane_host::map_jit(jit_mb << 20) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("vane-run: cannot map executable memory (errno {})", e);
            std::process::exit(1);
        }
    };
    let opts = ProcessOptions {
        root,
        program,
        argv,
        envp: envs,
        arena_bytes: arena_mb << 20,
    };
    let mut p = match Process::new(&opts, region) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("vane-run: {}", e);
            std::process::exit(1);
        }
    };
    p.env.verbose = verbose;
    let result = p.run();
    if std::env::var_os("VANE_STATS").is_some() {
        let s = p.engine.stats();
        eprintln!(
            "vane-stats: mem={} exits={} translations={} chains={} slow={} fill={} done={} flushes={}",
            p.memory_mode(), s.exits, s.translations, s.chains, s.slow, s.fill, s.done, s.flushes
        );
    }
    match result {
        RunResult::Exited(c) => std::process::exit(c),
        RunResult::Error(e) => {
            eprintln!("vane-run: guest stopped: {}", e);
            std::process::exit(1);
        }
    }
}

/// If translated code takes a host SIGSEGV (an engine bug or a guest fault
/// that missed the slow path), report the faulting address and pc instead of
/// dying silently. Uses only async-signal-safe calls.
fn install_segv_reporter() {
    // The context layout read below is the Linux aarch64 one (and the guest
    // state sits at SP only on hosts that run translated arm64 code).
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        extern "C" fn handler(_sig: i32, info: *mut libc::siginfo_t, uctx: *mut libc::c_void) {
            // SAFETY: the kernel passes valid pointers to the handler.
            unsafe {
                let addr = (*info).si_addr() as usize;
                let uc = *(uctx as *const libc::ucontext_t);
                let mut buf = [0u8; 256];
                let mut n = 0;
                let mut put = |s: &[u8]| {
                    let take = s.len().min(buf.len() - n);
                    buf[n..n + take].copy_from_slice(&s[..take]);
                    n += take;
                };
                let num = |v: usize, put: &mut dyn FnMut(&[u8])| {
                    let mut tmp = [0u8; 18];
                    let mut k = tmp.len();
                    let mut v = v;
                    loop {
                        k -= 1;
                        tmp[k] = b"0123456789abcdef"[v & 15];
                        v >>= 4;
                        if v == 0 {
                            break;
                        }
                    }
                    put(b"0x");
                    put(&tmp[k..]);
                };
                put(b"vane: host SIGSEGV addr=");
                num(addr, &mut put);
                put(b" pc=");
                num(uc.uc_mcontext.pc as usize, &mut put);
                put(b" sp=");
                num(uc.uc_mcontext.sp as usize, &mut put);
                put(b"\n");
                libc::write(2, buf.as_ptr() as *const libc::c_void, n);
                // While translated code runs, SP is the CpuState.
                let st = uc.uc_mcontext.sp as usize as *const u64;
                if st as usize > 0x1000 {
                    let mut line = [0u8; 256];
                    let mut m = 0;
                    let mut put2 = |s: &[u8]| {
                        let take = s.len().min(line.len() - m);
                        line[m..m + take].copy_from_slice(&s[..take]);
                        m += take;
                    };
                    let num2 = |v: u64, put2: &mut dyn FnMut(&[u8])| {
                        let mut tmp = [0u8; 18];
                        let mut k = tmp.len();
                        let mut v = v;
                        loop {
                            k -= 1;
                            tmp[k] = b"0123456789abcdef"[(v & 15) as usize];
                            v >>= 4;
                            if v == 0 {
                                break;
                            }
                        }
                        put2(b"0x");
                        put2(&tmp[k..]);
                    };
                    // Guest pc, x30, and every register from the state.
                    put2(b"  guest: pc=");
                    num2(std::ptr::read_volatile(st.add(0x110 / 8)), &mut put2);
                    put2(b" x30=");
                    num2(std::ptr::read_volatile(st.add(0x100 / 8)), &mut put2);
                    put2(b"\n");
                    for i in 0..31usize {
                        let v = std::ptr::read_volatile(st.add((0x10 + 8 * i) / 8));
                        put2(b" x");
                        num2(i as u64, &mut put2);
                        put2(b"=");
                        num2(v, &mut put2);
                        if i % 4 == 3 {
                            put2(b"\n");
                        }
                    }
                    put2(b"\n");
                    libc::write(2, line.as_ptr() as *const libc::c_void, m);
                }
                libc::_exit(139);
            }
        }
        // SAFETY: sigaction with a valid handler and zeroed flags/mask.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler as *const () as usize;
            sa.sa_flags = libc::SA_SIGINFO;
            libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
        }
    }
}
