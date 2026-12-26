//! Python's `os`, `errno` and `pathlib` behaviours that file-IO code reproduces
//! (port slice 3d): `str(OSError)` with its errno subclass and filenames,
//! `pathlib` path normalisation, `Path.parent`, `Path.mkdir(parents=True,
//! exist_ok=True)`, `Path.unlink(missing_ok=True)`, `errno.errorcode`.
//!
//! The reference is CPython 3.14 on Linux (glibc `strerror` texts: Rust's
//! `io::Error` display uses the same `strerror_r`, so the text is taken from
//! it and the ` (os error N)` suffix dropped).

use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::errors::{Attr, WorkflowError, DOMAIN_REFUSAL};
use crate::state_reader::{py_path_str, py_repr_path};

/// `os.O_NOFOLLOW` on x86_64 Linux (`0o400000`), as in `temp.rs`.
pub const O_NOFOLLOW: i32 = 0o400000;
// `O_NOFOLLOW` is 0o400000 on x86_64 Linux only (it is `O_LARGEFILE` on aarch64); the project
// targets nothing else, and libc is not a dependency.
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("O_NOFOLLOW is hard-coded for x86_64 Linux");

/// `errno.EAGAIN` (also `EWOULDBLOCK`): what `flock(LOCK_NB)` reports on contention.
pub const EAGAIN: i32 = 11;
/// `errno.ELOOP`.
pub const ELOOP: i32 = 40;
/// `errno.EMLINK`.
pub const EMLINK: i32 = 31;
/// `errno.EEXIST`.
pub const EEXIST: i32 = 17;

/// `errno.errorcode` on Linux (CPython 3.14): errno to its first name.
pub const ERRNO_NAMES: &[(i32, &str)] = &[
    (1, "EPERM"),
    (2, "ENOENT"),
    (3, "ESRCH"),
    (4, "EINTR"),
    (5, "EIO"),
    (6, "ENXIO"),
    (7, "E2BIG"),
    (8, "ENOEXEC"),
    (9, "EBADF"),
    (10, "ECHILD"),
    (11, "EAGAIN"),
    (12, "ENOMEM"),
    (13, "EACCES"),
    (14, "EFAULT"),
    (15, "ENOTBLK"),
    (16, "EBUSY"),
    (17, "EEXIST"),
    (18, "EXDEV"),
    (19, "ENODEV"),
    (20, "ENOTDIR"),
    (21, "EISDIR"),
    (22, "EINVAL"),
    (23, "ENFILE"),
    (24, "EMFILE"),
    (25, "ENOTTY"),
    (26, "ETXTBSY"),
    (27, "EFBIG"),
    (28, "ENOSPC"),
    (29, "ESPIPE"),
    (30, "EROFS"),
    (31, "EMLINK"),
    (32, "EPIPE"),
    (33, "EDOM"),
    (34, "ERANGE"),
    (35, "EDEADLOCK"),
    (36, "ENAMETOOLONG"),
    (37, "ENOLCK"),
    (38, "ENOSYS"),
    (39, "ENOTEMPTY"),
    (40, "ELOOP"),
    (42, "ENOMSG"),
    (43, "EIDRM"),
    (44, "ECHRNG"),
    (45, "EL2NSYNC"),
    (46, "EL3HLT"),
    (47, "EL3RST"),
    (48, "ELNRNG"),
    (49, "EUNATCH"),
    (50, "ENOCSI"),
    (51, "EL2HLT"),
    (52, "EBADE"),
    (53, "EBADR"),
    (54, "EXFULL"),
    (55, "ENOANO"),
    (56, "EBADRQC"),
    (57, "EBADSLT"),
    (59, "EBFONT"),
    (60, "ENOSTR"),
    (61, "ENODATA"),
    (62, "ETIME"),
    (63, "ENOSR"),
    (64, "ENONET"),
    (65, "ENOPKG"),
    (66, "EREMOTE"),
    (67, "ENOLINK"),
    (68, "EADV"),
    (69, "ESRMNT"),
    (70, "ECOMM"),
    (71, "EPROTO"),
    (72, "EMULTIHOP"),
    (73, "EDOTDOT"),
    (74, "EBADMSG"),
    (75, "EOVERFLOW"),
    (76, "ENOTUNIQ"),
    (77, "EBADFD"),
    (78, "EREMCHG"),
    (79, "ELIBACC"),
    (80, "ELIBBAD"),
    (81, "ELIBSCN"),
    (82, "ELIBMAX"),
    (83, "ELIBEXEC"),
    (84, "EILSEQ"),
    (85, "ERESTART"),
    (86, "ESTRPIPE"),
    (87, "EUSERS"),
    (88, "ENOTSOCK"),
    (89, "EDESTADDRREQ"),
    (90, "EMSGSIZE"),
    (91, "EPROTOTYPE"),
    (92, "ENOPROTOOPT"),
    (93, "EPROTONOSUPPORT"),
    (94, "ESOCKTNOSUPPORT"),
    (95, "ENOTSUP"),
    (96, "EPFNOSUPPORT"),
    (97, "EAFNOSUPPORT"),
    (98, "EADDRINUSE"),
    (99, "EADDRNOTAVAIL"),
    (100, "ENETDOWN"),
    (101, "ENETUNREACH"),
    (102, "ENETRESET"),
    (103, "ECONNABORTED"),
    (104, "ECONNRESET"),
    (105, "ENOBUFS"),
    (106, "EISCONN"),
    (107, "ENOTCONN"),
    (108, "ESHUTDOWN"),
    (109, "ETOOMANYREFS"),
    (110, "ETIMEDOUT"),
    (111, "ECONNREFUSED"),
    (112, "EHOSTDOWN"),
    (113, "EHOSTUNREACH"),
    (114, "EALREADY"),
    (115, "EINPROGRESS"),
    (116, "ESTALE"),
    (117, "EUCLEAN"),
    (118, "ENOTNAM"),
    (119, "ENAVAIL"),
    (120, "EISNAM"),
    (121, "EREMOTEIO"),
    (122, "EDQUOT"),
    (123, "ENOMEDIUM"),
    (124, "EMEDIUMTYPE"),
    (125, "ECANCELED"),
    (126, "ENOKEY"),
    (127, "EKEYEXPIRED"),
    (128, "EKEYREVOKED"),
    (129, "EKEYREJECTED"),
    (130, "EOWNERDEAD"),
    (131, "ENOTRECOVERABLE"),
    (132, "ERFKILL"),
    (133, "EHWPOISON"),
];

/// `errno.errorcode.get(errno, str(errno))`.
pub fn errno_name(errno: i32) -> String {
    ERRNO_NAMES
        .iter()
        .find(|(n, _)| *n == errno)
        .map(|(_, name)| (*name).to_owned())
        .unwrap_or_else(|| errno.to_string())
}

/// The `OSError` subclass CPython picks for an errno (`OSError(errno, msg)`).
pub fn oserror_class(errno: i32) -> &'static str {
    match errno {
        11 | 114 | 115 => "BlockingIOError",
        10 => "ChildProcessError",
        32 | 108 => "BrokenPipeError",
        103 => "ConnectionAbortedError",
        111 => "ConnectionRefusedError",
        104 => "ConnectionResetError",
        17 => "FileExistsError",
        2 => "FileNotFoundError",
        21 => "IsADirectoryError",
        20 => "NotADirectoryError",
        4 => "InterruptedError",
        1 | 13 => "PermissionError",
        3 => "ProcessLookupError",
        110 => "TimeoutError",
        _ => "OSError",
    }
}

/// `os.strerror(errno)`.
pub fn strerror(errno: i32) -> String {
    let text = io::Error::from_raw_os_error(errno).to_string();
    match text.rfind(" (os error") {
        Some(i) => text[..i].to_owned(),
        None => text,
    }
}

/// `str(exc)` of the `OSError` an `os` call raised: `[Errno N] strerror`, then
/// `: 'filename'` and, for `os.link`/`os.rename`/`os.replace`, ` -> 'filename2'`.
/// The filenames are the `str` of the `Path` (or `str`) the call received.
pub fn oserror_text(err: &io::Error, filename: Option<&Path>, filename2: Option<&Path>) -> String {
    let mut out = match err.raw_os_error() {
        Some(errno) => format!("[Errno {errno}] {}", strerror(errno)),
        // `tempfile.gettempdir()` names the folders that it tried in the text itself.
        None if err.kind() == io::ErrorKind::NotFound => return format!("[Errno 2] {err}"),
        None => err.to_string(),
    };
    if let Some(f) = filename {
        out.push_str(": ");
        out.push_str(&py_repr_path(f));
        if let Some(g) = filename2 {
            out.push_str(" -> ");
            out.push_str(&py_repr_path(g));
        }
    }
    out
}

/// The exception an `os` call raised for `err`: the errno's `OSError` subclass and its text.
pub fn oserror(
    err: &io::Error,
    filename: Option<&Path>,
    filename2: Option<&Path>,
) -> WorkflowError {
    let missing = err.kind() == io::ErrorKind::NotFound;
    let errno = err.raw_os_error().unwrap_or(if missing { 2 } else { 0 });
    let text = oserror_text(err, filename, filename2);
    let mut raised = WorkflowError::builtin(oserror_class(errno), text);
    if crate::entropy::is_no_random(err) {
        // Python raised nothing here, so no `except Exception` may turn it into a value.
        raised.set_attr(DOMAIN_REFUSAL, Attr::Str(String::new()));
    }
    raised
}

/// An `io::Error` carrying only an errno (what `flock(LOCK_NB)` raises on contention).
pub fn errno_error(errno: i32) -> io::Error {
    io::Error::from_raw_os_error(errno)
}

/// True when `err` has the errno of `FileNotFoundError`.
pub fn is_not_found(err: &io::Error) -> bool {
    err.raw_os_error() == Some(2)
}

/// True when `err` has the errno of `FileExistsError`.
pub fn is_exists(err: &io::Error) -> bool {
    err.raw_os_error() == Some(EEXIST)
}

fn normalized_bytes(path: &Path) -> Vec<u8> {
    let raw = path.as_os_str().as_bytes();
    let slashes = raw.iter().take_while(|b| **b == b'/').count();
    let mut out: Vec<u8> = match slashes {
        0 => Vec::new(),
        2 => b"//".to_vec(),
        _ => b"/".to_vec(),
    };
    let parts: Vec<&[u8]> = raw
        .split(|b| *b == b'/')
        .filter(|p| !p.is_empty() && *p != b".")
        .collect();
    out.extend(parts.join(&b'/'));
    if out.is_empty() {
        out.push(b'.');
    }
    out
}

/// `Path(p)`: the path as pathlib spells it (`.` and empty parts dropped, a
/// double leading slash kept, the empty path `.`).
pub fn py_normalize(path: &Path) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from_vec(normalized_bytes(path)))
}

/// `Path(base) / rel`: an absolute `rel` replaces the base.
pub fn py_join(base: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().as_bytes().first() == Some(&b'/') {
        return py_normalize(rel);
    }
    let mut joined = normalized_bytes(base);
    if !joined.ends_with(b"/") {
        joined.push(b'/'); // a root base (`/`, `//`) already ends in its separator
    }
    joined.extend_from_slice(rel.as_os_str().as_bytes());
    py_normalize(Path::new(&std::ffi::OsString::from_vec(joined)))
}

/// `Path.parent` of a normalised path: `.` for a bare name, the root for the root.
pub fn py_parent(path: &Path) -> PathBuf {
    let b = normalized_bytes(path);
    if b == b"." || b == b"/" || b == b"//" {
        return PathBuf::from(std::ffi::OsString::from_vec(b));
    }
    match b.iter().rposition(|c| *c == b'/') {
        None => PathBuf::from("."),
        Some(0) => PathBuf::from("/"),
        Some(1) if b.starts_with(b"//") => PathBuf::from("//"),
        Some(i) => PathBuf::from(std::ffi::OsString::from_vec(b[..i].to_vec())),
    }
}

/// `Path.name` of a normalised path (`""` for the root and for `.`).
pub fn py_name(path: &Path) -> String {
    let b = normalized_bytes(path);
    if b == b"." || b == b"/" || b == b"//" {
        return String::new();
    }
    let name = match b.iter().rposition(|c| *c == b'/') {
        None => &b[..],
        Some(i) => &b[i + 1..],
    };
    String::from_utf8_lossy(name).into_owned()
}

/// `str(Path(p))` (a non-UTF-8 byte shown as its surrogate escape).
pub fn path_text(path: &Path) -> String {
    py_path_str(path)
}

/// `Path.mkdir(mode=0o777, parents=True, exist_ok=True)`, CPython 3.14's algorithm:
/// `os.mkdir`; on `FileNotFoundError` make the parent the same way then retry
/// without `parents`; on any other `OSError` it is fine only when the path is
/// already a directory (followed through symlinks).
pub fn mkdir_parents_exist_ok(path: &Path) -> Result<(), WorkflowError> {
    mkdir_inner(&py_normalize(path), true, true)
}

fn mkdir_inner(path: &Path, parents: bool, exist_ok: bool) -> Result<(), WorkflowError> {
    crate::pyfmt::conv::refuse_nul_path(path, Some("mkdir"))?;
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if is_not_found(&e) => {
            let parent = py_parent(path);
            if !parents || parent == path {
                return Err(oserror(&e, Some(path), None));
            }
            mkdir_inner(&parent, true, true)?;
            mkdir_inner(path, false, exist_ok)
        }
        Err(e) => {
            if !exist_ok || !fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false) {
                return Err(oserror(&e, Some(path), None));
            }
            Ok(())
        }
    }
}

/// `Path.unlink(missing_ok=True)`.
pub fn unlink_missing_ok(path: &Path) -> Result<(), WorkflowError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if is_not_found(&e) => Ok(()),
        Err(e) => Err(oserror(&e, Some(path), None)),
    }
}

/// `shutil.rmtree(path, ignore_errors=True)` of a `Path` (`pyfmt::rmtree`): removes a real
/// directory tree and never raises. A symbolic link, a regular file and an absent path are left
/// alone (`rmtree` refuses them and `ignore_errors` swallows the refusal); inside the tree every
/// failure is skipped and the removal carries on with the siblings.
///
/// A tree that stays because `/proc` is missing is told at the end ([`left_note`]).
pub fn rmtree_ignore_errors(path: &Path) {
    super::rmtree::rmtree_ignore_errors(path);
}

/// One line about every tree that [`rmtree_ignore_errors`] left because `/proc` is missing, for
/// the end of a program.
pub fn left_note() -> Option<String> {
    super::rmtree::left_note()
}

/// Why `Path.read_bytes()` failed: `open()` itself (the error carries the
/// filename) or the later `read()` (it does not).
#[derive(Debug)]
pub struct ReadFail {
    pub err: io::Error,
    pub at_open: bool,
}

impl ReadFail {
    /// `str(exc)` of the failure.
    pub fn text(&self, path: &Path) -> String {
        oserror_text(&self.err, self.at_open.then_some(path), None)
    }

    /// The exception, class and text.
    pub fn exception(&self, path: &Path) -> WorkflowError {
        // `open()` refuses a NUL before any system call: `ValueError`, not an `OSError`
        if let Err(e) = crate::pyfmt::conv::refuse_nul_path(path, None) {
            return e;
        }
        let errno = self.err.raw_os_error().unwrap_or(0);
        WorkflowError::builtin(oserror_class(errno), self.text(path))
    }
}

/// `Path.read_bytes()`: `open(path, "rb")` then `read()`. A directory fails at
/// `open` with `IsADirectoryError` (CPython's `FileIO` checks `fstat`).
pub fn read_bytes(path: &Path) -> Result<Vec<u8>, ReadFail> {
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|err| ReadFail { err, at_open: true })?;
    if file.metadata().map(|m| m.is_dir()).unwrap_or(false) {
        return Err(ReadFail {
            err: io::Error::from_raw_os_error(21),
            at_open: true,
        });
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|err| ReadFail {
        err,
        at_open: false,
    })?;
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Slice 2b-i: the `os.path` / `pathlib` / `shutil` behaviours the fingerprint IO
// functions use (`workflow_fingerprint.py`, Workflow 2.29.17, CPython 3.14).
// ---------------------------------------------------------------------------

/// `repr(exc)` of an `OSError` raised by a system call: `Class(errno, 'strerror')`
/// (the filenames are attributes, not part of `args`).
pub fn oserror_repr(err: &io::Error) -> String {
    let errno = err.raw_os_error().unwrap_or(0);
    format!(
        "{}({errno}, {})",
        oserror_class(errno),
        crate::pyfmt::py_repr_str(&strerror(errno))
    )
}

/// `Path.is_symlink()` (`os.path.islink`): any error is `False`.
pub fn py_is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(py_normalize(path))
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// `Path.is_dir()` (`os.path.isdir`, symlinks followed): any error is `False`.
pub fn py_is_dir(path: &Path) -> bool {
    fs::metadata(py_normalize(path))
        .map(|m| m.is_dir())
        .unwrap_or(false)
}

/// `Path.is_file()` (`os.path.isfile`, symlinks followed): any error is `False`.
pub fn py_is_file(path: &Path) -> bool {
    fs::metadata(py_normalize(path))
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// `Path.exists()` (`os.path.exists`, symlinks followed): any error is `False`.
// TODO(rust-post-port): DIV-EXISTS-AUTOMOUNT (issue #360): `std::fs::metadata` is `statx(2)` with
// flags 0, where CPython's `stat(2)` never triggers an automount of the final component; the
// same holds for `py_is_dir`, `py_is_file` and (to check) `py_is_symlink`.
pub fn py_exists(path: &Path) -> bool {
    fs::metadata(py_normalize(path)).is_ok()
}

/// `os.path.realpath(path)` (`Path.resolve()`, non-strict), CPython 3.14's
/// algorithm: each component is resolved with `lstat`/`readlink`, an error or a
/// symlink loop leaves the component as it is, `..` is applied to the already
/// resolved prefix. A relative path starts at the current directory.
pub fn py_realpath(path: &Path) -> Result<PathBuf, WorkflowError> {
    realpath_impl(normalized_bytes(path), false)
}

/// `os.path.realpath(path, strict=os.path.ALLOW_MISSING)`: like [`py_realpath`], but only a
/// missing component (`FileNotFoundError`) is tolerated. A symlink loop (`ELOOP`), a component
/// that is not a directory but has more path after it (`ENOTDIR`) and any other `lstat` or
/// `readlink` failure raise the `OSError`, naming the path resolved so far.
pub fn py_realpath_allow_missing(path: &Path) -> Result<PathBuf, WorkflowError> {
    realpath_impl(path.as_os_str().as_bytes().to_vec(), true)
}

/// `posixpath.realpath(filename, strict=...)` on the bytes as given: the components are split at
/// every `/` and an empty one still counts as a part after a non-directory (`ENOTDIR`).
fn realpath_impl(filename: Vec<u8>, allow_missing: bool) -> Result<PathBuf, WorkflowError> {
    use std::collections::HashMap;
    let strict_error = |errno: i32, at: &[u8]| {
        oserror(
            &io::Error::from_raw_os_error(errno),
            Some(Path::new(&std::ffi::OsString::from_vec(at.to_vec()))),
            None,
        )
    };
    let mut rest: Vec<Option<Vec<u8>>> = filename
        .split(|b| *b == b'/')
        .rev()
        .map(|p| Some(p.to_vec()))
        .collect();
    let mut part_count = rest.len();
    let mut current: Vec<u8> = if filename.first() == Some(&b'/') {
        b"/".to_vec()
    } else {
        // `os.getcwd()` raises (no filename) when the working directory is gone.
        std::env::current_dir()
            .map(|d| d.into_os_string().into_vec())
            .map_err(|e| oserror(&e, None, None))?
    };
    let mut seen: HashMap<Vec<u8>, Option<Vec<u8>>> = HashMap::new();
    while part_count > 0 {
        let Some(name) = rest.pop().expect("part_count tracks the stack") else {
            // A symlink target is fully resolved: remember it for the link's own path.
            let link = rest
                .pop()
                .flatten()
                .expect("a link path follows its marker");
            seen.insert(link, Some(current.clone()));
            continue;
        };
        part_count -= 1;
        if name.is_empty() || name == b"." {
            continue;
        }
        if name == b".." {
            let cut = current.iter().rposition(|b| *b == b'/').unwrap_or(0);
            current.truncate(cut);
            if current.is_empty() {
                current.push(b'/');
            }
            continue;
        }
        let mut newpath = current.clone();
        if newpath != b"/" {
            newpath.push(b'/');
        }
        newpath.extend_from_slice(&name);
        // `os.lstat` refuses a NUL before any system call, and `realpath` does not
        // catch it (only `OSError` is ignored in the non-strict mode).
        if newpath.contains(&0) {
            return Err(WorkflowError::builtin(
                "ValueError",
                "lstat: embedded null character in path",
            ));
        }
        let as_path = || PathBuf::from(std::ffi::OsString::from_vec(newpath.clone()));
        let meta = match fs::symlink_metadata(as_path()) {
            Ok(m) => m,
            Err(e) => {
                if allow_missing && e.raw_os_error() != Some(2) {
                    return Err(oserror(&e, Some(&as_path()), None));
                }
                current = newpath;
                continue;
            }
        };
        let is_link = meta.file_type().is_symlink();
        if !is_link {
            if allow_missing && part_count > 0 && !meta.is_dir() {
                return Err(strict_error(20, &newpath));
            }
            current = newpath;
            continue;
        }
        if let Some(known) = seen.get(&newpath) {
            match known {
                Some(done) => current = done.clone(),
                None if allow_missing => return Err(strict_error(ELOOP, &newpath)),
                None => current = newpath, // a loop: left as it is (non-strict)
            }
            continue;
        }
        let target = match fs::read_link(as_path()) {
            Ok(t) => t,
            Err(e) => {
                if allow_missing && e.raw_os_error() != Some(2) {
                    return Err(oserror(&e, Some(&as_path()), None));
                }
                current = newpath;
                continue;
            }
        };
        let target = target.into_os_string().into_vec();
        if target.first() == Some(&b'/') {
            current = b"/".to_vec();
        }
        seen.insert(newpath.clone(), None);
        rest.push(Some(newpath));
        rest.push(None);
        let parts: Vec<Vec<u8>> = target.split(|b| *b == b'/').map(<[u8]>::to_vec).collect();
        part_count += parts.len();
        rest.extend(parts.into_iter().rev().map(Some));
    }
    Ok(PathBuf::from(std::ffi::OsString::from_vec(current)))
}

/// The code points of a surrogate-escaped `str` made from OS bytes: UTF-8
/// characters as they are, each undecodable byte as `U+DC00 + byte`.
pub fn str_units(mut bytes: &[u8]) -> Vec<u32> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(t) => {
                out.extend(t.chars().map(|c| c as u32));
                break;
            }
            Err(e) => {
                let (good, rest) = bytes.split_at(e.valid_up_to());
                out.extend(std::str::from_utf8(good).unwrap().chars().map(|c| c as u32));
                let bad = e.error_len().unwrap_or(rest.len());
                out.extend(rest[..bad].iter().map(|b| 0xdc00 + u32::from(*b)));
                bytes = &rest[bad..];
            }
        }
    }
    out
}

/// The path whose `str` has these code points (U+DC80..U+DCFF stand for the raw bytes
/// 0x80..0xFF): the inverse of [`str_units`], for showing a key with [`crate::state_reader::py_repr_path`].
pub fn units_path(units: &[u32]) -> PathBuf {
    let mut bytes = Vec::new();
    for u in units {
        match *u {
            0xdc80..=0xdcff => bytes.push((*u - 0xdc00) as u8),
            u => {
                let c = char::from_u32(u).unwrap_or('\u{fffd}');
                let mut buf = [0u8; 4];
                bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

/// The key `sorted()` orders `Path` objects by: the tuple of the components'
/// code points (`Path.__lt__` compares `str(path).split("/")`).
pub fn py_path_sort_key(path: &Path) -> Vec<Vec<u32>> {
    normalized_bytes(path)
        .split(|b| *b == b'/')
        .map(str_units)
        .collect()
}

/// `os.scandir(path)` as a list of entry names: the error names `path`.
/// Iteration errors after the open are not reproduced (none occurs on a directory that opened).
pub fn scandir_names(path: &Path) -> Result<Vec<std::ffi::OsString>, WorkflowError> {
    let entries = fs::read_dir(py_normalize(path)).map_err(|e| oserror(&e, Some(path), None))?;
    Ok(entries.flatten().map(|e| e.file_name()).collect())
}

/// `Path.rglob("*")`, as paths relative to `dir`: every entry below `dir`, the
/// symlinks themselves included but never followed into. A directory that
/// cannot be listed is skipped without an error (pathlib's globber ignores `OSError`).
pub fn py_rglob_star(dir: &Path) -> Vec<PathBuf> {
    fn walk(base: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
        let here = py_join(base, rel);
        let Ok(entries) = fs::read_dir(&here) else {
            return;
        };
        for entry in entries.flatten() {
            let child = py_join(rel, Path::new(&entry.file_name()));
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push(child.clone());
            if is_dir {
                walk(base, &child, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&py_normalize(dir), Path::new("."), &mut out);
    out
}

/// Why `Path.read_text()` failed.
#[derive(Debug)]
pub enum ReadTextFail {
    /// The `OSError` of `open()` or `read()`.
    Os(ReadFail),
    /// The strict UTF-8 decode (`UnicodeDecodeError`).
    Decode(crate::pyfmt::Utf8DecodeError),
}

/// `Path.read_text()`: strict UTF-8, then universal newlines.
pub fn read_text(path: &Path) -> Result<String, ReadTextFail> {
    let bytes = read_bytes(path).map_err(ReadTextFail::Os)?;
    crate::pyfmt::decode_text_mode(&bytes).map_err(ReadTextFail::Decode)
}

/// `Path.write_text(text)`: the file is created `0o666` (less the umask) or
/// truncated, symlinks followed. An `open` error names the path, a `write` error does not.
pub fn write_text(path: &Path, text: &str) -> Result<(), WorkflowError> {
    write_bytes(path, text.as_bytes())
}

/// `Path.write_bytes(data)`: `open(path, "wb")` (created `0o666` less the umask, truncated,
/// symlinks followed), then `write`. An `open` error names the path, a `write` error does not.
pub fn write_bytes(path: &Path, data: &[u8]) -> Result<(), WorkflowError> {
    use std::io::Write;
    crate::pyfmt::conv::refuse_nul_path(path, None)?;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o666)
        .open(py_normalize(path))
        .map_err(|e| oserror(&e, Some(path), None))?;
    file.write_all(data).map_err(|e| oserror(&e, None, None))
}

/// `Path.mkdir()` (no `parents`, no `exist_ok`): `os.mkdir(path, 0o777)`.
pub fn mkdir_plain(path: &Path) -> Result<(), WorkflowError> {
    mkdir_inner(&py_normalize(path), false, false)
}

/// `Path.mkdir(parents=True)` (no `exist_ok`).
pub fn mkdir_parents(path: &Path) -> Result<(), WorkflowError> {
    mkdir_inner(&py_normalize(path), true, false)
}

/// `Path.read_text(errors="replace")`: undecodable bytes become U+FFFD (one per maximal
/// invalid subpart), then universal newlines. Only the `open`/`read` `OSError` can fail.
pub fn read_text_replace(path: &Path) -> Result<String, ReadFail> {
    let bytes = read_bytes(path)?;
    Ok(crate::pyfmt::decode_text_mode_replace(&bytes))
}

/// One `os.walk` step (top-down, `followlinks=False`) over `dir`: the names `scandir` lists,
/// split by `DirEntry.is_dir()` (a symlink to a directory is a directory name, never
/// descended into) in listing order. `None` when the directory cannot be scanned: `os.walk`
/// ignores that (`onerror=None`) and goes on.
pub fn walk_scan(dir: &Path) -> Option<(Vec<std::ffi::OsString>, Vec<std::ffi::OsString>)> {
    let entries = fs::read_dir(py_normalize(dir)).ok()?;
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let is_dir = match entry.file_type() {
            Ok(t) if t.is_dir() => true,
            Ok(t) if t.is_symlink() => fs::metadata(entry.path())
                .map(|m| m.is_dir())
                .unwrap_or(false),
            _ => false,
        };
        if is_dir {
            dirs.push(entry.file_name());
        } else {
            files.push(entry.file_name());
        }
    }
    Some((dirs, files))
}

/// `repr(exc)` of an `OSError` that only its class and `str()` survive of (a
/// [`WorkflowError`] from an `os` or `shutil` call): `Class(errno, 'strerror')` for an error
/// with an errno (the filenames are not in the repr), `Class('message')` for one without
/// (`shutil.Error`'s list, `SameFileError`), and the `OSError` `shutil.rmtree` makes for a
/// symbolic link (`str` `[Errno None] None: 'path'`, `args` the one message).
pub fn exception_repr(e: &WorkflowError) -> String {
    let class = e.class();
    let message = e.message();
    if let Some(rest) = message.strip_prefix("[Errno ") {
        if let Some((num, tail)) = rest.split_once("] ") {
            if num == "None" {
                return format!(
                    "{class}({})",
                    crate::pyfmt::py_repr_str("Cannot call rmtree on a symbolic link")
                );
            }
            if let Ok(errno) = num.parse::<i64>() {
                let strerror = tail.split(": ").next().unwrap_or(tail);
                return format!("{class}({errno}, {})", crate::pyfmt::py_repr_str(strerror));
            }
        }
    }
    if class == "Error" {
        // `shutil.Error(errors)`: the one argument is the list, its `str` is the message
        return format!("{class}({message})");
    }
    format!("{class}({})", crate::pyfmt::py_repr_str(message))
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn the_repr_of_an_os_error_drops_its_filenames() {
        let e = oserror(
            &io::Error::from_raw_os_error(2),
            Some(Path::new("a")),
            Some(Path::new("b")),
        );
        assert_eq!(
            exception_repr(&e),
            "FileNotFoundError(2, 'No such file or directory')"
        );
        let e = oserror(
            &io::Error::from_raw_os_error(39),
            Some(Path::new("a")),
            None,
        );
        assert_eq!(exception_repr(&e), "OSError(39, 'Directory not empty')");
        let e = oserror(&io::Error::from_raw_os_error(13), None, None);
        assert_eq!(
            exception_repr(&e),
            "PermissionError(13, 'Permission denied')"
        );
        let link = WorkflowError::builtin("OSError", "[Errno None] None: 'p'");
        assert_eq!(
            exception_repr(&link),
            "OSError('Cannot call rmtree on a symbolic link')"
        );
        let collected = WorkflowError::stdlib("Error", "[('a', 'b', 'why')]");
        assert_eq!(exception_repr(&collected), "Error([('a', 'b', 'why')])");
        let same = WorkflowError::stdlib("SameFileError", "'a' and 'b' are the same file");
        assert_eq!(
            exception_repr(&same),
            "SameFileError(\"'a' and 'b' are the same file\")"
        );
    }

    /// `Path` equality compares components (`//a/b == /a/b`), so path text is compared as bytes.
    fn same(path: PathBuf, want: &str) {
        assert_eq!(path.as_os_str().as_bytes(), want.as_bytes());
    }

    #[test]
    fn join_keeps_a_root_base_as_pathlib_does() {
        same(py_join(Path::new("/"), Path::new("a/b")), "/a/b");
        same(py_join(Path::new("//"), Path::new("a")), "//a");
        same(py_join(Path::new("//x"), Path::new("a")), "//x/a");
        same(py_join(Path::new("///x"), Path::new("a")), "/x/a");
        same(py_join(Path::new("r"), Path::new("a")), "r/a");
    }

    #[test]
    fn errno_names_and_classes() {
        assert_eq!(errno_name(13), "EACCES");
        assert_eq!(errno_name(11), "EAGAIN");
        assert_eq!(errno_name(35), "EDEADLOCK");
        assert_eq!(errno_name(99999), "99999");
        assert_eq!(oserror_class(17), "FileExistsError");
        assert_eq!(oserror_class(11), "BlockingIOError");
        assert_eq!(oserror_class(40), "OSError");
    }

    #[test]
    fn texts_follow_cpython() {
        let e = io::Error::from_raw_os_error(2);
        assert_eq!(
            oserror_text(&e, Some(Path::new("/a/./b")), Some(Path::new("c//d"))),
            "[Errno 2] No such file or directory: '/a/b' -> 'c/d'"
        );
        assert_eq!(
            oserror_text(&errno_error(EAGAIN), None, None),
            "[Errno 11] Resource temporarily unavailable"
        );
    }

    #[test]
    fn pathlib_shapes() {
        same(py_join(Path::new("."), Path::new("a/b")), "a/b");
        same(py_join(Path::new("/r/"), Path::new("a/./b")), "/r/a/b");
        same(py_join(Path::new("/r"), Path::new("/abs")), "/abs");
        same(py_join(Path::new("/r"), Path::new("//abs")), "//abs");
        same(py_parent(Path::new("a/b")), "a");
        same(py_parent(Path::new("b")), ".");
        same(py_parent(Path::new("/b")), "/");
        same(py_parent(Path::new("/")), "/");
        same(py_parent(Path::new("")), ".");
        same(py_parent(Path::new("//a")), "//");
        same(py_parent(Path::new("//")), "//");
        same(py_parent(Path::new("///a")), "/");
        assert_eq!(py_name(Path::new("/x/.f.json")), ".f.json");
        assert_eq!(py_name(Path::new("/")), "");
    }

    #[test]
    fn rmtree_leaves_links_and_files_alone() {
        let dir = std::env::temp_dir().join(format!("wc-pyos-rm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("t/sub")).unwrap();
        fs::write(dir.join("t/sub/f"), "x").unwrap();
        fs::write(dir.join("file"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("t"), dir.join("link")).unwrap();
        rmtree_ignore_errors(&dir.join("link"));
        rmtree_ignore_errors(&dir.join("file"));
        rmtree_ignore_errors(&dir.join("absent"));
        assert!(dir.join("t/sub/f").exists() && dir.join("file").exists());
        rmtree_ignore_errors(&dir.join("t"));
        assert!(!dir.join("t").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rmtree_keeps_an_empty_directory_it_cannot_open() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wc-pyos-rm-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for mode in [0o000, 0o100, 0o200, 0o300] {
            fs::create_dir_all(dir.join("top/e")).unwrap();
            fs::set_permissions(dir.join("top/e"), fs::Permissions::from_mode(mode)).unwrap();
            rmtree_ignore_errors(&dir.join("top"));
            assert!(
                dir.join("top/e").exists(),
                "mode {mode:o}: CPython keeps it"
            );
            fs::set_permissions(dir.join("top/e"), fs::Permissions::from_mode(0o700)).unwrap();
            fs::remove_dir_all(dir.join("top")).unwrap();
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rmtree_reads_the_path_as_pathlib_does() {
        let dir = std::env::temp_dir().join(format!("wc-pyos-rm-norm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("t")).unwrap();
        fs::write(dir.join("t/f"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("t"), dir.join("l")).unwrap();
        let slash = PathBuf::from(format!("{}/l/", dir.display()));
        rmtree_ignore_errors(&slash); // `Path("l/")` is the symlink `l`
        assert!(dir.join("t/f").exists());
        fs::create_dir_all(dir.join("d")).unwrap();
        rmtree_ignore_errors(&PathBuf::from(format!("{}/d/.", dir.display())));
        assert!(!dir.join("d").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wc-pyos-2b1-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn realpath_refuses_an_embedded_nul_like_cpython() {
        // CPython 3.14: os.path.realpath('/a\x00b') and every other path holding a
        // NUL in a part it reaches raise ValueError('lstat: embedded null
        // character in path'), absent prefix or not.
        for raw in [
            &b"/a\x00b"[..],
            b"a\x00b",
            b"/nonexistent/a\x00b",
            b"/nonexistent/x/../a\x00",
            b"a\x00/..",
            b".\x00",
            b"/\x00",
        ] {
            let path = PathBuf::from(std::ffi::OsString::from_vec(raw.to_vec()));
            let err = py_realpath(&path).unwrap_err();
            assert_eq!(
                err.frame_text(),
                "ValueError: lstat: embedded null character in path",
                "{raw:?}"
            );
        }
    }

    #[test]
    fn realpath_follows_links_like_cpython() {
        use std::os::unix::fs::symlink;
        let dir = fs::canonicalize(scratch("realpath")).unwrap();
        fs::create_dir_all(dir.join("real/sub")).unwrap();
        symlink("real", dir.join("l1")).unwrap();
        symlink("l1/sub", dir.join("l2")).unwrap();
        symlink("../../real", dir.join("real/sub/up")).unwrap();
        symlink("loop", dir.join("loop")).unwrap();
        symlink("a", dir.join("b")).unwrap();
        symlink("b", dir.join("a")).unwrap();
        // links in the middle and at the end, `..` applied to the resolved prefix
        assert_eq!(
            (py_realpath(&dir.join("l2")).unwrap()).as_os_str(),
            (dir.join("real/sub")).as_os_str()
        );
        assert_eq!(
            (py_realpath(&dir.join("l2/../x")).unwrap()).as_os_str(),
            (dir.join("real/x")).as_os_str()
        );
        assert_eq!(
            (py_realpath(&dir.join("real/sub/up/sub")).unwrap()).as_os_str(),
            (dir.join("real/sub")).as_os_str()
        );
        // a loop and an absent name stay as they are (non-strict)
        assert_eq!(
            (py_realpath(&dir.join("loop")).unwrap()).as_os_str(),
            (dir.join("loop")).as_os_str()
        );
        assert_eq!(
            (py_realpath(&dir.join("a")).unwrap()).as_os_str(),
            (dir.join("a")).as_os_str()
        );
        assert_eq!(
            (py_realpath(&dir.join("absent/deeper")).unwrap()).as_os_str(),
            (dir.join("absent/deeper")).as_os_str()
        );
        assert_eq!(
            (py_realpath(Path::new("/")).unwrap()).as_os_str(),
            (Path::new("/")).as_os_str()
        );
        assert_eq!(
            (py_realpath(Path::new("/..")).unwrap()).as_os_str(),
            (Path::new("/")).as_os_str()
        );
        assert_eq!(
            (py_realpath(Path::new("//usr")).unwrap()).as_os_str(),
            (Path::new("/usr")).as_os_str()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rglob_lists_links_without_following_them() {
        use std::os::unix::fs::symlink;
        let dir = scratch("rglob");
        fs::create_dir_all(dir.join("d/sub/deep")).unwrap();
        fs::write(dir.join("d/f"), "x").unwrap();
        fs::write(dir.join("d/sub/deep/g"), "x").unwrap();
        symlink("sub", dir.join("d/dl")).unwrap();
        symlink("nowhere", dir.join("d/dangling")).unwrap();
        let mut got: Vec<String> = py_rglob_star(&dir.join("d"))
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        got.sort();
        assert_eq!(
            got,
            ["dangling", "dl", "f", "sub", "sub/deep", "sub/deep/g"]
        );
        assert!(py_rglob_star(&dir.join("absent")).is_empty());
        assert!(py_rglob_star(&dir.join("d/f")).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_order_is_by_component() {
        let mut v = vec!["a.b", "a/z", "a", "a-b", "a0", "a b", "\u{e9}"];
        v.sort_by_key(|p| py_path_sort_key(Path::new(p)));
        assert_eq!(v, ["a", "a/z", "a b", "a-b", "a.b", "a0", "\u{e9}"]);
    }

    #[test]
    fn units_roundtrip_and_order_by_code_point() {
        let raw = Path::new(std::ffi::OsStr::from_bytes(b"a\xffb"));
        let units = str_units(raw.as_os_str().as_bytes());
        assert_eq!(units, [0x61, 0xdcff, 0x62]);
        assert_eq!(units_path(&units), raw);
        assert!(str_units(b"a") < str_units(b"\xff")); // 'a' < U+DCFF
    }

    #[test]
    fn oserror_repr_has_no_filename() {
        assert_eq!(
            oserror_repr(&io::Error::from_raw_os_error(13)),
            "PermissionError(13, 'Permission denied')"
        );
        assert_eq!(
            oserror_repr(&io::Error::from_raw_os_error(40)),
            "OSError(40, 'Too many levels of symbolic links')"
        );
    }

    #[test]
    fn text_files_roundtrip_and_fail_like_python() {
        let dir = scratch("text");
        let f = dir.join("m");
        write_text(&f, "a\r\nb\rc\n").unwrap();
        assert_eq!(read_text(&f).unwrap(), "a\nb\nc\n");
        assert_eq!(fs::read(&f).unwrap(), b"a\r\nb\rc\n");
        write_text(&f, "x").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"x");
        let e = write_text(&dir.join("no/such"), "x").unwrap_err();
        assert_eq!(e.class(), "FileNotFoundError");
        let e = write_text(&dir, "x").unwrap_err();
        assert!(
            e.message().starts_with("[Errno 21] Is a directory: '"),
            "{e}"
        );
        fs::write(&f, [0xff]).unwrap();
        assert!(matches!(read_text(&f), Err(ReadTextFail::Decode(_))));
        assert!(matches!(read_text(&dir), Err(ReadTextFail::Os(_))));
        let _ = fs::remove_dir_all(&dir);
    }
}
