// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Guest paths: a host directory is the guest's `/`. `..` is resolved inside
//! the guest namespace and cannot climb above the root.

use crate::abi::ENAMETOOLONG;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const PATH_MAX: usize = 4096;

/// Resolve `path` against `cwd` (or an fd's directory) into a normalized
/// guest absolute path like `/usr/bin/x`.
pub fn normalize(cwd: &[u8], dir: Option<&[u8]>, path: &[u8]) -> Result<Vec<u8>, i32> {
    if path.len() >= PATH_MAX {
        return Err(ENAMETOOLONG);
    }
    let mut comps: Vec<&[u8]> = Vec::new();
    if !path.starts_with(b"/") {
        let base = dir.unwrap_or(cwd);
        for c in base.split(|&b| b == b'/') {
            if !c.is_empty() {
                comps.push(c);
            }
        }
    }
    for c in path.split(|&b| b == b'/') {
        if c.is_empty() || c == b"." {
            continue;
        }
        if c == b".." {
            comps.pop();
            continue;
        }
        comps.push(c);
        let len: usize = comps.iter().map(|c| c.len() + 1).sum();
        if len >= PATH_MAX {
            return Err(ENAMETOOLONG);
        }
    }
    let mut out = Vec::new();
    for c in &comps {
        out.push(b'/');
        out.extend_from_slice(c);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    Ok(out)
}

/// Host path of a normalized guest path under `root`.
pub fn host_path(root: &Path, guest: &[u8]) -> PathBuf {
    let mut p = root.to_path_buf();
    for c in guest.split(|&b| b == b'/') {
        if !c.is_empty() {
            p.push(std::ffi::OsStr::from_bytes(c));
        }
    }
    p
}

/// A host path as raw bytes.
pub fn host_bytes(host: &Path) -> Vec<u8> {
    host.as_os_str().as_bytes().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_clamp() {
        assert_eq!(normalize(b"/", None, b"/").unwrap(), b"/");
        assert_eq!(normalize(b"/", None, b"/a/b/../c").unwrap(), b"/a/c");
        assert_eq!(normalize(b"/work", None, b"x/y").unwrap(), b"/work/x/y");
        assert_eq!(normalize(b"/", None, b"../../..").unwrap(), b"/");
        assert_eq!(normalize(b"/", Some(b"/tmp/d"), b"f").unwrap(), b"/tmp/d/f");
        assert_eq!(normalize(b"/", None, b"a//b/./c/").unwrap(), b"/a/b/c");
    }

    #[test]
    fn host_join() {
        let root = Path::new("/srv/rootfs");
        assert_eq!(
            host_path(root, b"/bin/sh"),
            PathBuf::from("/srv/rootfs/bin/sh")
        );
        assert_eq!(host_path(root, b"/"), PathBuf::from("/srv/rootfs"));
    }
}
