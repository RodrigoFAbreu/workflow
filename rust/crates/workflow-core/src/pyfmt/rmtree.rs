//! `shutil.rmtree`, CPython 3.14.10's `_rmtree_safe_fd` step by step (Linux).
//!
//! The walk keeps a stack of steps, as CPython does, so its depth costs no call stack. Each
//! folder is checked with `lstat`, opened, and compared with what was checked (`samestat`);
//! everything below it is then listed, checked, opened and removed relative to that opened
//! folder, which stays open until its last entry is done. So one descriptor is open per level,
//! and a tree deeper than the limit on open files fails with `EMFILE`, as in CPython.
//!
//! `std` has no `openat` family: `/proc/self/fd/N/name` is the same lookup, relative to the opened
//! folder `N`. Without `/proc` the removal is refused; it never falls back to a path. Where errors
//! are ignored that refusal is one of them: only an empty folder is removed, and [`left_note`] names
//! any other.
//! `std::fs::remove_dir_all` works through opened folders too, but it stops at the first error,
//! does not say where, enters a subfolder before the files after it, and unlinks a link.
//!
//! Three differences from CPython. A folder is opened with `O_DIRECTORY | O_NOFOLLOW`, where
//! CPython follows a link and lets the comparison refuse it: the outcome is the same, except that
//! a folder which was moved and replaced by a link to itself is refused, where CPython empties it.
//! An error of `close` is not reported, because `File` does not tell it. And a path given as `str`
//! is normalised as `pathlib` does it: `a//b/./c/` is `a/b/c`, in the errors too, and `link/` is the
//! link, which is refused.
//!
//! [`crate::rm`] opens its folders with the same functions.

use std::ffi::OsString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

use crate::errors::WorkflowError;
use crate::pyfmt::conv::refuse_nul_path;
use crate::pyfmt::os::{
    is_not_found, oserror, oserror_class, py_normalize, strerror, ELOOP, O_NOFOLLOW,
};
use crate::state_reader::py_repr_path;

#[cfg(test)]
pub(crate) mod tests;

// Linux x86_64 open flags (`pyfmt::os` refuses to compile for another target).
const O_NONBLOCK: i32 = 0o4000;
const O_DIRECTORY: i32 = 0o200000;
pub(crate) const ENOTDIR: i32 = 20;

/// What the caller of `rmtree` passed: errors show it as `PosixPath('...')` or as `'...'`. The
/// paths below the top are always `str` (`os.path.join`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Argument {
    PathObject,
    Str,
}

/// `shutil.rmtree(path)`: the first failure raises.
pub(super) fn rmtree(path: &Path, argument: Argument) -> Result<(), WorkflowError> {
    refuse_nul_path(path, Some("lstat"))?;
    walk(path, argument, &mut Err)
}

/// `shutil.rmtree(path, ignore_errors=True)`: each failure is skipped and the walk goes on.
pub(super) fn rmtree_ignore_errors(path: &Path) {
    let mut left = false;
    let _ = walk(path, Argument::PathObject, &mut |error| {
        left |= error.message().ends_with(NO_PROC);
        Ok(())
    });
    // An empty folder needs no walk.
    if left && fs::remove_dir(path).is_err() {
        let mut all = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(path.to_owned());
    }
}

const NO_PROC: &str = "/proc/self/fd is not available";

/// What [`rmtree_ignore_errors`] left without `/proc`.
static LEFT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// See [`crate::pyfmt::os::left_note`].
pub(super) fn left_note() -> Option<String> {
    let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
    let left = std::mem::take(&mut *left);
    let left: Vec<_> = left.iter().filter(|path| path.is_dir()).collect();
    let shown: Vec<String> = left.iter().map(|path| py_repr_path(path)).collect();
    (!shown.is_empty()).then(|| {
        let shown = shown.join(", ");
        format!("temporary folders were left, because {NO_PROC}: {shown}")
    })
}

type OnExc<'a> = &'a mut dyn FnMut(WorkflowError) -> Result<(), WorkflowError>;

/// A folder of the walk. `parent` is the opened folder that holds it, `None` for the top.
struct Folder {
    parent: Option<Rc<File>>,
    name: OsString,
    /// The path that errors name.
    path: PathBuf,
}

impl Folder {
    /// The path of the system calls.
    fn at(&self) -> PathBuf {
        match &self.parent {
            None => self.path.clone(),
            Some(parent) => fd_path(parent).join(&self.name),
        }
    }
}

/// CPython's stack items, by their `func`.
enum Step {
    Lstat(Folder),
    /// Holds the folder open until it is popped, after the steps of the folder's entries.
    Close(#[allow(dead_code)] Rc<File>),
    Rmdir(Folder),
}

pub(crate) enum Failure {
    Os(io::Error),
    /// What was opened is not what was checked: `OSError("Cannot call rmtree on a symbolic link")`.
    Link,
    /// `/proc/self/fd` does not lead to the opened folder.
    NoProc,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Failure::Os(error)
    }
}

fn walk(path: &Path, argument: Argument, onexc: OnExc) -> Result<(), WorkflowError> {
    let mut stack = vec![Step::Lstat(Folder {
        parent: None,
        name: OsString::new(),
        path: py_normalize(path),
    })];
    // An error drops the stack, which closes the folders still open.
    while let Some(step) = stack.pop() {
        match step {
            Step::Close(folder) => drop(folder),
            Step::Rmdir(folder) => {
                if let Err(error) = fs::remove_dir(folder.at()) {
                    report(
                        &folder.path,
                        folder.parent.is_none(),
                        error,
                        argument,
                        onexc,
                    )?;
                }
            }
            Step::Lstat(folder) => {
                let (path, top) = (folder.path.clone(), folder.parent.is_none());
                if let Err(failure) = enter(folder, &mut stack, argument, onexc)? {
                    report(&path, top, failure, argument, onexc)?;
                }
            }
        }
    }
    Ok(())
}

/// Opens a folder, removes its files and puts its subfolders on the stack. The outer error is
/// one that `onexc` raised, the inner one is the step's own.
fn enter(
    folder: Folder,
    stack: &mut Vec<Step>,
    argument: Argument,
    onexc: OnExc,
) -> Result<Result<(), Failure>, WorkflowError> {
    let opened = match open(&folder) {
        Ok(opened) => Rc::new(opened),
        Err(failure) => return Ok(Err(failure)),
    };
    let (path, top) = (folder.path.clone(), folder.parent.is_none());
    stack.push(Step::Rmdir(folder));
    stack.push(Step::Close(Rc::clone(&opened)));
    let held = fd_path(&opened);
    // `list(scandir_it)`: every entry is read before the first one is removed.
    let entries = match fs::read_dir(&held).and_then(Iterator::collect::<io::Result<Vec<_>>>) {
        Ok(entries) => entries,
        Err(error) => return Ok(Err(error.into())),
    };
    for entry in entries {
        let name = entry.file_name();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                stack.push(Step::Lstat(Folder {
                    parent: Some(Rc::clone(&opened)),
                    path: path.join(&name),
                    name,
                }));
                continue;
            }
            Err(error) if is_not_found(&error) => continue,
            _ => {}
        }
        match fs::remove_file(held.join(&name)) {
            Err(error) if !is_not_found(&error) => {
                // The folder's step catches the error and names the folder (`err.filename = path`).
                report(&path, top, error, argument, onexc)?;
            }
            _ => {}
        }
    }
    Ok(Ok(()))
}

/// The `lstat`, `open`, `fstat` and `samestat` of a folder.
fn open(folder: &Folder) -> Result<File, Failure> {
    let at = folder.at();
    let checked = identity(&fs::symlink_metadata(&at)?);
    #[cfg(test)]
    tests::checked(&folder.path);
    match open_folder(&at, checked) {
        Err(Failure::Os(error)) if matches!(error.raw_os_error(), Some(ENOTDIR | ELOOP)) => {
            // Not a folder: CPython's own `open`, only to fail as it does.
            let other = open_with(&at, 0)?.metadata()?;
            Err(if checked == identity(&other) && !other.is_dir() {
                io::Error::from_raw_os_error(ENOTDIR).into() // from `scandir`
            } else {
                Failure::Link
            })
        }
        opened => opened,
    }
}

/// Opens the folder at `at`, no link followed, if it is the one that was `checked`.
pub(crate) fn open_folder(at: &Path, checked: Identity) -> Result<File, Failure> {
    let opened = open_with(at, O_DIRECTORY | O_NOFOLLOW)?;
    if identity(&opened.metadata()?) != checked {
        return Err(Failure::Link);
    }
    match fs::metadata(fd_path(&opened)) {
        Ok(through) if identity(&through) == checked => Ok(opened),
        _ => Err(Failure::NoProc),
    }
}

fn open_with(at: &Path, flags: i32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | flags)
        .open(at)
}

/// What `os.path.samestat` compares.
pub(crate) type Identity = (u64, u64);

pub(crate) fn identity(info: &Metadata) -> Identity {
    (info.ino(), info.dev())
}

pub(crate) fn fd_path(folder: &File) -> PathBuf {
    #[cfg(test)]
    if tests::without_proc() {
        return PathBuf::from("/proc/self/fd/-1");
    }
    PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()))
}

/// The two `except` clauses of a step: below the top an entry that vanished is no error, every
/// other one goes to `onexc` with `err.filename = path`.
fn report(
    path: &Path,
    top: bool,
    failure: impl Into<Failure>,
    argument: Argument,
    onexc: OnExc,
) -> Result<(), WorkflowError> {
    let object = top && argument == Argument::PathObject;
    let shown = || {
        let text = py_repr_path(path);
        if object {
            format!("PosixPath({text})")
        } else {
            text
        }
    };
    onexc(match failure.into() {
        Failure::Os(error) if is_not_found(&error) && !top => return Ok(()),
        Failure::Os(error) if !object => oserror(&error, Some(path), None),
        Failure::Os(error) => {
            let errno = error.raw_os_error().unwrap_or(0);
            let text = strerror(errno);
            let message = format!("[Errno {errno}] {text}: {}", shown());
            WorkflowError::builtin(oserror_class(errno), message)
        }
        Failure::Link => {
            // no errno: the exception was made from its message alone
            WorkflowError::builtin("OSError", format!("[Errno None] None: {}", shown()))
        }
        Failure::NoProc => {
            let message = format!("cannot remove {}: {NO_PROC}", shown());
            WorkflowError::builtin("OSError", message)
        }
    })
}
