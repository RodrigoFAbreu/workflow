use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_long, c_ushort, c_void, CStr, CString, OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::pyfmt::os::{oserror_class, path_text, strerror, ELOOP, O_NOFOLLOW};

pub type ReadErrors = BTreeMap<String, String>;

// The crate's existing OS bindings target x86_64 Linux.
const O_NONBLOCK: c_int = 0o4000;
const O_DIRECTORY: c_int = 0o200000;
const O_CLOEXEC: c_int = 0o2000000;
const O_PATH: c_int = 0o10000000;
const DT_UNKNOWN: u8 = 0;
const DT_DIR: u8 = 4;
const DT_LNK: u8 = 10;

#[repr(C)]
struct Dirent {
    ino: u64,
    offset: c_long,
    record_length: c_ushort,
    kind: u8,
    name: [c_char; 256],
}

#[repr(C)]
struct Passwd {
    name: *mut c_char,
    password: *mut c_char,
    uid: u32,
    gid: u32,
    gecos: *mut c_char,
    dir: *mut c_char,
    shell: *mut c_char,
}

unsafe extern "C" {
    fn openat(dir: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn fdopendir(fd: c_int) -> *mut c_void;
    fn readdir(dir: *mut c_void) -> *const Dirent;
    fn closedir(dir: *mut c_void) -> c_int;
    fn __errno_location() -> *mut c_int;
    fn getuid() -> u32;
    fn getpwuid_r(
        uid: u32,
        pwd: *mut Passwd,
        buf: *mut c_char,
        len: usize,
        result: *mut *mut Passwd,
    ) -> c_int;
    fn getpwnam_r(
        name: *const c_char,
        pwd: *mut Passwd,
        buf: *mut c_char,
        len: usize,
        result: *mut *mut Passwd,
    ) -> c_int;
}

pub(super) fn user_home(user: &str) -> Option<PathBuf> {
    let name = CString::new(user).ok()?;
    let mut buffer = vec![0; 1024];
    loop {
        let mut pwd = std::mem::MaybeUninit::uninit();
        let mut result = std::ptr::null_mut();
        // SAFETY: pwd and result are valid out pointers. buf stays alive through the copy.
        let status = unsafe {
            if user.is_empty() {
                getpwuid_r(
                    getuid(),
                    pwd.as_mut_ptr(),
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut result,
                )
            } else {
                getpwnam_r(
                    name.as_ptr(),
                    pwd.as_mut_ptr(),
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut result,
                )
            }
        };
        match status {
            34 => buffer.resize(buffer.len().checked_mul(2)?, 0),
            0 if !result.is_null() => {
                // SAFETY: success initialized pwd and dir points to a NUL-terminated buffer.
                let home = unsafe { CStr::from_ptr(pwd.assume_init().dir) };
                return Some(OsString::from_vec(home.to_bytes().to_vec()).into());
            }
            _ => return None,
        }
    }
}

fn open_at(dir: &File, name: &OsStr, flags: c_int) -> io::Result<File> {
    let name = CString::new(name.as_bytes()).map_err(|_| io::Error::from_raw_os_error(22))?;
    // SAFETY: dir is borrowed, name is NUL terminated, and flags never create a file.
    let fd = unsafe { openat(dir.as_raw_fd(), name.as_ptr(), flags | O_CLOEXEC) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: openat returned a new descriptor owned by this File.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

fn stat_at(dir: &File, name: &OsStr, follow: bool) -> io::Result<Metadata> {
    let flags = O_PATH | if follow { 0 } else { O_NOFOLLOW };
    open_at(dir, name, flags)?.metadata()
}

struct DirStream(*mut c_void);

impl Drop for DirStream {
    fn drop(&mut self) {
        // SAFETY: the stream is owned by this guard and closes its descriptor.
        unsafe { closedir(self.0) };
    }
}

fn entries(dir: &File) -> io::Result<Vec<(OsString, u8)>> {
    let fd = dir.try_clone()?.into_raw_fd();
    // SAFETY: fd is an open, independently owned directory descriptor.
    let stream = unsafe { fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir did not take ownership on failure.
        drop(unsafe { File::from_raw_fd(fd) });
        return Err(error);
    }
    let stream = DirStream(stream);
    let mut names = Vec::new();
    loop {
        // SAFETY: the stream stays open, and the name is copied before the next readdir.
        unsafe {
            *__errno_location() = 0;
            let entry = readdir(stream.0);
            if entry.is_null() {
                let errno = *__errno_location();
                return if errno == 0 {
                    Ok(names)
                } else {
                    Err(io::Error::from_raw_os_error(errno))
                };
            }
            let name = CStr::from_ptr(std::ptr::addr_of!((*entry).name).cast()).to_bytes();
            if !matches!(name, b"." | b"..") {
                names.push((OsString::from_vec(name.to_vec()), (*entry).kind));
            }
        }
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
        .entry(path_text(path))
        .or_insert_with(|| message.into());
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
        .custom_flags(O_DIRECTORY | O_NOFOLLOW)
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

fn pending_kind(name: &OsStr, dir: &File) -> Option<PendingKind> {
    match stat_at(dir, name, false) {
        Err(_) => Some(PendingKind::Real),
        Ok(info) if info.is_dir() => Some(PendingKind::Real),
        Ok(info) if info.is_symlink() => {
            if open_at(dir, name, O_NONBLOCK).is_ok() {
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

    fn walk(&mut self, parent: &File, name: &OsStr, path: &Path, top: bool) -> io::Result<()> {
        let opened = stat_at(parent, name, false).and_then(|original| {
            let dir = open_at(parent, name, O_NONBLOCK)?;
            Ok((original, dir))
        });
        let (original, dir) = match opened {
            Ok(opened) => opened,
            Err(error) if !top => {
                self.walk_failed(name, &error);
                return Ok(());
            }
            Err(error) => return Err(error),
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
        for (name, kind) in entries(&dir)? {
            if kind == DT_DIR {
                dirs.push(name);
            } else if matches!(kind, DT_LNK | DT_UNKNOWN) {
                match stat_at(&dir, &name, true) {
                    Ok(info) if info.is_dir() => dirs.push(name),
                    Ok(_) => names.push(name),
                    Err(error) if absent(&error) || kind == DT_LNK => names.push(name),
                    Err(_) => {
                        if stat_at(&dir, &name, false).is_ok_and(|info| info.is_symlink()) {
                            names.push(name);
                        }
                    }
                }
            } else {
                names.push(name);
            }
        }
        self.yielded = true;
        if let Some(index) = self.pending.iter().position(|entry| entry.path == path) {
            self.pending.truncate(index);
        }
        for sub in dirs.iter().rev() {
            if let Some(kind) = pending_kind(sub, &dir) {
                self.pending.push(Pending {
                    path: path.join(sub),
                    name: sub.clone(),
                    kind,
                    ambiguous: false,
                });
            }
        }
        for name in names {
            match stat_at(&dir, &name, false) {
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
            self.walk(&dir, &name, &path.join(&name), false)?;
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
    };
    if let Some(fd) = ai_fd {
        let name = OsStr::new(item_id);
        match stat_at(fd, name, false) {
            Ok(info) if info.is_dir() => {
                review.present = true;
                if let Err(error) = review.walk(fd, name, Path::new(item_id), true) {
                    review.top_failed(&error);
                }
            }
            Err(error) if !absent(&error) => {
                unreadable(review.errors, &root, &error);
                review.complete = false;
            }
            _ => {}
        }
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
                names.sort();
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
            errors[&path_text(&repo.join(".ai-review"))],
            "symlink: not followed"
        );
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
        };
        let error = state
            .walk(&fd, OsStr::new("item"), Path::new("item"), true)
            .unwrap_err();
        state.top_failed(&error);
        assert!(!state.present);
        assert!(state.complete);
        assert!(state.errors.is_empty());

        state.present = true;
        state.yielded = true;
        state.top_failed(&error);
        assert!(state.present);
        assert!(!state.complete);
        assert_eq!(
            state.errors[&path_text(&root)],
            "FileNotFoundError: No such file or directory"
        );
    }
}
