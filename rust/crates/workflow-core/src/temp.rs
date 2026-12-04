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
//! `std::env::temp_dir()` (Python's `tempfile.gettempdir()` also tries
//! `TMPDIR`, `TEMP`, `TMP`, then `/tmp`, `/var/tmp`, `/usr/tmp`; `temp_dir`
//! honours `TMPDIR` and falls back to `/tmp`).

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A place to create scratch directories and files.
pub trait TempRoot {
    /// The directory used when a call names none.
    fn root(&self) -> PathBuf;

    /// `tempfile.mkdtemp(prefix=prefix)`: a new `0700` directory under the root.
    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf>;

    /// `tempfile.mkstemp(dir=dir, prefix=prefix, suffix=suffix)`: a new
    /// `0600` file in `dir` (the root when `None`), opened for writing.
    fn make_file(
        &self,
        dir: Option<&Path>,
        prefix: &str,
        suffix: &str,
    ) -> io::Result<(PathBuf, File)>;
}

const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
const MAX_TRIES: usize = 10_000;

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

fn create_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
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

/// The real temporary directory, random names.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemTempRoot;

impl TempRoot for SystemTempRoot {
    fn root(&self) -> PathBuf {
        std::env::temp_dir()
    }

    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf> {
        let root = self.root();
        first_free(random_name, |n| {
            let p = root.join(format!("{prefix}{n}"));
            create_dir(&p).map(|()| p)
        })
    }

    fn make_file(
        &self,
        dir: Option<&Path>,
        prefix: &str,
        suffix: &str,
    ) -> io::Result<(PathBuf, File)> {
        let dir = dir.map(Path::to_path_buf).unwrap_or_else(|| self.root());
        first_free(random_name, |n| {
            let p = dir.join(format!("{prefix}{n}{suffix}"));
            create_file(&p).map(|f| (p, f))
        })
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
    fn root(&self) -> PathBuf {
        self.root.clone()
    }

    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf> {
        first_free(
            || self.next_name(),
            |n| {
                let p = self.root.join(format!("{prefix}{n}"));
                create_dir(&p).map(|()| p)
            },
        )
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
        first_free(
            || self.next_name(),
            |n| {
                let p = dir.join(format!("{prefix}{n}{suffix}"));
                create_file(&p).map(|f| (p, f))
            },
        )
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
        assert!(d.starts_with(std::env::temp_dir()));
        std::fs::remove_dir(&d).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn fixed_root_is_deterministic() {
        let base = scratch("fixed");
        let t = FixedRootTemp::new(&base);
        assert_eq!(t.root(), base);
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
