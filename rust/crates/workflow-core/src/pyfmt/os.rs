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

use crate::errors::WorkflowError;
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
    let errno = err.raw_os_error().unwrap_or(0);
    let mut out = format!("[Errno {errno}] {}", strerror(errno));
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
    let errno = err.raw_os_error().unwrap_or(0);
    WorkflowError::builtin(oserror_class(errno), oserror_text(err, filename, filename2))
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
    joined.push(b'/');
    joined.extend_from_slice(rel.as_os_str().as_bytes());
    py_normalize(Path::new(&std::ffi::OsString::from_vec(joined)))
}

/// `os.path.realpath(path)` (non-strict; also `Path.resolve()`), CPython 3.14's
/// algorithm over bytes: the path is made absolute with the working directory, `.`
/// and empty parts vanish, `..` removes the last resolved part, symbolic links are
/// followed with a `seen` table (a loop leaves the link unresolved), and a part
/// that cannot be read is kept as is. Only a missing working directory fails.
pub fn py_realpath(path: &[u8]) -> io::Result<Vec<u8>> {
    enum Item {
        Part(Vec<u8>),
        Resolved(Vec<u8>),
    }
    let mut rest: Vec<Item> = path
        .split(|b| *b == b'/')
        .rev()
        .map(|p| Item::Part(p.to_vec()))
        .collect();
    let mut part_count = rest.len();
    let mut cur: Vec<u8> = if path.first() == Some(&b'/') {
        b"/".to_vec()
    } else {
        std::env::current_dir()?.as_os_str().as_bytes().to_vec()
    };
    let mut seen: std::collections::HashMap<Vec<u8>, Option<Vec<u8>>> = Default::default();
    while part_count > 0 {
        let Some(item) = rest.pop() else { break };
        let name = match item {
            Item::Resolved(link) => {
                seen.insert(link, Some(cur.clone()));
                continue;
            }
            Item::Part(name) => name,
        };
        part_count -= 1;
        if name.is_empty() || name == b"." {
            continue;
        }
        if name == b".." {
            let cut = cur.iter().rposition(|b| *b == b'/').unwrap_or(0);
            cur.truncate(cut);
            if cur.is_empty() {
                cur.push(b'/');
            }
            continue;
        }
        let mut newpath = cur.clone();
        if cur != b"/" {
            newpath.push(b'/');
        }
        newpath.extend_from_slice(&name);
        let os_new = Path::new(std::ffi::OsStr::from_bytes(&newpath));
        let is_link = match fs::symlink_metadata(os_new) {
            Ok(m) => m.file_type().is_symlink(),
            Err(_) => {
                cur = newpath;
                continue;
            }
        };
        if !is_link {
            cur = newpath;
            continue;
        }
        if let Some(known) = seen.get(&newpath) {
            match known {
                Some(done) => cur = done.clone(),
                None => cur = newpath,
            }
            continue;
        }
        let Ok(target) = fs::read_link(os_new) else {
            cur = newpath;
            continue;
        };
        let target = target.as_os_str().as_bytes().to_vec();
        if target.first() == Some(&b'/') {
            cur = b"/".to_vec();
        }
        seen.insert(newpath.clone(), None);
        rest.push(Item::Resolved(newpath));
        let parts: Vec<&[u8]> = target.split(|b| *b == b'/').collect();
        part_count += parts.len();
        rest.extend(parts.into_iter().rev().map(|p| Item::Part(p.to_vec())));
    }
    Ok(cur)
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

/// `shutil.rmtree(path, ignore_errors=True)`: removes a real directory tree and
/// never raises. A symbolic link, a regular file and an absent path are left
/// alone (`rmtree` refuses them and `ignore_errors` swallows the refusal); inside
/// the tree every failure is skipped and the removal carries on with the siblings.
pub fn rmtree_ignore_errors(path: &Path) {
    // pathlib first: `Path("l/")` is `l` (so a symlink `l` is left alone), `Path("d/.")` is `d`
    // and `Path("")` is `.`.
    let path = py_normalize(path);
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_dir() => remove_tree(&path),
        _ => {}
    }
}

fn remove_tree(dir: &Path) {
    // CPython opens each directory before listing it; one that cannot be opened is reported to
    // `onexc` and kept, even when it is empty (so a mode 000/100/200/300 directory survives).
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => remove_tree(&p),
            Ok(_) => {
                let _ = fs::remove_file(&p);
            }
            Err(_) => {}
        }
    }
    let _ = fs::remove_dir(dir);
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(py_join(Path::new("."), Path::new("a/b")), Path::new("a/b"));
        assert_eq!(
            py_join(Path::new("/r/"), Path::new("a/./b")),
            Path::new("/r/a/b")
        );
        assert_eq!(
            py_join(Path::new("/r"), Path::new("/abs")),
            Path::new("/abs")
        );
        assert_eq!(py_parent(Path::new("a/b")), Path::new("a"));
        assert_eq!(py_parent(Path::new("b")), Path::new("."));
        assert_eq!(py_parent(Path::new("/b")), Path::new("/"));
        assert_eq!(py_parent(Path::new("/")), Path::new("/"));
        assert_eq!(py_parent(Path::new("")), Path::new("."));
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
}
