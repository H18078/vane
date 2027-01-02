// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! vane-bench: run one guest program several times and print how long each
//! full run (load + execute) took. It only records numbers; there are no
//! pass/fail thresholds.
//!
//!     vane-bench --root DIR [--runs N] [--env K=V]... [--] /bin/prog args...

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vane_abi::process::{Process, ProcessOptions};
use vane_jit::RunResult;

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn main() {
    let raw: Vec<OsString> = std::env::args_os().collect();
    let mut root: Option<PathBuf> = None;
    let mut runs: usize = 5;
    let mut envs: Vec<Vec<u8>> = Vec::new();
    let mut rest: Vec<Vec<u8>> = Vec::new();
    let mut i = 1;
    while i < raw.len() {
        let a = raw[i].as_bytes().to_vec();
        if a == b"--root" && i + 1 < raw.len() {
            root = Some(PathBuf::from(&raw[i + 1]));
            i += 2;
        } else if a == b"--runs" && i + 1 < raw.len() {
            runs = raw[i + 1].to_string_lossy().parse().unwrap_or(5).max(1);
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
    let Some(root) = root else {
        eprintln!("usage: vane-bench --root DIR [--runs N] [--env K=V]... /bin/prog args...");
        std::process::exit(2);
    };
    if rest.is_empty() {
        eprintln!("vane-bench: no program given");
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
    let Ok(region) = vane_host::map_jit(32 << 20) else {
        eprintln!("vane-bench: cannot map executable memory");
        std::process::exit(1);
    };

    let mut times = Vec::with_capacity(runs);
    let mut exit = 0;
    let mut last_stats = None;
    let mut last_mode = "tlb";
    for _ in 0..runs {
        let opts = ProcessOptions {
            root: root.clone(),
            program: program.clone(),
            argv: argv.clone(),
            envp: envs.clone(),
            arena_bytes: 512 << 20,
        };
        let t0 = Instant::now();
        let mut p = match Process::new(&opts, region) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("vane-bench: {}", e);
                std::process::exit(1);
            }
        };
        match p.run() {
            RunResult::Exited(c) => exit = c,
            RunResult::Error(e) => {
                eprintln!("vane-bench: guest stopped: {}", e);
                std::process::exit(1);
            }
        }
        times.push(t0.elapsed());
        last_stats = Some(p.engine.stats());
        last_mode = p.memory_mode();
    }
    times.sort();
    let mean = times.iter().map(|d| ms(*d)).sum::<f64>() / times.len() as f64;
    println!(
        "{{\"program\":\"{}\",\"runs\":{},\"exit\":{},\"min_ms\":{:.2},\"median_ms\":{:.2},\"mean_ms\":{:.2}}}",
        String::from_utf8_lossy(&program),
        runs,
        exit,
        ms(times[0]),
        ms(times[times.len() / 2]),
        mean
    );
    if std::env::var_os("VANE_STATS").is_some() {
        if let Some(s) = last_stats {
            eprintln!(
                "vane-stats: mem={} exits={} translations={} chains={} slow={} fill={} done={} flushes={}",
                last_mode, s.exits, s.translations, s.chains, s.slow, s.fill, s.done, s.flushes
            );
        }
    }
}
