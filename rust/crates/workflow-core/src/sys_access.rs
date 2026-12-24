//! The port's two audited system calls (decision D-020): `access(2)` for
//! `os.access(path, os.F_OK | os.X_OK)` and `linkat(2)` for `os.link(src, dst)`.
//!
//! `shutil.which` (inside `workflow_forge.resolve_gh`) asks the kernel whether a candidate is
//! executable. Only `access(2)` answers that exactly: root's rules, ACLs and `noexec` mounts
//! included. Rust's standard library has no binding, and the crate has no `libc` dependency,
//! so this module declares the C symbols itself (the standard library already links the C
//! library). It is the crate's only `unsafe` code: the crate root denies `unsafe_code`, and
//! this module alone allows it. The Manager asks the same call whether a temporary directory can
//! be written (`os.access(path, os.W_OK | os.X_OK)`).
//!
//! This is plain `access(2)`, which checks the **real** user and group ids: Python's
//! `os.access(path, mode)` with `effective_ids=False` (the default). It is not
//! `faccessat(AT_EACCESS)`. As in `os.access`, the result is `== 0` and errno is ignored.
//!
//! CPython 3.14's `os.link(src, dst)` defaults to `follow_symlinks=True`, which on Linux is
//! `linkat(AT_FDCWD, src, AT_FDCWD, dst, AT_SYMLINK_FOLLOW)`: a symlink source links its
//! target. `std::fs::hard_link` links the symlink itself, so `link_follow` makes the call.

use std::ffi::{c_char, c_int, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::errors::WorkflowError;

/// `os.X_OK` on Linux (`F_OK` is 0, so `F_OK | X_OK` is 1). Any other target fails to compile
/// rather than passing a mode that may mean something else there.
#[cfg(target_os = "linux")]
const X_OK: c_int = 1;
#[cfg(target_os = "linux")]
const W_OK: c_int = 2;

/// `AT_FDCWD` and `AT_SYMLINK_FOLLOW` on Linux; any other target fails to compile.
#[cfg(target_os = "linux")]
const AT_FDCWD: c_int = -100;
#[cfg(target_os = "linux")]
const AT_SYMLINK_FOLLOW: c_int = 0x400;

extern "C" {
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn linkat(
        olddirfd: c_int,
        oldpath: *const c_char,
        newdirfd: c_int,
        newpath: *const c_char,
        flags: c_int,
    ) -> c_int;
}

/// `os.access(path, os.F_OK | os.X_OK)`. The path is converted first, so a NUL in it raises
/// Python's `ValueError("access: embedded null character in path")` before any system call, and
/// a truncated path never reaches the kernel.
pub fn executable(path: &Path) -> Result<bool, WorkflowError> {
    allowed(path, X_OK)
}

/// `os.access(path, os.W_OK | os.X_OK)`: for a directory, whether entries can be made in it.
pub fn writable_and_searchable(path: &Path) -> Result<bool, WorkflowError> {
    allowed(path, W_OK | X_OK)
}

fn allowed(path: &Path, mode: c_int) -> Result<bool, WorkflowError> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        WorkflowError::builtin("ValueError", "access: embedded null character in path")
    })?;
    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call; `access`
    // only reads it and keeps no reference, and the mode is a plain integer.
    let status = unsafe { access(c_path.as_ptr(), mode) };
    Ok(status == 0)
}

/// `os.link(src, dst)` with CPython's default `follow_symlinks=True`. The caller converts the
/// paths (and raises the NUL `ValueError`) and maps the error; errno is read straight after
/// the call.
pub(crate) fn link_follow(src: &CStr, dst: &CStr) -> std::io::Result<()> {
    // SAFETY: `src` and `dst` are valid NUL-terminated strings that outlive the call; `linkat`
    // only reads them and keeps no reference, and the descriptors and flags are plain integers.
    let status = unsafe {
        linkat(
            AT_FDCWD,
            src.as_ptr(),
            AT_FDCWD,
            dst.as_ptr(),
            AT_SYMLINK_FOLLOW,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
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

    #[test]
    fn a_directory_needs_both_bits_to_be_writable() {
        let dir = crate::testdir::TestDir::new("sys-writable");
        let root = std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m));
        for (mode, both) in [
            (0o700, true),
            (0o500, false),
            (0o200, false),
            (0o600, false),
        ] {
            std::fs::set_permissions(&*dir, std::fs::Permissions::from_mode(mode)).unwrap();
            // Root may write and search every directory.
            let expected = both || root.as_ref().is_ok_and(|uid| *uid == 0);
            assert_eq!(writable_and_searchable(&dir).unwrap(), expected, "{mode:o}");
        }
        std::fs::set_permissions(&*dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!writable_and_searchable(&dir.join("missing")).unwrap());
    }

    #[test]
    fn link_follow_links_the_target_like_os_link() {
        use std::os::unix::fs::MetadataExt;
        let dir = crate::testdir::TestDir::new("sys-link");
        let root: &Path = &dir;
        let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).unwrap();
        let target = root.join("target");
        std::fs::write(&target, b"journal").unwrap();
        let source = root.join("source");
        std::os::unix::fs::symlink(&target, &source).unwrap();
        let via_symlink = root.join("via-symlink");
        link_follow(&c(&source), &c(&via_symlink)).unwrap();
        let meta = std::fs::symlink_metadata(&via_symlink).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.ino(), std::fs::metadata(&target).unwrap().ino());
        let via_regular = root.join("via-regular");
        link_follow(&c(&target), &c(&via_regular)).unwrap();
        assert_eq!(std::fs::metadata(&via_regular).unwrap().ino(), meta.ino());
        let dangling = root.join("dangling");
        std::os::unix::fs::symlink(root.join("nowhere"), &dangling).unwrap();
        let err = link_follow(&c(&dangling), &c(&root.join("never"))).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(2));
        assert!(!root.join("never").exists());
    }
}
