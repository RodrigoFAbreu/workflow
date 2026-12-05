//! `os.access(path, os.F_OK | os.X_OK)`: the one `access(2)` call of the port (decision D-020).
//!
//! `shutil.which` (inside `workflow_forge.resolve_gh`) asks the kernel whether a candidate is
//! executable. Only `access(2)` answers that exactly: root's rules, ACLs and `noexec` mounts
//! included. Rust's standard library has no binding, and the crate has no `libc` dependency,
//! so this module declares the C symbol itself (the standard library already links the C
//! library). It is the crate's only `unsafe` code: the crate root denies `unsafe_code`, and
//! this module alone allows it.
//!
//! This is plain `access(2)`, which checks the **real** user and group ids: Python's
//! `os.access(path, mode)` with `effective_ids=False` (the default). It is not
//! `faccessat(AT_EACCESS)`. As in `os.access`, the result is `== 0` and errno is ignored.

use std::ffi::{c_char, c_int, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::errors::WorkflowError;

/// `os.X_OK` on Linux (`F_OK` is 0, so `F_OK | X_OK` is 1). Any other target fails to compile
/// rather than passing a mode that may mean something else there.
#[cfg(target_os = "linux")]
const X_OK: c_int = 1;

extern "C" {
    fn access(path: *const c_char, mode: c_int) -> c_int;
}

/// `os.access(path, os.F_OK | os.X_OK)`. The path is converted first, so a NUL in it raises
/// Python's `ValueError("access: embedded null character in path")` before any system call, and
/// a truncated path never reaches the kernel.
pub fn executable(path: &Path) -> Result<bool, WorkflowError> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        WorkflowError::builtin("ValueError", "access: embedded null character in path")
    })?;
    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call; `access`
    // only reads it and keeps no reference, and the mode is a plain integer.
    let status = unsafe { access(c_path.as_ptr(), X_OK) };
    Ok(status == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn answers_like_os_access() {
        let dir = crate::testdir::TestDir::new("sys-access");
        let root: &Path = &dir;
        let exe = root.join("exe");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plain = root.join("plain");
        std::fs::write(&plain, b"x").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        let dangling = root.join("dangling");
        std::os::unix::fs::symlink(root.join("nowhere"), &dangling).unwrap();
        assert!(executable(&exe).unwrap());
        assert!(!executable(&plain).unwrap());
        // a searchable directory is X_OK for access(2) (shutil.which rejects it with isdir)
        assert!(executable(root).unwrap());
        assert!(!executable(&root.join("missing")).unwrap());
        assert!(executable(&link).unwrap());
        assert!(!executable(&dangling).unwrap());
        let err = executable(Path::new("a\0b")).unwrap_err();
        assert_eq!(err.class(), "ValueError");
        assert_eq!(err.message(), "access: embedded null character in path");
    }
}
