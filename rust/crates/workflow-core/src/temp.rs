//! The `TempRoot` seam (D-005, C2).
//!
//! Replaces `tempfile.mkdtemp(prefix=...)` (`scripts/workflow_state.py`
//! lines 12229, 12879, 12882, 12932, 13322, 13360, 13388),
//! `tempfile.mkstemp(dir=..., prefix=..., suffix=...)` (lines 1972, 3316,
//! 3665, 3953, 4200, 4425, 5508, 6179, 8248, 9860, 10020, 18458 and
//! `workflow_fingerprint.py:2395`) and `tempfile.TemporaryDirectory()`
//! (`workflow_fingerprint.py:2871, 3613, 4825`).
//!
//! Python's names are `prefix + 8 random characters of [a-z0-9_] + suffix`;
//! directories are created `0700`, files `0600` with `O_EXCL`. The system
//! implementation follows that; the fixed-root implementation uses
//! counter names so tests see stable paths. The system root is
//! [`gettempdir`], a port of `tempfile.gettempdir()`'s candidate search
//! (not cached, unlike Python). Files are opened `O_RDWR|O_CREAT|O_EXCL|
//! O_NOFOLLOW`, and returned paths are `os.path.abspath`-normalised.
//! Also replaces `workflow_backlog.py:931` `mkstemp(dir=path.parent,
//! prefix=".backlog-")`.

use std::cell::RefCell;
use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crate::pyfmt::py_repr_list;

/// A place to create scratch directories and files.
pub trait TempRoot {
    /// The directory used when a call names none (`tempfile.gettempdir()`).
    fn root(&self) -> io::Result<PathBuf>;

    /// `tempfile.mkdtemp(prefix=prefix)`: a new `0700` directory under the
    /// root, returned as an absolute, normalised path (`os.path.abspath`).
    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf>;

    /// `tempfile.mkstemp(dir=dir, prefix=prefix, suffix=suffix)`: a new
    /// `0600` file in `dir` (the root when `None`), opened read-write with
    /// `O_EXCL|O_NOFOLLOW`, path absolute and normalised.
    fn make_file(
        &self,
        dir: Option<&Path>,
        prefix: &str,
        suffix: &str,
    ) -> io::Result<(PathBuf, File)>;
}

thread_local! {
    static LAST_ATTEMPT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// The absolute path the last [`TempRoot::make_file`] of this thread tried to
/// create. CPython names that file in the `OSError` of a failed `mkstemp`
/// (`[Errno 13] Permission denied: '/d/.claim-ab12cd34.tmp'`); callers read it
/// to build the same text.
pub fn last_attempt() -> Option<PathBuf> {
    LAST_ATTEMPT.with(|c| c.borrow().clone())
}

fn note_attempt(path: &Path) {
    let shown = py_abspath(path).unwrap_or_else(|_| path.to_path_buf());
    LAST_ATTEMPT.with(|c| *c.borrow_mut() = Some(shown));
}

const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const MAX_TRIES: usize = 10_000;
/// `O_NOFOLLOW` on x86_64 Linux (`0o400000`).
const O_NOFOLLOW: i32 = 0o400000;
// `O_NOFOLLOW` is 0o400000 on x86_64 Linux only (it is `O_LARGEFILE` on aarch64); the project
// targets nothing else, and libc is not a dependency.
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("O_NOFOLLOW is hard-coded for x86_64 Linux");

fn random_name() -> io::Result<String> {
    let mut b = [0u8; 8];
    crate::entropy::random_bytes(&mut b)?;
    Ok(b.iter()
        .map(|x| CHARS[*x as usize % CHARS.len()] as char)
        .collect())
}

fn create_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

/// `os.O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW`, mode `0600` (`tempfile._bin_openflags`).
fn create_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(path)
}

/// `os.path.abspath`: join to the working directory when relative, then
/// `normpath` (collapse `.`, `..` and repeated slashes lexically; exactly two
/// leading slashes are kept, as POSIX allows and `posixpath` does).
pub fn py_abspath(path: &Path) -> io::Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let bytes = joined.as_os_str().as_bytes();
    let initial = if bytes.starts_with(b"//") && !bytes.starts_with(b"///") {
        2
    } else {
        1
    };
    let mut parts: Vec<OsString> = Vec::new();
    for c in joined.components() {
        match c {
            Component::Normal(n) => parts.push(n.to_os_string()),
            Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    let mut out = OsString::from(if initial == 2 { "//" } else { "/" });
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push("/");
        }
        out.push(p);
    }
    Ok(PathBuf::from(out))
}

fn first_free<T>(
    mut name: impl FnMut() -> io::Result<String>,
    mut try_create: impl FnMut(&str) -> io::Result<T>,
) -> io::Result<T> {
    for _ in 0..MAX_TRIES {
        match try_create(&name()?) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => return other,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No usable temporary file name found",
    ))
}

/// `tempfile.gettempdir()`: the first candidate (`TMPDIR`, `TEMP`, `TMP`
/// when set and non-empty, then `/tmp`, `/var/tmp`, `/usr/tmp`, then the
/// working directory) in which a probe file can be created, written and removed. Python caches
/// the answer for the life of the process; this does not (it only matters if
/// the environment or the directories change mid-run).
pub fn gettempdir() -> io::Result<PathBuf> {
    let mut dirlist: Vec<PathBuf> = Vec::new();
    for var in ["TMPDIR", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            dirlist.push(PathBuf::from(v));
        }
    }
    dirlist.extend(["/tmp", "/var/tmp", "/usr/tmp"].map(PathBuf::from));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    dirlist.push(cwd.clone());
    for dir in &dirlist {
        let dir = if dir.as_os_str() == "." || dir == &cwd {
            dir.clone()
        } else {
            match py_abspath(dir) {
                Ok(d) => d,
                Err(_) => continue,
            }
        };
        for _ in 0..100 {
            let probe = dir.join(random_name()?);
            match create_file(&probe) {
                Ok(mut f) => {
                    let written = std::io::Write::write(&mut f, b"blat");
                    drop(f);
                    // A full disk takes a new file but no bytes: the next folder is tried.
                    if std::fs::remove_file(&probe).is_ok() && written.is_ok() {
                        return Ok(dir);
                    }
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => break,
            }
        }
    }
    let shown: Vec<String> = dirlist
        .iter()
        .map(|d| d.to_string_lossy().into_owned())
        .collect();
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "No usable temporary directory found in {}",
            py_repr_list(&shown)
        ),
    ))
}

/// `tempfile.mkdtemp(prefix=prefix, dir=root)`: a new folder of mode `0700` with a random name.
pub fn make_dir_in(root: &Path, prefix: &str) -> io::Result<PathBuf> {
    let path = first_free(random_name, |name| {
        let path = root.join(format!("{prefix}{name}"));
        create_dir(&path).map(|()| path)
    })?;
    py_abspath(&path)
}

/// The real temporary directory (`tempfile.gettempdir()`), random names.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemTempRoot;

impl TempRoot for SystemTempRoot {
    fn root(&self) -> io::Result<PathBuf> {
        gettempdir()
    }

    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf> {
        make_dir_in(&self.root()?, prefix)
    }

    fn make_file(
        &self,
        dir: Option<&Path>,
        prefix: &str,
        suffix: &str,
    ) -> io::Result<(PathBuf, File)> {
        let dir = match dir {
            Some(d) => d.to_path_buf(),
            None => self.root()?,
        };
        let (p, f) = first_free(random_name, |n| {
            let p = dir.join(format!("{prefix}{n}{suffix}"));
            note_attempt(&p);
            create_file(&p).map(|f| (p, f))
        })?;
        Ok((py_abspath(&p)?, f))
    }
}

/// A caller-chosen root with deterministic names (`00000001`, `00000002`, ...).
#[derive(Debug)]
pub struct FixedRootTemp {
    root: PathBuf,
    counter: Mutex<u64>,
}

impl FixedRootTemp {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        FixedRootTemp {
            root: root.into(),
            counter: Mutex::new(0),
        }
    }

    fn next_name(&self) -> io::Result<String> {
        let mut c = self.counter.lock().unwrap();
        *c += 1;
        Ok(format!("{:08}", *c))
    }
}

impl TempRoot for FixedRootTemp {
    fn root(&self) -> io::Result<PathBuf> {
        Ok(self.root.clone())
    }

    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf> {
        let p = first_free(
            || self.next_name(),
            |n| {
                let p = self.root.join(format!("{prefix}{n}"));
                create_dir(&p).map(|()| p)
            },
        )?;
        py_abspath(&p)
    }

    fn make_file(
        &self,
        dir: Option<&Path>,
        prefix: &str,
        suffix: &str,
    ) -> io::Result<(PathBuf, File)> {
        let dir = dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.root.clone());
        let (p, f) = first_free(
            || self.next_name(),
            |n| {
                let p = dir.join(format!("{prefix}{n}{suffix}"));
                note_attempt(&p);
                create_file(&p).map(|f| (p, f))
            },
        )?;
        Ok((py_abspath(&p)?, f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(tag: &str) -> PathBuf {
        let d = SystemTempRoot
            .make_dir(&format!("wf-core-test-{tag}-"))
            .unwrap();
        d
    }

    #[test]
    fn system_dir_and_file_shape_and_modes() {
        let base = scratch("sys");
        let (p, _f) = SystemTempRoot
            .make_file(Some(&base), ".claim-", ".tmp")
            .unwrap();
        let name = p.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with(".claim-") && name.ends_with(".tmp"));
        assert_eq!(name.len(), ".claim-".len() + 8 + ".tmp".len());
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let d = SystemTempRoot.make_dir("wfo-verifier-scratch-").unwrap();
        assert_eq!(
            std::fs::metadata(&d).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(d.starts_with(gettempdir().unwrap()));
        std::fs::remove_dir(&d).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn abspath_normalises_like_posixpath() {
        let text = |p: &str| py_abspath(Path::new(p)).unwrap().as_os_str().to_owned();
        assert_eq!(text("/a/./b//c/../d"), std::ffi::OsStr::new("/a/b/d"));
        assert_eq!(text("//a"), std::ffi::OsStr::new("//a"));
        assert_eq!(text("///a"), std::ffi::OsStr::new("/a"));
        assert_eq!(text("/.."), std::ffi::OsStr::new("/"));
        let rel = py_abspath(Path::new("x/../y")).unwrap();
        assert_eq!(
            rel.as_os_str(),
            std::env::current_dir().unwrap().join("y").as_os_str()
        );
    }

    #[test]
    fn file_is_read_write_and_refuses_a_symlink() {
        use std::io::{Read, Seek, Write};
        let base = scratch("rw");
        let (_, mut f) = SystemTempRoot.make_file(Some(&base), "p", "").unwrap();
        f.write_all(b"hi").unwrap();
        f.rewind().unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        assert_eq!(s, "hi");
        std::os::unix::fs::symlink(base.join("nowhere"), base.join("link")).unwrap();
        assert!(create_file(&base.join("link")).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn fixed_root_is_deterministic() {
        let base = scratch("fixed");
        let t = FixedRootTemp::new(&base);
        assert_eq!(t.root().unwrap(), base);
        let d = t.make_dir("x-").unwrap();
        assert_eq!(d, base.join("x-00000001"));
        let (f, _) = t.make_file(None, ".a-", ".tmp").unwrap();
        assert_eq!(f, base.join(".a-00000002.tmp"));
        let (g, _) = t.make_file(Some(&d), "p", "").unwrap();
        assert_eq!(g, d.join("p00000003"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn fixed_root_skips_existing_names() {
        let base = scratch("skip");
        std::fs::create_dir(base.join("x-00000001")).unwrap();
        let t = FixedRootTemp::new(&base);
        assert_eq!(t.make_dir("x-").unwrap(), base.join("x-00000002"));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
