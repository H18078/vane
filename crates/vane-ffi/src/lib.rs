// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! C API (draft v0): see `include/vane.h`. One call runs one guest program.

use std::ffi::CStr;
use std::os::raw::{c_char, c_int};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use vane_abi::{Process, ProcessOptions};
use vane_host::JitRegion;
use vane_jit::RunResult;

/// Largest guest argument or environment string accepted, in bytes.
const MAX_STR: usize = 1 << 16;
/// Largest number of guest arguments or environment variables accepted.
const MAX_VEC: usize = 4096;

/// Mirror of `vane_options` in `include/vane.h`.
#[repr(C)]
pub struct VaneOptions {
    pub struct_size: u32,
    pub root: *const c_char,
    pub argv: *const *const c_char,
    pub envp: *const *const c_char,
    pub arena_bytes: u64,
    pub jit_bytes: u64,
    pub jit_region: *mut u8,
    pub jit_region_write: *mut u8,
    pub jit_region_size: u64,
}

/// Mirror of `vane_result` in `include/vane.h`.
#[repr(C)]
pub struct VaneResult {
    pub exit_code: c_int,
    pub error: [c_char; 256],
}

/// Runs one guest program to exit.
///
/// Returns `VANE_OK` (0) when the guest exited and `VANE_ERR` (-1) on any
/// setup or guest error; details go into `result`.
///
/// # Safety
///
/// - `result` must point to a writable `vane_result`.
/// - `options` must point to a readable `vane_options` whose `struct_size`
///   equals `sizeof(vane_options)`.
/// - `options.argv` must be a NULL-terminated array of NUL-terminated
///   strings with at least one entry (the guest program).
/// - `options.envp` must be NULL or a NULL-terminated array of
///   NUL-terminated strings.
/// - If `options.jit_region` is non-NULL it must be valid executable memory
///   for `jit_region_size` bytes, its writable alias `jit_region_write` (or
///   the same pointer when NULL) must map the same bytes and be writable, and
///   both must stay valid for the duration of the call.
/// - All pointers must stay valid and unshared while the call runs.
#[no_mangle]
pub unsafe extern "C" fn vane_run(options: *const VaneOptions, result: *mut VaneResult) -> c_int {
    if result.is_null() {
        return -1;
    }
    // SAFETY: the caller passed a writable `vane_result` (documented above).
    unsafe {
        *result = VaneResult {
            exit_code: 0,
            error: [0; 256],
        };
    }
    if options.is_null() {
        set_error(result, "options is null");
        return -1;
    }
    // SAFETY: the caller guarantees `options` is readable for the call.
    let opts = unsafe { &*options };
    match catch_unwind(AssertUnwindSafe(|| run_impl(opts))) {
        Ok(Ok(code)) => {
            // SAFETY: `result` was checked non-null above and is writable.
            unsafe { (*result).exit_code = code };
            0
        }
        Ok(Err(msg)) => {
            set_error(result, &msg);
            -1
        }
        Err(_) => {
            set_error(result, "internal error (panic)");
            -1
        }
    }
}

/// Writes `msg` (truncated to fit) into `result.error`.
fn set_error(result: *mut VaneResult, msg: &str) {
    let bytes = msg.as_bytes();
    let n = bytes.len().min(255);
    // SAFETY: `vane_run` checked `result` is non-null and writable; `error`
    // is a 256-byte array, so writing `n + 1 <= 256` bytes is in bounds.
    unsafe {
        let ptr = (*result).error.as_mut_ptr().cast::<u8>();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, n);
        *ptr.add(n) = 0;
    }
}

fn run_impl(opts: &VaneOptions) -> Result<i32, String> {
    if opts.struct_size != std::mem::size_of::<VaneOptions>() as u32 {
        return Err(format!(
            "unsupported options.struct_size {} (expected {})",
            opts.struct_size,
            std::mem::size_of::<VaneOptions>()
        ));
    }
    // SAFETY: `vane_run`'s contract says options.root is NULL or a
    // NUL-terminated string valid and unshared for the call.
    let root = unsafe { read_cstr(opts.root) }.ok_or("options.root is null")?;
    if root.is_empty() {
        return Err("options.root is empty".into());
    }
    // SAFETY: `vane_run`'s contract says options.argv is a NULL-terminated
    // array of NUL-terminated strings valid and unshared for the call.
    let argv = unsafe { read_cstr_array(opts.argv) }.ok_or("options.argv is null")?;
    if argv.is_empty() {
        return Err("options.argv is empty".into());
    }
    let envp = if opts.envp.is_null() {
        Vec::new()
    } else {
        // SAFETY: `vane_run`'s contract says options.envp is NULL or a
        // NULL-terminated array of NUL-terminated strings.
        unsafe { read_cstr_array(opts.envp) }.ok_or("invalid options.envp")?
    };
    let arena_bytes = if opts.arena_bytes == 0 {
        512 << 20
    } else {
        usize::try_from(opts.arena_bytes).map_err(|_| "options.arena_bytes is too large")?
    };
    let region = if opts.jit_region.is_null() {
        let jit = if opts.jit_bytes == 0 {
            32 << 20
        } else {
            usize::try_from(opts.jit_bytes).map_err(|_| "options.jit_bytes is too large")?
        };
        vane_host::map_jit(jit).map_err(|e| format!("cannot map executable memory: errno {}", e))?
    } else {
        if opts.jit_region_size == 0 {
            return Err("options.jit_region_size is 0".into());
        }
        let write = if opts.jit_region_write.is_null() {
            opts.jit_region
        } else {
            opts.jit_region_write
        };
        let size = usize::try_from(opts.jit_region_size)
            .map_err(|_| "options.jit_region_size is too large")?;
        // SAFETY: the caller's contract for `vane_run` covers both aliases:
        // valid for `size` bytes for the whole call, executable / writable,
        // and aliasing the same bytes.
        unsafe { JitRegion::from_raw(opts.jit_region, write, size) }
    };
    let program = argv[0].clone();
    let popts = ProcessOptions {
        root: PathBuf::from(String::from_utf8_lossy(&root).into_owned()),
        program,
        argv,
        envp,
        arena_bytes,
    };
    let mut proc = Process::new(&popts, region)?;
    Ok(match proc.run() {
        RunResult::Exited(code) => code,
        RunResult::Error(e) => return Err(e),
    })
}

/// Reads one NUL-terminated string (at most `MAX_STR` bytes).
///
/// # Safety
/// `ptr` must be NULL or point to a NUL-terminated string that stays valid
/// and unshared while this call reads it.
unsafe fn read_cstr(ptr: *const c_char) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees NUL-terminated validity; the length bound
    // keeps a missing terminator from reading forever.
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    Some(bytes[..bytes.len().min(MAX_STR)].to_vec())
}

/// Reads a NULL-terminated array of C strings.
///
/// # Safety
/// `ptr` must be NULL or point to a NULL-terminated array of NUL-terminated
/// strings that stays valid and unshared while this call reads it.
unsafe fn read_cstr_array(ptr: *const *const c_char) -> Option<Vec<Vec<u8>>> {
    if ptr.is_null() {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..MAX_VEC {
        // SAFETY: the caller guarantees the array is NULL-terminated; i is
        // bounded so a malformed array cannot run past MAX_VEC entries.
        let item = unsafe { *ptr.add(i) };
        if item.is_null() {
            return Some(out);
        }
        // SAFETY: `item` is an entry of the array; NUL-terminated per contract.
        out.push(unsafe { read_cstr(item) }?);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zeroed_result() -> VaneResult {
        VaneResult {
            exit_code: -99,
            error: [0; 256],
        }
    }

    fn err_msg(r: &VaneResult) -> String {
        // SAFETY: the field is a NUL-terminated ASCII message written by
        // `set_error` (or all zeros when untouched).
        unsafe { CStr::from_ptr(r.error.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn rejects_null_and_bad_arguments() {
        let mut r = zeroed_result();
        // SAFETY: null options is a documented error path.
        assert_eq!(unsafe { vane_run(std::ptr::null(), &mut r) }, -1);
        assert!(err_msg(&r).contains("options is null"));

        let mut opts = VaneOptions {
            struct_size: 0,
            root: std::ptr::null(),
            argv: std::ptr::null(),
            envp: std::ptr::null(),
            arena_bytes: 0,
            jit_bytes: 0,
            jit_region: std::ptr::null_mut(),
            jit_region_write: std::ptr::null_mut(),
            jit_region_size: 0,
        };
        // SAFETY: all pointers are null/empty, which every branch rejects.
        assert_eq!(unsafe { vane_run(&opts, &mut r) }, -1);
        assert!(err_msg(&r).contains("struct_size"));

        opts.struct_size = std::mem::size_of::<VaneOptions>() as u32;
        // SAFETY: as above; struct_size is now right and the next check fails.
        assert_eq!(unsafe { vane_run(&opts, &mut r) }, -1);
        assert!(err_msg(&r).contains("root"));

        let root = b"/tmp\0";
        opts.root = root.as_ptr() as *const c_char;
        // SAFETY: root is valid; argv is still null.
        assert_eq!(unsafe { vane_run(&opts, &mut r) }, -1);
        assert!(err_msg(&r).contains("argv"));

        let empty: [*const c_char; 1] = [std::ptr::null()];
        opts.argv = empty.as_ptr();
        // SAFETY: argv points at a NULL-terminated empty array.
        assert_eq!(unsafe { vane_run(&opts, &mut r) }, -1);
        assert!(err_msg(&r).contains("argv is empty"));

        // A null result pointer is rejected without touching memory.
        // SAFETY: the function only checks the pointer for null here.
        assert_eq!(unsafe { vane_run(&opts, std::ptr::null_mut()) }, -1);
    }
}
