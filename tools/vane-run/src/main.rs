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
    match p.run() {
        RunResult::Exited(c) => std::process::exit(c),
        RunResult::Error(e) => {
            eprintln!("vane-run: guest stopped: {}", e);
            std::process::exit(1);
        }
    }
}
