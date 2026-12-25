//! The port's audited system calls (decision D-020), in two groups:
//! - files: `access(2)` for `os.access(path, os.F_OK | os.X_OK)` and `linkat(2)` for
//!   `os.link(src, dst)`;
//! - processes, for `workflow_platform::process` only: the SIGINT handler, pipes, `poll`,
//!   sessions, group signals, a look at a child without reaping it, and `execv`.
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

use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

use crate::errors::WorkflowError;

// The structures and constants below hold for these targets only.
#[cfg(not(all(
    target_os = "linux",
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_env = "gnu", target_env = "musl"),
)))]
compile_error!("sys_access.rs supports only 64-bit Linux on x86_64 and aarch64 (glibc or musl)");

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

const SIGINT: c_int = 2;
const SIG_DFL: usize = 0;
const SA_RESTART: c_int = 0x1000_0000;
const O_NONBLOCK: c_int = 0o4000;
const O_CLOEXEC: c_int = 0o2_000_000;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const P_PID: c_int = 1;
const WNOHANG: c_int = 1;
const WEXITED: c_int = 4;
const WNOWAIT: c_int = 0x0100_0000;
const ESRCH: i32 = 3;
const ECHILD: i32 = 10;

/// The C library's `struct sigaction`, not the kernel's.
#[repr(C)]
struct SigAction {
    handler: usize,
    mask: [u64; 16],
    flags: c_int,
    restorer: usize,
}

/// The start of `siginfo_t` as `waitid` fills it, padded to its 128 bytes.
#[repr(C, align(8))]
struct SigInfo {
    signo: c_int,
    errno: c_int,
    code: c_int,
    pad: c_int,
    pid: c_int,
    rest: [c_int; 27],
}

const _: () = assert!(size_of::<SigAction>() == 152 && size_of::<SigInfo>() == 128);

extern "C" {
    fn __errno_location() -> *mut c_int;
    fn write(fd: c_int, data: *const c_void, count: usize) -> isize;
    fn sigaction(signal: c_int, new: *const SigAction, old: *mut SigAction) -> c_int;
    fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    #[link_name = "poll"]
    fn c_poll(fds: *mut PollFd<'_>, count: c_ulong, timeout: c_int) -> c_int;
    fn setsid() -> c_int;
    fn getpgid(pid: c_int) -> c_int;
    fn getsid(pid: c_int) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn killpg(pgid: c_int, signal: c_int) -> c_int;
    fn waitid(kind: c_int, id: c_int, info: *mut SigInfo, options: c_int) -> c_int;
    fn execv(program: *const c_char, args: *const *const c_char) -> c_int;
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
pub(crate) fn link_follow(src: &CStr, dst: &CStr) -> io::Result<()> {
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
        Err(io::Error::last_os_error())
    }
}

/// The value of a call that reports an error as -1, with errno read straight after it.
fn checked(result: c_int) -> io::Result<c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPT_PIPES: [AtomicI32; 2] = [AtomicI32::new(-1), AtomicI32::new(-1)];

/// Set by the SIGINT handler. The reader clears it.
pub fn interrupt_flag() -> &'static AtomicBool {
    &INTERRUPTED
}

/// Runs between any two instructions of any thread: only atomics and `write(2)` are allowed.
extern "C" fn on_sigint(_signal: c_int) {
    // SAFETY: the C library gives a valid pointer to this thread's errno.
    let errno = unsafe { __errno_location() };
    // SAFETY: `errno` is valid for this thread, and nothing else uses it during the handler.
    let saved = unsafe { errno.read() };
    INTERRUPTED.store(true, Ordering::SeqCst);
    for pipe in &INTERRUPT_PIPES {
        let fd = pipe.load(Ordering::SeqCst);
        // SAFETY: the byte is static, and `catch_sigint` gave up the ownership of `fd`, so it
        // stays open. The pipe does not block; a full one already wakes its reader.
        unsafe { write(fd, b"!".as_ptr().cast(), 1) };
    }
    // SAFETY: as for the read above.
    unsafe { errno.write(saved) };
}

/// Install the SIGINT handler, which sets [`interrupt_flag`] and then writes a byte to each
/// pipe. Only when SIGINT has its default action; otherwise nothing changes and the answer is
/// `false`. The pipes must be non-blocking; they stay open until the process ends.
pub fn catch_sigint(pipes: [OwnedFd; 2]) -> io::Result<bool> {
    let mut action = SigAction {
        handler: SIG_DFL,
        mask: [0; 16],
        flags: 0,
        restorer: 0,
    };
    // SAFETY: a null new action only reads; `action` has the C layout and is writable.
    checked(unsafe { sigaction(SIGINT, std::ptr::null(), &mut action) })?;
    if action.handler != SIG_DFL {
        return Ok(false);
    }
    for (slot, pipe) in INTERRUPT_PIPES.iter().zip(pipes) {
        slot.store(pipe.into_raw_fd(), Ordering::SeqCst);
    }
    action = SigAction {
        handler: on_sigint as extern "C" fn(c_int) as usize,
        mask: [0; 16],
        flags: SA_RESTART,
        restorer: 0,
    };
    // SAFETY: `action` has the C layout and outlives the call; the handler has the signature
    // that flags without SA_SIGINFO ask for, and does only what a signal handler may do.
    checked(unsafe { sigaction(SIGINT, &action, std::ptr::null_mut()) })?;
    Ok(true)
}

/// The signals this module sends or resets. Their numbers are the same on both architectures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Interrupt = 2,
    Kill = 9,
    Pipe = 13,
    Terminate = 15,
    FileSize = 25,
}

/// Give `signal` its default action.
pub fn default_action(signal: Signal) -> io::Result<()> {
    let action = SigAction {
        handler: SIG_DFL,
        mask: [0; 16],
        flags: 0,
        restorer: 0,
    };
    // SAFETY: `action` has the C layout and outlives the call; the default action runs no code
    // of ours.
    checked(unsafe { sigaction(signal as c_int, &action, std::ptr::null_mut()) }).map(drop)
}

/// End this process as SIGINT ends one that does not handle it. It returns only if the signal
/// did not end the process, because it is blocked for instance.
pub fn end_by_sigint() -> io::Result<()> {
    default_action(Signal::Interrupt)?;
    let own = std::process::id() as c_int;
    // SAFETY: plain integers; the id is this process's own, so no other process is signalled.
    checked(unsafe { kill(own, SIGINT) }).map(drop)
}

/// A pipe, `(read end, write end)`. Neither end blocks or passes to a started program.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: `fds` has room for the two descriptors that the call writes.
    checked(unsafe { pipe2(fds.as_mut_ptr(), O_NONBLOCK | O_CLOEXEC) })?;
    // SAFETY: the call succeeded, so this is a new descriptor that nothing else owns.
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    // SAFETY: as above, for the other end.
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read, write))
}

/// A descriptor to wait for, borrowed so that it stays open meanwhile (`struct pollfd`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PollFd<'fd> {
    fd: c_int,
    events: i16,
    found: i16,
    borrowed: PhantomData<&'fd OwnedFd>,
}

impl<'fd> PollFd<'fd> {
    fn new(fd: &'fd impl AsFd, events: i16) -> PollFd<'fd> {
        PollFd {
            fd: fd.as_fd().as_raw_fd(),
            events,
            found: 0,
            borrowed: PhantomData,
        }
    }

    pub fn readable(fd: &'fd impl AsFd) -> PollFd<'fd> {
        PollFd::new(fd, POLLIN)
    }

    pub fn writable(fd: &'fd impl AsFd) -> PollFd<'fd> {
        PollFd::new(fd, POLLOUT)
    }

    /// Whether the last [`poll`] found it ready, at its end or failed: the next read or write
    /// does not wait.
    pub fn is_ready(&self) -> bool {
        self.found != 0
    }
}

/// `poll(2)`, once. A signal ends it with [`io::ErrorKind::Interrupted`], SA_RESTART or not.
/// The timeout is rounded up to a millisecond.
pub fn poll(fds: &mut [PollFd<'_>], timeout: Option<Duration>) -> io::Result<()> {
    let timeout = timeout.map_or(-1, |t| {
        c_int::try_from(t.as_nanos().div_ceil(1_000_000)).unwrap_or(c_int::MAX)
    });
    // SAFETY: `PollFd` has the layout of `struct pollfd`, the pointer and the length are those
    // of one writable slice, and the borrows keep the descriptors open.
    checked(unsafe { c_poll(fds.as_mut_ptr(), fds.len() as c_ulong, timeout) }).map(drop)
}

/// Make this process the leader of a new session and of a new group in it.
pub fn new_session() -> io::Result<()> {
    // SAFETY: takes no argument and touches no memory of ours.
    checked(unsafe { setsid() }).map(drop)
}

/// `os.getpgid(pid)`; 0 is this process.
pub fn group_of(pid: i32) -> io::Result<i32> {
    // SAFETY: a plain integer; the call only reads kernel state.
    checked(unsafe { getpgid(pid) })
}

/// `os.getsid(pid)`; 0 is this process.
pub fn session_of(pid: i32) -> io::Result<i32> {
    // SAFETY: a plain integer; the call only reads kernel state.
    checked(unsafe { getsid(pid) })
}

/// Whether a signal may go to the group `pgid`. Group 1 stands for every process of the user,
/// 0 for our own group, and a negative number for no group; our own group is refused too.
pub fn signalable_group(pgid: i32) -> bool {
    pgid > 1 && group_of(0).is_ok_and(|own| own != pgid)
}

/// Send `signal` to the group `pgid`. A group that is not [`signalable_group`] is refused with
/// [`io::ErrorKind::InvalidInput`].
pub fn signal_group(pgid: i32, signal: Signal) -> io::Result<()> {
    if !signalable_group(pgid) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to signal the process group {pgid}"),
        ));
    }
    // SAFETY: plain integers; the check above keeps the signal to one group that is not ours.
    checked(unsafe { killpg(pgid, signal as c_int) }).map(drop)
}

/// Whether the group `pgid` has a process, a zombie included (`os.killpg(pgid, 0)`). An error
/// says nothing about the group; an id of 1 or less is always one.
pub fn group_exists(pgid: i32) -> io::Result<bool> {
    if pgid <= 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{pgid} is not the id of one process group"),
        ));
    }
    // SAFETY: plain integers; signal 0 only asks and is never delivered.
    match checked(unsafe { killpg(pgid, 0) }) {
        Ok(_) => Ok(true),
        Err(e) if e.raw_os_error() == Some(ESRCH) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether the child `pid` has ended, without reaping it: until it is reaped, its id and its
/// group's id cannot be reused. A process that is not our child, or no longer, counts as ended.
pub fn has_exited(pid: i32) -> io::Result<bool> {
    let mut info = SigInfo {
        signo: 0,
        errno: 0,
        code: 0,
        pad: 0,
        pid: 0,
        rest: [0; 27],
    };
    // SAFETY: `info` has the size and alignment of `siginfo_t` and is writable; the rest are
    // plain integers.
    let result = unsafe { waitid(P_PID, pid, &mut info, WEXITED | WNOHANG | WNOWAIT) };
    match checked(result) {
        Ok(_) => Ok(info.pid != 0),
        Err(e) if e.raw_os_error() == Some(ECHILD) => Ok(true),
        Err(e) => Err(e),
    }
}

/// Replace this process by `program`, a path, with this process's environment. It returns only
/// when that failed. `std`'s `exec` would run a file without a valid header through `sh`.
pub fn execute(program: &CStr, args: &[CString]) -> io::Error {
    let mut pointers: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
    pointers.push(std::ptr::null());
    // SAFETY: `program` and every argument are NUL-terminated strings that outlive the call,
    // and the list of pointers ends with a null one.
    unsafe { execv(program.as_ptr(), pointers.as_ptr()) };
    io::Error::last_os_error()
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

    #[test]
    fn group_ids_that_are_no_worker_group_are_refused() {
        // Signals are refused before any call; the calls themselves are tested in
        // workflow-platform, in a PID namespace.
        let own = group_of(0).unwrap();
        for pgid in [1, 0, -1, i32::MIN, own] {
            assert!(!signalable_group(pgid), "{pgid}");
        }
        assert!(signalable_group(i32::MAX));
        for pgid in [1, 0, -1] {
            let err = group_exists(pgid).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        }
        assert!(!group_exists(i32::MAX).unwrap());
    }

    #[test]
    fn poll_and_pipe() {
        use std::io::{Read, Write};
        let (read, write) = pipe().unwrap();
        let mut fds = [PollFd::readable(&read), PollFd::writable(&write)];
        poll(&mut fds, Some(Duration::ZERO)).unwrap();
        assert_eq!(fds.map(|fd| fd.is_ready()), [false, true]);
        let mut read = std::fs::File::from(read);
        let empty = read.read(&mut [0; 8]).unwrap_err();
        assert_eq!(empty.kind(), std::io::ErrorKind::WouldBlock);
        std::fs::File::from(write).write_all(b"x").unwrap();
        let mut fds = [PollFd::readable(&read)];
        poll(&mut fds, None).unwrap();
        assert!(fds[0].is_ready());
    }

    #[test]
    fn a_look_at_a_child_does_not_reap_it() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read line; exit 3"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        assert!(!has_exited(pid).unwrap());
        drop(child.stdin.take());
        while !has_exited(pid).unwrap() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(child.wait().unwrap().code(), Some(3));
        assert!(has_exited(pid).unwrap());
    }
}
