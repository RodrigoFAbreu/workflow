use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::fingerprint::BundleKey;
use crate::pyfmt::os::{oserror_class, path_text, py_normalize, strerror, ELOOP, O_NOFOLLOW};

/// Read errors keyed as Python's `str(path)` orders (by code point); the value is the path text
/// and the message.
pub type ReadErrors = BTreeMap<BundleKey, (String, String)>;

fn code_point_key(name: &OsStr) -> BundleKey {
    BundleKey::from_os_bytes(name.as_bytes())
}

// Linux x86_64 open flags.
const O_NONBLOCK: i32 = 0o4000;
const O_DIRECTORY: i32 = 0o200000;
const O_CLOEXEC: i32 = 0o2000000;

thread_local! {
    static FIXTURE: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
}

pub(crate) struct FixtureControls((bool, bool));

impl Drop for FixtureControls {
    fn drop(&mut self) {
        FIXTURE.set(self.0);
    }
}

pub(crate) fn fixture_controls(sorted: bool, missing_proc: bool) -> FixtureControls {
    FixtureControls(FIXTURE.replace((sorted, missing_proc)))
}

pub(super) fn fd_path(dir: &File) -> PathBuf {
    if FIXTURE.get().1 {
        PathBuf::from("/proc/self/fd/-1")
    } else {
        PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
    }
}

pub(super) fn child_path(dir: &Path, name: &OsStr) -> io::Result<PathBuf> {
    let bytes = name.as_bytes();
    if matches!(bytes, b"" | b"." | b"..") || bytes.contains(&b'/') || bytes.contains(&0) {
        return Err(io::Error::from_raw_os_error(22)); // EINVAL
    }
    Ok(dir.join(name))
}

pub(super) fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        .open(path)
}

fn open_at(dir: &Path, name: &OsStr) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | O_CLOEXEC)
        .open(child_path(dir, name)?)
}

fn stat_at(dir: &Path, name: &OsStr, follow: bool) -> io::Result<Metadata> {
    let path = child_path(dir, name)?;
    if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }
}

pub(super) fn absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

pub(super) fn note(errors: &mut ReadErrors, path: &Path, message: impl Into<String>) {
    errors
        .entry(code_point_key(py_normalize(path).as_os_str()))
        .or_insert_with(|| (path_text(path), message.into()));
}

pub(super) fn unreadable(errors: &mut ReadErrors, path: &Path, error: &io::Error) {
    if let Some(errno) = error.raw_os_error() {
        note(
            errors,
            path,
            format!("{}: {}", oserror_class(errno), strerror(errno)),
        );
    } else {
        note(errors, path, format!("OSError: {error}"));
    }
}

pub fn open_review_root(repo_root: &Path, errors: &mut ReadErrors) -> Option<File> {
    let path = repo_root.join(".ai-review");
    match OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        .open(&path)
    {
        Ok(fd) => Some(fd),
        Err(error) => {
            if error.raw_os_error() == Some(ELOOP)
                || (error.kind() == io::ErrorKind::NotADirectory
                    && fs::symlink_metadata(&path).is_ok_and(|info| info.is_symlink()))
            {
                note(errors, &path, "symlink: not followed");
            } else if error.kind() == io::ErrorKind::NotADirectory {
                note(errors, &path, "not a directory");
            } else if !absent(&error) {
                unreadable(errors, &path, &error);
            }
            None
        }
    }
}

#[derive(Clone, Copy)]
enum PendingKind {
    Real,
    Link,
    Silent,
}

fn pending_kind(name: &OsStr, dir: &Path) -> Option<PendingKind> {
    match stat_at(dir, name, false) {
        Err(_) => Some(PendingKind::Real),
        Ok(info) if info.is_dir() => Some(PendingKind::Real),
        Ok(info) if info.is_symlink() => {
            if open_at(dir, name).is_ok() {
                Some(PendingKind::Silent)
            } else {
                Some(PendingKind::Link)
            }
        }
        Ok(_) => None,
    }
}

struct Pending {
    path: PathBuf,
    name: OsString,
    kind: PendingKind,
    ambiguous: bool,
}

struct Review<'a> {
    base: &'a Path,
    root: &'a Path,
    errors: &'a mut ReadErrors,
    files: u64,
    size: u128,
    present: bool,
    complete: bool,
    yielded: bool,
    pending: Vec<Pending>,
    #[cfg(test)]
    fail_scan: Option<(OsString, i32)>,
}

impl Review<'_> {
    fn walk_failed(&mut self, name: &OsStr, error: &io::Error) {
        let mut path = self.root.to_owned();
        if let Some(index) = self.pending.iter().rposition(|entry| entry.name == name) {
            let entry = &self.pending[index];
            let lower = if matches!(entry.kind, PendingKind::Real) {
                None
            } else {
                self.pending[..index].iter().rposition(|entry| {
                    entry.name == name && !matches!(entry.kind, PendingKind::Silent)
                })
            };
            if matches!(entry.kind, PendingKind::Silent) || lower.is_some() {
                self.pending.remove(index);
                if let Some(lower) = lower {
                    self.pending[lower].ambiguous = true;
                }
            } else {
                if !entry.ambiguous {
                    path = self.base.join(&entry.path);
                }
                self.pending.truncate(index);
            }
        }
        unreadable(self.errors, &path, error);
        self.complete = false;
    }

    fn top_failed(&mut self, error: &io::Error) {
        if !self.yielded && absent(error) {
            self.present = false;
        } else {
            unreadable(self.errors, self.root, error);
            self.complete = false;
        }
    }

    fn inspect(&mut self, held: &Path, item_id: &str) {
        if let Err(error) = fs::metadata(held) {
            unreadable(self.errors, self.root, &error);
            self.complete = false;
            return;
        }

        let name = OsStr::new(item_id);
        match stat_at(held, name, false) {
            Ok(info) if info.is_dir() => {
                self.present = true;
                if let Err(error) = self.walk(held, name, Path::new(item_id), true) {
                    unreadable(self.errors, self.root, &error);
                    self.complete = false;
                }
            }
            Err(error) if !absent(&error) => {
                unreadable(self.errors, self.root, &error);
                self.complete = false;
            }
            _ => {}
        }
    }

    fn walk(&mut self, parent: &Path, name: &OsStr, path: &Path, top: bool) -> io::Result<()> {
        let opened = stat_at(parent, name, false).and_then(|original| {
            let dir = open_at(parent, name)?;
            Ok((original, dir))
        });
        let (original, dir) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                if top {
                    self.top_failed(&error);
                } else {
                    self.walk_failed(name, &error);
                }
                return Ok(());
            }
        };
        if top && !original.is_dir() {
            return Ok(());
        }
        let current = dir.metadata()?;
        if original.ino() != current.ino() || original.dev() != current.dev() {
            return Ok(());
        }
        let mut dirs = Vec::new();
        let mut names = Vec::new();
        let held = fd_path(&dir);
        // Keep the filesystem's directory order, as fwalk does.
        let scan = fs::read_dir(&held);
        #[cfg(test)]
        let scan = match &self.fail_scan {
            Some((target, errno)) if target == name => Err(io::Error::from_raw_os_error(*errno)),
            _ => scan,
        };
        // A failure before the first yield is `fwalk`'s `top_failed`, which an `ENOENT` turns
        // into "not present" and records nothing.
        let mut entries = Vec::new();
        let collected = scan.and_then(|scan| {
            for entry in scan {
                entries.push(entry?);
            }
            Ok(())
        });
        if let Err(error) = collected {
            if self.yielded {
                return Err(error);
            }
            self.top_failed(&error);
            return Ok(());
        }
        for entry in entries {
            let name = entry.file_name();
            let kind = entry.file_type();
            if kind.as_ref().is_ok_and(|kind| kind.is_dir()) {
                dirs.push(name);
            } else if kind.as_ref().map_or(true, |kind| kind.is_symlink()) {
                match stat_at(&held, &name, true) {
                    Ok(info) if info.is_dir() => dirs.push(name),
                    Ok(_) => names.push(name),
                    Err(_) if kind.is_ok() => names.push(name),
                    Err(_) => {
                        if stat_at(&held, &name, false).is_ok_and(|info| info.is_symlink()) {
                            names.push(name);
                        }
                    }
                }
            } else {
                names.push(name);
            }
        }
        if FIXTURE.get().0 {
            dirs.sort_by_cached_key(|name| code_point_key(name));
            names.sort_by_cached_key(|name| code_point_key(name));
        }
        self.yielded = true;
        if let Some(index) = self.pending.iter().position(|entry| entry.path == path) {
            self.pending.truncate(index);
        }
        for sub in dirs.iter().rev() {
            if let Some(kind) = pending_kind(sub, &held) {
                self.pending.push(Pending {
                    path: path.join(sub),
                    name: sub.clone(),
                    kind,
                    ambiguous: false,
                });
            }
        }
        for name in names {
            match stat_at(&held, &name, false) {
                Ok(info) if info.is_file() => {
                    self.files += 1;
                    self.size += u128::from(info.size());
                }
                Err(error) if !absent(&error) => {
                    unreadable(self.errors, &self.base.join(path).join(name), &error);
                    self.complete = false;
                }
                _ => {}
            }
        }
        for name in dirs {
            self.walk(&held, &name, &path.join(&name), false)?;
        }
        Ok(())
    }
}

pub(super) fn review_folder(
    ai_fd: Option<&File>,
    repo_root: &Path,
    item_id: &str,
    tracked: usize,
    errors: &mut ReadErrors,
) -> Value {
    let base = repo_root.join(".ai-review");
    let root = base.join(item_id);
    let mut review = Review {
        base: &base,
        root: &root,
        errors,
        files: 0,
        size: 0,
        present: false,
        complete: true,
        yielded: false,
        pending: Vec::new(),
        #[cfg(test)]
        fail_scan: None,
    };
    if let Some(fd) = ai_fd {
        review.inspect(&fd_path(fd), item_id);
    }
    json!({"present": review.present, "complete": review.complete, "files": review.files,
        "bytes": review.size, "tracked_files": tracked})
}

fn list(path: &Path, dirs_only: bool) -> io::Result<Vec<OsString>> {
    fs::read_dir(path)?
        .filter_map(|entry| {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => return Some(Err(error)),
            };
            if dirs_only {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => {}
                    Ok(_) => return None,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
                    Err(error) => return Some(Err(error)),
                }
            }
            Some(Ok(entry.file_name()))
        })
        .collect()
}

pub(super) fn archive_names(path: &Path, errors: &mut ReadErrors) -> Vec<OsString> {
    let result = fs::symlink_metadata(path).and_then(|info| {
        if info.is_dir() {
            list(path, false)
        } else {
            Ok(Vec::new())
        }
    });
    result.unwrap_or_else(|error| {
        if !absent(&error) {
            unreadable(errors, path, &error);
        }
        Vec::new()
    })
}

pub(super) fn removing_ids(archive_dir: &Path, errors: &mut ReadErrors) -> Vec<String> {
    let path = archive_dir.join(".removing");
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_symlink() => note(errors, &path, "symlink: not followed"),
        Ok(info) if !info.is_dir() => note(errors, &path, "not a directory"),
        Ok(_) => match list(&path, true) {
            Ok(mut names) => {
                names.sort_by_cached_key(|name| code_point_key(name));
                return names
                    .iter()
                    .map(|name| path_text(Path::new(name)))
                    .collect();
            }
            Err(error) => unreadable(errors, &path, &error),
        },
        Err(error) if !absent(&error) => unreadable(errors, &path, &error),
        Err(_) => {}
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn opened_review_root_survives_rename_and_replacement() {
        let repo = crate::testdir::TestDir::new("rt1-borrowed-fd");
        fs::create_dir_all(repo.join(".ai-review/item")).unwrap();
        fs::write(repo.join(".ai-review/item/original"), b"the original root").unwrap();
        let mut errors = ReadErrors::new();
        let fd = open_review_root(&repo, &mut errors).unwrap();
        fs::rename(repo.join(".ai-review"), repo.join("old-root")).unwrap();
        fs::create_dir_all(repo.join("alternate/item")).unwrap();
        fs::write(repo.join("alternate/item/replacement"), b"replacement").unwrap();
        symlink("alternate", repo.join(".ai-review")).unwrap();

        let report = review_folder(Some(&fd), &repo, "item", 2, &mut errors);
        assert_eq!(
            report,
            json!({"present": true, "complete": true, "files": 1,
            "bytes": 17, "tracked_files": 2})
        );
        assert!(errors.is_empty());
        assert!(fd.metadata().unwrap().is_dir());
        assert!(open_review_root(&repo, &mut errors).is_none());
        assert_eq!(
            errors[&code_point_key(&repo.join(".ai-review").into_os_string())].1,
            "symlink: not followed"
        );
    }

    #[test]
    fn missing_proc_descriptor_is_unreadable() {
        let repo = crate::testdir::TestDir::new("rt1-missing-proc");
        let root = repo.join(".ai-review/item");
        let mut errors = ReadErrors::new();
        let mut state = Review {
            base: &repo,
            root: &root,
            errors: &mut errors,
            files: 0,
            size: 0,
            present: false,
            complete: true,
            yielded: false,
            pending: vec![],
            fail_scan: None,
        };
        state.inspect(Path::new("/proc/self/fd/-1"), "item");
        assert!(!state.present);
        assert!(!state.complete);
        assert_eq!(
            state.errors[&code_point_key(root.as_os_str())].1,
            "FileNotFoundError: No such file or directory"
        );
    }

    #[test]
    fn nested_scan_failure_propagates() {
        let repo = crate::testdir::TestDir::new("rt1-scan-failure");
        fs::create_dir_all(repo.join("item/bad")).unwrap();
        let root = repo.join("item");
        let mut errors = ReadErrors::new();
        let mut state = Review {
            base: &repo,
            root: &root,
            errors: &mut errors,
            files: 0,
            size: 0,
            present: true,
            complete: true,
            yielded: false,
            pending: vec![],
            fail_scan: Some((OsString::from("bad"), 13)),
        };
        let error = state
            .walk(&repo, OsStr::new("item"), Path::new("item"), true)
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(13));
    }

    #[test]
    fn descriptor_child_requires_one_component() {
        let held = Path::new("/proc/self/fd/0");
        for name in ["", ".", "..", "a/b", "/absolute", "a/", "a\0b"] {
            assert_eq!(
                child_path(held, OsStr::new(name)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let name = OsStr::from_bytes(b"native-\xff");
        assert_eq!(child_path(held, name).unwrap(), held.join(name));
    }

    #[test]
    fn report_walk_disappearance_distinguishes_the_first_yield() {
        let repo = crate::testdir::TestDir::new("rt1-disappeared");
        let fd = File::open(&*repo).unwrap();
        let root = repo.join("item");
        let mut errors = ReadErrors::new();
        let mut state = Review {
            base: &repo,
            root: &root,
            errors: &mut errors,
            files: 0,
            size: 0,
            present: true,
            complete: true,
            yielded: false,
            pending: vec![],
            fail_scan: None,
        };
        state
            .walk(&fd_path(&fd), OsStr::new("item"), Path::new("item"), true)
            .unwrap();
        assert!(!state.present);
        assert!(state.complete);
        assert!(state.errors.is_empty());

        state.present = true;
        state.yielded = true;
        state
            .walk(&fd_path(&fd), OsStr::new("item"), Path::new("item"), true)
            .unwrap();
        assert!(state.present);
        assert!(!state.complete);
        assert_eq!(
            state.errors[&code_point_key(root.as_os_str())].1,
            "FileNotFoundError: No such file or directory"
        );
    }

    #[test]
    fn root_removed_before_the_first_listing_is_absent() {
        let repo = crate::testdir::TestDir::new("rt1-removed-root");
        fs::create_dir_all(repo.join("item")).unwrap();
        let root = repo.join("item");
        let mut errors = ReadErrors::new();
        let mut state = Review {
            base: &repo,
            root: &root,
            errors: &mut errors,
            files: 0,
            size: 0,
            present: true,
            complete: true,
            yielded: false,
            pending: vec![],
            fail_scan: Some((OsString::from("item"), 2)),
        };
        state
            .walk(&repo, OsStr::new("item"), Path::new("item"), true)
            .unwrap();
        assert!(!state.present);
        assert!(state.complete);
        assert!(state.errors.is_empty());

        state.fail_scan = Some((OsString::from("item"), 13));
        state.present = true;
        state
            .walk(&repo, OsStr::new("item"), Path::new("item"), true)
            .unwrap();
        assert!(state.present);
        assert!(!state.complete);
        assert_eq!(
            state.errors[&code_point_key(root.as_os_str())].1,
            "PermissionError: Permission denied"
        );
    }
}
