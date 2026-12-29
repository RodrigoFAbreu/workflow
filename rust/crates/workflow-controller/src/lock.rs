//! Port of `controller/lock.py`: the per-worktree lifecycle lock and its read-only probe.
//!
//! The lock is `flock(LOCK_EX | LOCK_NB)` on a read-only descriptor of the target worktree's own
//! git directory. It writes nothing into the target, and it excludes every Controller of the
//! machine, a Python one too: `File::try_lock` is `flock(2)` on Linux (`tests/lock.rs` shows both
//! directions). The kernel keeps the lock while any process holds the open file description, so a
//! worker that inherits the descriptor keeps it after the Controller is gone.
//!
//! The probe never acquires, because an acquire-and-release could make a concurrent step fail. It
//! matches a `FLOCK` entry of `/proc/locks` by the device and inode the kernel itself shows for the
//! descriptor (`fdinfo`'s `mnt_id` through `mountinfo`, and `fdinfo`'s `ino`), never by `st_dev`
//! and `st_ino`, which differ on btrfs and overlayfs.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::git::{Captured, GitError};
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::pyfmt::os::{errno_name, path_text, py_normalize, strerror};
use workflow_core::pyfmt::{
    decode_text_mode, is_decimal, py_repr_str, py_split_ws, py_strip, splitlines,
};

use crate::errors::{ControllerError, ErrorKind};
use crate::runtime::{evidence, git, git_exception, raw_text, Raised};
use crate::value::Value;

/// The probe's three answers. `UNKNOWN` never means free.
pub const HELD: &str = "held";
pub const FREE: &str = "free";
pub const UNKNOWN: &str = "unknown";

/// `/proc/self/ns/pid` of the init pid namespace: the kernel's constant `PROC_PID_INIT_INO`.
pub const INIT_PID_NAMESPACE: &str = "pid:[4026531836]";

/// `O_DIRECTORY` on x86_64 Linux, the only target (`pyfmt::os` refuses to compile for another).
const O_DIRECTORY: i32 = 0o200000;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// `errno.errorcode.get(exc.errno, str(exc.errno))`.
fn errno_of(e: &io::Error) -> String {
    e.raw_os_error()
        .map_or_else(|| "None".to_owned(), errno_name)
}

/// The target worktree's own git directory, as `git rev-parse --absolute-git-dir` names it: a
/// linked worktree's `.git/worktrees/<name>`, never the common directory.
pub fn resolve_git_dir(target_root: &Path) -> Result<PathBuf, Raised> {
    let shown = raw_text(target_root);
    let refuse = |message: String, items: Vec<(&str, Value)>| {
        let mut all = vec![("target_root", text(shown.clone()))];
        all.extend(items);
        ControllerError::new(ErrorKind::GitDirectoryUnresolvableError, message)
            .with_evidence(evidence(all))
    };
    let done = match git(target_root, "--absolute-git-dir") {
        Ok(done) => done,
        Err(GitError::Spawn(e)) => {
            let message = format!("the git directory of {shown} could not be resolved: {e}");
            return Err(refuse(message, vec![("os_error", text(e.to_string()))]).into());
        }
        Err(e) => return Err(git_exception(&e).into()),
    };
    let (Captured::Text(stdout), Captured::Text(stderr)) = (&done.stdout, &done.stderr) else {
        unreachable!("a text-mode call captures text")
    };
    let git_dir = py_strip(stdout);
    if done.returncode != 0 || git_dir.is_empty() {
        let (code, stderr) = (done.returncode, py_strip(stderr));
        let message = format!(
            "the git directory of {shown} could not be resolved (git rev-parse --absolute-git-dir \
             exited {code}: {stderr}), so there is no lifecycle lock to take -- nothing was \
             reconciled or launched"
        );
        let items = vec![
            ("returncode", Value::int(code.into())),
            ("git_stderr", text(stderr)),
        ];
        return Err(refuse(message, items).into());
    }
    Ok(py_normalize(Path::new(git_dir)))
}

/// How an operator finds every process holding the lock.
pub fn holders_hint(lock_path: &Path) -> String {
    let path = path_text(lock_path);
    format!("`fuser -v {path}` or `lsof +d {path}` names every process holding it")
}

/// A held lifecycle lock. Releasing or dropping it closes the descriptor, which releases the lock
/// unless a worker inherited it.
///
/// Python's object has no finaliser: one that is forgotten keeps the lock until the process ends.
#[derive(Debug)]
#[must_use = "the lock is released when this is dropped"]
pub struct LifecycleLock {
    path: PathBuf,
    file: Option<File>,
}

impl LifecycleLock {
    /// The git directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The descriptor carrying the `flock`, `None` once released. It is `O_CLOEXEC`.
    pub fn fd(&self) -> Option<RawFd> {
        self.file.as_ref().map(AsRawFd::as_raw_fd)
    }

    /// The open file that carries the `flock`: a worker inherits the lock through a duplicate of it.
    pub fn file(&self) -> Option<&File> {
        self.file.as_ref()
    }

    /// Close the descriptor. A second call does nothing.
    pub fn release(&mut self) {
        self.file = None;
    }
}

/// Take the lifecycle lock on `target_root`'s git directory.
///
/// Only contention is `LifecycleWorkerActiveError` (exit 45). Any other failure of the open or the
/// `flock` is `LifecycleLockError`, with the operation and the errno's name.
///
/// The lock counts only when the directory that was locked is still the one at the path. One that is
/// replaced between the open and the lock is opened and locked again, at most [`ACQUIRE_ATTEMPTS`] times.
pub fn acquire_lifecycle_lock(target_root: &Path) -> Result<LifecycleLock, Raised> {
    acquire_with(target_root, File::try_lock)
}

const ACQUIRE_ATTEMPTS: u32 = 5;

fn acquire_with(
    target_root: &Path,
    flock: impl Fn(&File) -> Result<(), TryLockError>,
) -> Result<LifecycleLock, Raised> {
    let mut path = PathBuf::new();
    for _ in 0..ACQUIRE_ATTEMPTS {
        let held = lock_git_dir(resolve_git_dir(target_root)?, &flock)?;
        let there =
            std::fs::metadata(&held.path).map_err(|e| lock_failed(&held.path, "stat", &e))?;
        let locked = held.file.as_ref().map(File::metadata).transpose();
        let locked = locked.map_err(|e| lock_failed(&held.path, "stat", &e))?;
        if locked.is_some_and(|locked| (locked.dev(), locked.ino()) == (there.dev(), there.ino())) {
            return Ok(held);
        }
        path.clone_from(&held.path);
    }
    let shown = path_text(&path);
    let message = format!(
        "the lifecycle lock on {shown} could not be taken: the directory was replaced \
         {ACQUIRE_ATTEMPTS} times while it was being locked"
    );
    Err(lock_error(message, shown, "stat", "None".to_owned()).into())
}

/// `operation` failed on the git directory at `path`.
fn lock_failed(path: &Path, operation: &str, e: &io::Error) -> ControllerError {
    let (shown, name) = (path_text(path), errno_of(e));
    let reason = e.raw_os_error().map_or("None".to_owned(), strerror);
    let message = format!(
        "the lifecycle lock on {shown} could not be taken: {operation} failed with {name} ({reason})"
    );
    lock_error(message, shown, operation, name)
}

fn lock_error(message: String, path: String, operation: &str, errno: String) -> ControllerError {
    ControllerError::new(ErrorKind::LifecycleLockError, message).with_evidence(evidence(vec![
        ("lock_path", text(path)),
        ("operation", text(operation)),
        ("errno", text(errno)),
    ]))
}

fn lock_git_dir(
    path: PathBuf,
    flock: impl Fn(&File) -> Result<(), TryLockError>,
) -> Result<LifecycleLock, Raised> {
    let failed = |operation, e: &io::Error| lock_failed(&path, operation, e);
    let file = open_read_only(&path, true).map_err(|e| failed("open", &e))?;
    loop {
        match flock(&file) {
            Ok(()) => break,
            Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(TryLockError::Error(e)) => return Err(failed("flock", &e).into()),
            Err(TryLockError::WouldBlock) => {
                let shown = path_text(&path);
                return Err(ControllerError::new(
                    ErrorKind::LifecycleWorkerActiveError,
                    format!(
                        "another Controller or a previous worker holds the lifecycle lock on \
                         {shown} -- {}",
                        holders_hint(&path)
                    ),
                )
                .with_evidence(evidence(vec![("lock_path", text(shown))]))
                .into());
            }
        }
    }
    Ok(LifecycleLock {
        path,
        file: Some(file),
    })
}

/// `os.open(path, O_RDONLY [| O_DIRECTORY] | O_CLOEXEC)`.
fn open_read_only(path: &Path, directory: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    if directory {
        options.custom_flags(O_DIRECTORY);
    }
    options.open(path)
}

// ---------------------------------------------------------------------------
// The non-acquiring probe.
// ---------------------------------------------------------------------------

/// A `/proc` line the probe cannot trust (Python's `_Unparseable`): the answer is `UNKNOWN`.
#[derive(Debug, PartialEq)]
pub(crate) struct Unparseable(pub(crate) String);

/// Why a `/proc` file could not be read as text.
#[derive(Debug)]
pub(crate) enum ProcReadError {
    /// An `OSError`: the answer is `UNKNOWN`.
    Os,
    /// A `UnicodeDecodeError`, which the probe does not catch.
    Decode(String),
}

/// The probe's view of the kernel; the parity cases replace it.
pub(crate) trait Proc {
    /// The text of `/proc/<rel_path>`.
    fn read_text(&self, rel_path: &str) -> Result<String, ProcReadError>;
    fn pid_namespace(&self) -> Option<String>;
}

pub(crate) struct SystemProc;

impl Proc for SystemProc {
    /// Reads with a buffer of more than a page. The kernel builds these files as they are read, and
    /// between two reads of `/proc/locks` an entry can move and be missed; `read_to_end` starts
    /// with a very small read, and Python does not.
    fn read_text(&self, rel_path: &str) -> Result<String, ProcReadError> {
        let mut file =
            File::open(Path::new("/proc").join(rel_path)).map_err(|_| ProcReadError::Os)?;
        let (mut bytes, mut block) = (Vec::new(), vec![0; 1 << 16]);
        loop {
            match file.read(&mut block) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&block[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Err(ProcReadError::Os),
            }
        }
        decode_text_mode(&bytes).map_err(|e| ProcReadError::Decode(e.to_string()))
    }

    fn pid_namespace(&self) -> Option<String> {
        read_pid_namespace()
    }
}

/// `/proc/self/ns/pid` (for example `pid:[4026531836]`), or `None` where it cannot be read.
pub fn read_pid_namespace() -> Option<String> {
    std::fs::read_link("/proc/self/ns/pid")
        .ok()
        .map(|link| path_text(&link))
}

/// `(mnt_id, ino)` from an `fdinfo` text; both are required.
pub(crate) fn fdinfo_ids(fdinfo: &str) -> Result<(PyInt, PyInt), Unparseable> {
    let (mut mnt_id, mut ino) = (None, None);
    for line in splitlines(fdinfo, false) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match py_strip(key) {
            "mnt_id" => mnt_id = Some(int10(py_strip(value))?),
            "ino" => ino = Some(int10(py_strip(value))?),
            _ => {}
        }
    }
    mnt_id
        .zip(ino)
        .ok_or_else(|| Unparseable("fdinfo carries no mnt_id: or no ino: line".to_owned()))
}

fn not_an_integer(text: &str) -> Unparseable {
    Unparseable(format!("not an integer: {}", py_repr_str(text)))
}

/// `_int(text, 10)`.
fn int10(text: &str) -> Result<PyInt, Unparseable> {
    py_int_from_str(text).map_err(|_| not_an_integer(text))
}

/// `_int(text, 16)`: a sign, `0x`, and single underscores between digits are allowed, and so is any
/// Unicode decimal digit. A number over 128 bits is `None`: it is an integer, and equals no device.
pub(crate) fn int16(text: &str) -> Result<Option<PyInt>, Unparseable> {
    let refused = || not_an_integer(text);
    let trimmed = py_strip(text);
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits = match digits.get(..2) {
        Some("0x" | "0X") => digits[2..].strip_prefix('_').unwrap_or(&digits[2..]),
        _ => digits,
    };
    let mut value = Some(0u128);
    for group in digits.split('_') {
        if group.is_empty() {
            return Err(refused()); // no digit, or an underscore that is not between two
        }
        for c in group.chars() {
            let digit = match c.to_digit(16) {
                Some(digit) => digit,
                None if is_decimal(c) => int10(&c.to_string())?
                    .to_i64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(refused)?,
                None => return Err(refused()),
            };
            value = value.and_then(|v| v.checked_mul(16)?.checked_add(digit.into()));
        }
    }
    value
        .map(|v| {
            let sign = if negative { "-" } else { "" };
            int10(&format!("{sign}{v}"))
        })
        .transpose()
}

/// A device as `(major, minor)`.
type Device = (Option<PyInt>, Option<PyInt>);

/// The device of the `mountinfo` line whose mount id is `mnt_id` (decimal, the third field). Any
/// line that does not parse makes the whole text unparseable, and so does a missing id.
pub(crate) fn mount_device(mountinfo: &str, mnt_id: &PyInt) -> Result<Device, Unparseable> {
    let mut found = None;
    for line in splitlines(mountinfo, false) {
        if py_strip(line).is_empty() {
            continue;
        }
        let fields = py_split_ws(line);
        if fields.len() < 3 {
            return Err(Unparseable(format!(
                "mountinfo line has too few fields: {}",
                py_repr_str(line)
            )));
        }
        let line_mnt_id = int10(fields[0])?;
        let (major, minor) = fields[2].split_once(':').ok_or_else(|| {
            Unparseable(format!(
                "mountinfo MAJ:MIN does not parse: {}",
                py_repr_str(fields[2])
            ))
        })?;
        let device = (Some(int10(major)?), Some(int10(minor)?));
        if line_mnt_id == *mnt_id {
            found = Some(device);
        }
    }
    found.ok_or_else(|| {
        let sign = if mnt_id.neg { "-" } else { "" };
        Unparseable(format!(
            "mount id {sign}{} is absent from mountinfo",
            mnt_id.digits
        ))
    })
}

/// One `/proc/locks` line. `file` is `None` for a line whose device field is `<none>`.
#[derive(Debug)]
pub(crate) struct LockEntry {
    pub(crate) is_waiter: bool,
    pub(crate) lock_type: String,
    pub(crate) file: Option<(Device, PyInt)>,
    /// The taker, as the reading pid namespace sees it.
    pub(crate) pid: PyInt,
}

/// Every line of a `/proc/locks` text (hexadecimal device, decimal inode).
pub(crate) fn lock_entries(locks: &str) -> Result<Vec<LockEntry>, Unparseable> {
    let mut entries = Vec::new();
    for line in splitlines(locks, false) {
        if py_strip(line).is_empty() {
            continue;
        }
        let bad_line = || {
            Unparseable(format!(
                "/proc/locks line does not parse: {}",
                py_repr_str(line)
            ))
        };
        let tokens = py_split_ws(line);
        if !tokens[0].ends_with(':') {
            return Err(bad_line());
        }
        let is_waiter = tokens.get(1) == Some(&"->");
        // type, flavour, access, pid, maj:min:ino, start, end
        let rest = &tokens[if is_waiter { 2 } else { 1 }..];
        if rest.len() < 7 {
            return Err(bad_line());
        }
        let pid = int10(rest[3])?;
        let file = if rest[4].starts_with("<none>") {
            None
        } else {
            let parts: Vec<&str> = rest[4].split(':').collect();
            let [major, minor, ino] = parts[..] else {
                return Err(Unparseable(format!(
                    "/proc/locks device field does not parse: {}",
                    py_repr_str(rest[4])
                )));
            };
            Some(((int16(major)?, int16(minor)?), int10(ino)?))
        };
        entries.push(LockEntry {
            is_waiter,
            lock_type: rest[0].to_owned(),
            file,
            pid,
        });
    }
    Ok(entries)
}

/// The probe of the `FLOCK` on the directory or regular file at `path`: the answer and the holders'
/// pids.
pub(crate) fn probe_open_path(
    path: &Path,
    directory: bool,
    proc: &dyn Proc,
) -> Result<(&'static str, Vec<i64>), Raised> {
    enum Failed {
        Unknown,
        Raised(WorkflowError),
    }
    impl From<ProcReadError> for Failed {
        fn from(e: ProcReadError) -> Self {
            match e {
                ProcReadError::Os => Failed::Unknown,
                ProcReadError::Decode(message) => {
                    Failed::Raised(WorkflowError::builtin("UnicodeDecodeError", message))
                }
            }
        }
    }
    impl From<Unparseable> for Failed {
        fn from(_: Unparseable) -> Self {
            Failed::Unknown
        }
    }
    let holders = || -> Result<Vec<i64>, Failed> {
        let file = open_read_only(path, directory).map_err(|_| Failed::Unknown)?;
        // The descriptor is closed before the other two reads.
        let fdinfo = proc.read_text(&format!("self/fdinfo/{}", file.as_raw_fd()));
        drop(file);
        let (mnt_id, ino) = fdinfo_ids(&fdinfo?)?;
        let device = mount_device(&proc.read_text("self/mountinfo")?, &mnt_id)?;
        let entries = lock_entries(&proc.read_text("locks")?)?;
        let ours = (device, ino);
        entries
            .iter()
            .filter(|e| !e.is_waiter && e.lock_type == "FLOCK" && e.file.as_ref() == Some(&ours))
            // The kernel's pids are 32-bit; anything wider is not a pid.
            .map(|e| e.pid.to_i64().ok_or(Failed::Unknown))
            .collect()
    };
    match holders() {
        Ok(pids) if !pids.is_empty() => Ok((HELD, pids)),
        Ok(_) => Ok((free_or_unknown(proc), Vec::new())),
        Err(Failed::Unknown) => Ok((UNKNOWN, Vec::new())),
        Err(Failed::Raised(e)) => Err(e.into()),
    }
}

/// No holder was shown. That means free only in the init pid namespace: elsewhere `/proc/locks`
/// leaves out a lock whose taker the reader cannot see.
fn free_or_unknown(proc: &dyn Proc) -> &'static str {
    if proc.pid_namespace().as_deref() == Some(INIT_PID_NAMESPACE) {
        FREE
    } else {
        UNKNOWN
    }
}

/// The probe of `target_root`'s lifecycle lock, with the holders that `proc` shows.
pub(crate) fn probe_git_dir(
    target_root: &Path,
    proc: &dyn Proc,
) -> Result<(&'static str, Vec<i64>), Raised> {
    match resolve_git_dir(target_root) {
        Ok(path) => probe_open_path(&path, true, proc),
        Err(Raised::Refusal(_)) => Ok((UNKNOWN, Vec::new())),
        Err(e) => Err(e),
    }
}

/// `HELD`, `FREE` or `UNKNOWN` for `target_root`'s lifecycle lock, never acquiring it. Everything
/// that cannot be read, parsed or resolved is `UNKNOWN`.
///
/// The error is Python's too: `/proc` text or a git directory that is not UTF-8.
pub fn probe_lifecycle_lock(target_root: &Path) -> Result<&'static str, Raised> {
    Ok(probe_git_dir(target_root, &SystemProc)?.0)
}

/// The pids `/proc/locks` names as takers of `target_root`'s lifecycle lock; empty when none is
/// shown or the probe could not read them.
pub fn lifecycle_lock_holders(target_root: &Path) -> Result<Vec<i64>, Raised> {
    Ok(probe_git_dir(target_root, &SystemProc)?.1)
}

/// The same probe for the `flock` on a regular file. A missing file is free, when read from the
/// init pid namespace, and is not created.
pub fn probe_file_lock(path: &Path) -> Result<(&'static str, Vec<i64>), Raised> {
    probe_file_lock_in(path, &SystemProc)
}

pub(crate) fn probe_file_lock_in(
    path: &Path,
    proc: &dyn Proc,
) -> Result<(&'static str, Vec<i64>), Raised> {
    let path = py_normalize(path);
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok((free_or_unknown(proc), Vec::new()));
    }
    probe_open_path(&path, false, proc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// A directory that is removed at the end, a failed assertion included.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let name = format!("wc-{tag}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `LifecycleLockErrorTest`: every `flock` failure but contention.
    #[test]
    fn a_failing_flock_is_a_lock_error_and_closes_the_descriptor() {
        let dir = Scratch::new("c2-flock");
        for (errno, name, reason) in [
            (37, "ENOLCK", "No locks available"),
            (9, "EBADF", "Bad file descriptor"),
        ] {
            let fd = std::cell::Cell::new(-1);
            let error = lock_git_dir(dir.0.clone(), |file| {
                fd.set(file.as_raw_fd());
                Err(TryLockError::Error(io::Error::from_raw_os_error(errno)))
            })
            .unwrap_err();
            let Raised::Refusal(error) = error else {
                panic!("{error:?}")
            };
            assert_eq!(error.kind, ErrorKind::LifecycleLockError);
            assert!(!error.kind.is_a(ErrorKind::LifecycleWorkerActiveError));
            let path = path_text(&dir.0);
            assert_eq!(
                error.message,
                format!(
                    "the lifecycle lock on {path} could not be taken: flock failed with {name} \
                     ({reason})"
                )
            );
            let keys: Vec<&str> = error.evidence.iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(keys, ["lock_path", "operation", "errno"]);
            let link = std::fs::read_link(format!("/proc/self/fd/{}", fd.get()));
            assert_ne!(
                link.ok().as_deref(),
                Some(dir.0.as_path()),
                "the descriptor leaked"
            );
        }
        // Nothing was held.
        drop(lock_git_dir(dir.0.clone(), File::try_lock).unwrap());
    }

    /// Another directory takes the place of the one that was opened, as often as `flock` does it.
    #[test]
    fn a_lock_on_a_directory_that_was_replaced_does_not_count() {
        let dir = Scratch::new("c45-replaced");
        let git_dir = dir.0.join(".git");
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&dir.0)
            .status();
        assert!(made.unwrap().success());
        let calls = std::cell::Cell::new(0);
        let replace = |times: u32| {
            calls.set(0);
            let (calls, dir, git_dir) = (&calls, &dir, &git_dir);
            move |file: &File| {
                calls.set(calls.get() + 1);
                if calls.get() <= times {
                    let copy = dir.0.join("copy");
                    let mut command = std::process::Command::new("cp");
                    assert!(command
                        .arg("-r")
                        .args([git_dir, &copy])
                        .status()
                        .unwrap()
                        .success());
                    std::fs::remove_dir_all(git_dir).unwrap();
                    std::fs::rename(&copy, git_dir).unwrap();
                }
                file.try_lock()
            }
        };
        let held = acquire_with(&dir.0, replace(2)).unwrap();
        assert_eq!(calls.get(), 3);
        let there = std::fs::metadata(&git_dir).unwrap().ino();
        assert_eq!(held.file().unwrap().metadata().unwrap().ino(), there);
        drop(held);
        let Err(Raised::Refusal(error)) = acquire_with(&dir.0, replace(u32::MAX)) else {
            panic!("no refusal");
        };
        assert_eq!(calls.get(), ACQUIRE_ATTEMPTS);
        assert_eq!(error.kind, ErrorKind::LifecycleLockError);
        let expected =
            "could not be taken: the directory was replaced 5 times while it was being locked";
        assert!(error.message.ends_with(expected), "{}", error.message);
        assert_eq!(error.evidence[1], ("operation".to_owned(), text("stat")));
        // It is gone when the lock is held.
        let remove = |file: &File| {
            std::fs::rename(&git_dir, dir.0.join("gone")).unwrap();
            file.try_lock()
        };
        let Err(Raised::Refusal(error)) = acquire_with(&dir.0, remove) else {
            panic!("no refusal");
        };
        assert_eq!(error.kind, ErrorKind::LifecycleLockError);
    }

    #[test]
    fn an_interrupted_flock_is_tried_again() {
        let dir = Scratch::new("c2-eintr");
        let calls = std::cell::Cell::new(0);
        let taken = lock_git_dir(dir.0.clone(), |_| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                return Err(TryLockError::Error(io::Error::from_raw_os_error(4)));
            }
            Ok(())
        });
        assert!(taken.is_ok());
        assert_eq!(calls.get(), 2);
    }

    /// `test_probe_never_takes_the_lock`: the probe runs all the time and no acquire ever fails.
    /// Neither side starts a process, so the two really interleave.
    ///
    /// It runs in a process of its own: a child that another test starts holds a copy of every descriptor
    /// until its `exec`, and so could hold the lock.
    #[test]
    fn the_probe_never_takes_the_lock() {
        const ALONE: &str = "WORKFLOW_CONTROLLER_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let name = "lock::tests::the_probe_never_takes_the_lock";
            let mut alone = std::process::Command::new(std::env::current_exe().unwrap());
            alone.args(["--exact", name, "--nocapture"]).env(ALONE, "1");
            let done = alone.output().unwrap();
            let output = String::from_utf8_lossy(&done.stdout);
            assert!(
                done.status.success(),
                "{output}{}",
                String::from_utf8_lossy(&done.stderr)
            );
            assert!(output.contains("1 passed"), "{output}");
            return;
        }
        let dir = Scratch::new("c2-probe");
        let stop = AtomicBool::new(false);
        let (acquires, answers) = std::thread::scope(|scope| {
            let prober = scope.spawn(|| {
                let mut answers = Vec::new();
                while !stop.load(Ordering::Relaxed) && answers.len() < 1_000_000 {
                    answers.push(probe_open_path(&dir.0, true, &SystemProc).unwrap().0);
                }
                answers
            });
            let end = Instant::now() + Duration::from_millis(1000);
            let (mut acquires, mut failed) = (0, None);
            while Instant::now() < end && failed.is_none() {
                failed = lock_git_dir(dir.0.clone(), File::try_lock).err();
                acquires += 1;
            }
            stop.store(true, Ordering::Relaxed);
            assert!(failed.is_none(), "{failed:?}");
            (acquires, prober.join().unwrap())
        });
        assert!(acquires > 10 && answers.len() > 10);
        let free = free_or_unknown(&SystemProc);
        assert!(answers.iter().all(|a| *a == HELD || *a == free));
    }

    /// Python's probe does not catch it.
    #[test]
    fn proc_text_that_is_not_utf8_is_an_error() {
        struct Odd;
        impl Proc for Odd {
            fn read_text(&self, _: &str) -> Result<String, ProcReadError> {
                let e = decode_text_mode(b"ab\xff").unwrap_err();
                Err(ProcReadError::Decode(e.to_string()))
            }
            fn pid_namespace(&self) -> Option<String> {
                None
            }
        }
        let dir = Scratch::new("c2-decode");
        let error = probe_open_path(&dir.0, true, &Odd).unwrap_err();
        assert_eq!(error.class_name(), "UnicodeDecodeError");
        let text = "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte";
        assert_eq!(error.to_string(), text);
    }
}
