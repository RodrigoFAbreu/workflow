//! The port's audited system calls (decision D-020), in five groups:
//! - files: `access(2)` for `os.access(path, os.F_OK | os.X_OK)` and `linkat(2)` for
//!   `os.link(src, dst)`;
//! - processes, for `workflow_platform::process` and the Controller's worker and anchor only:
//!   the SIGINT and SIGUSR1 handlers, pipes, `poll`, sessions, signals to a group or to one
//!   process, a look at a child without reaping it, reaping one child, the child subreaper,
//!   `execv`, giving up an inherited descriptor, and choosing which ones the next program gets
//!   ([`keep_open_files`] is for every program);
//! - random bytes (`getrandom`), for every program;
//! - the user ids, for the Manager and the Controller, and the host's name, for the Controller;
//! - the Controller's live display: `localtime_r` for local times, and how full a pipe is.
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

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr, CString};
use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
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
const SIGUSR1: c_int = 10;
const SIG_DFL: usize = 0;
const SA_RESTART: c_int = 0x1000_0000;
const O_NONBLOCK: c_int = 0o4000;
const O_CLOEXEC: c_int = 0o2_000_000;
const F_DUPFD: c_int = 0;
const F_GETFD: c_int = 1;
const F_SETFD: c_int = 2;
const F_GETPIPE_SZ: c_int = 1032;
const FIONREAD: c_ulong = 0x541B;
const FD_CLOEXEC: c_int = 1;
const EBADF: i32 = 9;
const SC_OPEN_MAX: c_int = 4;
/// How many numbers [`open_files`] tries at most: the highest limit of open files that Linux allows
/// where nobody has raised `fs.nr_open`. It takes a quarter of a second.
const MOST_OPEN_FILES: c_long = 1 << 20;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const P_PID: c_int = 1;
const WNOHANG: c_int = 1;
const WEXITED: c_int = 4;
const WNOWAIT: c_int = 0x0100_0000;
const ESRCH: i32 = 3;
const ECHILD: i32 = 10;
const PR_SET_CHILD_SUBREAPER: c_int = 36;
const PR_GET_CHILD_SUBREAPER: c_int = 37;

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

/// `struct tm`.
#[repr(C)]
struct Tm {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: *const c_char,
}

const _: () = assert!(size_of::<Tm>() == 56);
const _: () = assert!(size_of::<SigAction>() == 152 && size_of::<SigInfo>() == 128);

extern "C" {
    fn __errno_location() -> *mut c_int;
    fn write(fd: c_int, data: *const c_void, count: usize) -> isize;
    fn getrandom(data: *mut c_void, count: usize, flags: c_uint) -> isize;
    fn sigaction(signal: c_int, new: *const SigAction, old: *mut SigAction) -> c_int;
    fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    #[link_name = "poll"]
    fn c_poll(fds: *mut PollFd<'_>, count: c_ulong, timeout: c_int) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn localtime_r(time: *const i64, result: *mut Tm) -> *mut Tm;
    fn sysconf(name: c_int) -> c_long;
    fn dup2(from: c_int, to: c_int) -> c_int;
    fn setsid() -> c_int;
    fn getpgid(pid: c_int) -> c_int;
    fn getsid(pid: c_int) -> c_int;
    fn getuid() -> c_uint;
    fn geteuid() -> c_uint;
    fn gethostname(name: *mut c_char, size: usize) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn killpg(pgid: c_int, signal: c_int) -> c_int;
    fn waitid(kind: c_int, id: c_int, info: *mut SigInfo, options: c_int) -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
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

/// Write a byte to each pipe. For signal handlers, which run between any two instructions of any
/// thread: only atomics and `write(2)` are allowed.
fn wake(pipes: &[AtomicI32]) {
    // SAFETY: the C library gives a valid pointer to this thread's errno.
    let errno = unsafe { __errno_location() };
    // SAFETY: `errno` is valid for this thread, and nothing else uses it during the handler.
    let saved = unsafe { errno.read() };
    for pipe in pipes {
        let fd = pipe.load(Ordering::SeqCst);
        // SAFETY: the byte is static, and the function that installed the handler gave up the
        // ownership of `fd`, so it stays open. The pipe does not block; a full one already wakes
        // its reader.
        unsafe { write(fd, b"!".as_ptr().cast(), 1) };
    }
    // SAFETY: as for the read above.
    unsafe { errno.write(saved) };
}

/// `os.urandom`: fills `buf` from the kernel's generator, which needs no device file.
pub(crate) fn random(buf: &mut [u8]) -> io::Result<()> {
    // The kernel gives up to 256 bytes in one piece.
    for part in buf.chunks_mut(256) {
        loop {
            // SAFETY: `part` is writable for its length, and the call keeps no pointer.
            let done = unsafe { getrandom(part.as_mut_ptr().cast(), part.len(), 0) };
            if usize::try_from(done) == Ok(part.len()) {
                break;
            }
            let error = io::Error::last_os_error();
            if done < 0 && error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    Ok(())
}

extern "C" fn on_sigint(_signal: c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
    wake(&INTERRUPT_PIPES);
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

static USR1_PIPE: [AtomicI32; 1] = [AtomicI32::new(-1)];

extern "C" fn on_sigusr1(_signal: c_int) {
    wake(&USR1_PIPE);
}

/// Install a SIGUSR1 handler that writes a byte to `pipe`, which must be non-blocking and stays
/// open until the process ends.
pub fn catch_sigusr1(pipe: OwnedFd) -> io::Result<()> {
    USR1_PIPE[0].store(pipe.into_raw_fd(), Ordering::SeqCst);
    let action = SigAction {
        handler: on_sigusr1 as extern "C" fn(c_int) as usize,
        mask: [0; 16],
        flags: SA_RESTART,
        restorer: 0,
    };
    // SAFETY: as for the SIGINT handler: the layout, the lifetime, the handler's signature, and
    // a handler that does only what it may.
    checked(unsafe { sigaction(SIGUSR1, &action, std::ptr::null_mut()) }).map(drop)
}

/// Make the number `fd`, a descriptor inherited from the program that started this one, stand
/// for the open file of `file` instead. That closes what it stood for, and the number itself
/// stays in use. A descriptor with `FD_CLOEXEC` was not inherited and is refused with
/// [`io::ErrorKind::InvalidInput`].
pub fn replace_inherited(fd: RawFd, file: &impl AsFd) -> io::Result<()> {
    // SAFETY: plain integers; the call only reads the descriptor's flags.
    let flags = checked(unsafe { fcntl(fd, F_GETFD) })?;
    if flags & FD_CLOEXEC != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the descriptor {fd} was not inherited"),
        ));
    }
    // SAFETY: `std` opens every descriptor with FD_CLOEXEC, so no object of this process owns
    // `fd`. The standard streams are only borrowed, and stay open under their numbers. `file` is
    // borrowed, so it is open.
    checked(unsafe { dup2(file.as_fd().as_raw_fd(), fd) }).map(drop)
}

/// Keep the descriptor `fd` from the program that this process becomes.
pub fn close_on_exec(fd: RawFd) -> io::Result<()> {
    // SAFETY: plain integers; the call changes only what an `exec` does with the descriptor.
    checked(unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) }).map(drop)
}

/// The flags of the descriptor `fd`; an error when it is not open.
fn descriptor_flags(fd: RawFd) -> io::Result<c_int> {
    // SAFETY: a plain integer; the call only reads the descriptor's flags.
    checked(unsafe { fcntl(fd, F_GETFD) })
}

/// The open files of this process but the standard streams. As in Python's `close_fds` they come
/// from `/proc/self/fd`, and where that cannot be listed every number up to the limit of open files
/// is tried. The descriptor of the listing itself is closed by then, and not among them.
fn open_files() -> Vec<RawFd> {
    open_files_from(Path::new("/proc/self/fd"))
}

fn open_files_from(listing: &Path) -> Vec<RawFd> {
    let listed = || -> io::Result<Vec<RawFd>> {
        let open: Vec<_> = std::fs::read_dir(listing)?.collect::<Result<_, _>>()?;
        let number = |fd: &std::fs::DirEntry| fd.file_name().to_str()?.parse().ok();
        Ok(open.iter().filter_map(number).collect())
    };
    let numbers = listed().unwrap_or_else(|_| {
        // SAFETY: the call reads a limit of this process.
        (0..numbers_to_try(unsafe { sysconf(SC_OPEN_MAX) })).collect()
    });
    let is_open = |fd: &RawFd| *fd > 2 && descriptor_flags(*fd).is_ok();
    numbers.into_iter().filter(is_open).collect()
}

/// `limit` is negative when there is none. Python tries 256 numbers then.
fn numbers_to_try(limit: c_long) -> RawFd {
    let tried = if limit < 0 {
        MOST_OPEN_FILES
    } else {
        limit.min(MOST_OPEN_FILES)
    };
    tried as RawFd
}

/// Keep every open file but the standard streams from the programs that this process starts or
/// becomes, as Python's `close_fds` does: also one that this process inherited. It stays open here.
/// What the standard library opens later is kept from them anyway. A `main` calls it before it
/// starts a program.
pub fn keep_open_files() -> io::Result<()> {
    for fd in open_files() {
        match close_on_exec(fd) {
            // Another thread has closed it since.
            Err(e) if e.raw_os_error() != Some(EBADF) => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// The open files but the standard streams that this process would hand on to a program: before
/// [`keep_open_files`], those that it inherited.
pub fn inherited_files() -> io::Result<Vec<RawFd>> {
    let handed_on = |fd: &RawFd| descriptor_flags(*fd).is_ok_and(|flags| flags & FD_CLOEXEC == 0);
    Ok(open_files().into_iter().filter(handed_on).collect())
}

/// Hand the descriptor `fd` on to the programs that this process starts or becomes.
pub fn keep_over_exec(fd: RawFd) -> io::Result<()> {
    // SAFETY: plain integers; the call changes only what an `exec` does with the descriptor.
    checked(unsafe { fcntl(fd, F_SETFD, 0) }).map(drop)
}

/// Duplicate `file` to a free number of 3 or higher that the program which this process becomes
/// gets too, and return the number. It stays open until this process ends. A program that another
/// thread starts would also get it, so this is only for a process that is about to `exec`.
pub fn duplicate_for_exec(file: &impl AsFd) -> io::Result<RawFd> {
    const FIRST: c_int = 3;
    // SAFETY: `file` is borrowed, so it is open; the rest are plain integers.
    checked(unsafe { fcntl(file.as_fd().as_raw_fd(), F_DUPFD, FIRST) })
}

/// The signals this module sends or resets. Their numbers are the same on both architectures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Interrupt = 2,
    Kill = 9,
    User1 = 10,
    Pipe = 13,
    Terminate = 15,
    Child = 17,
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

/// Let this process see how its programs end, whatever started it. Where SIGCHLD is ignored, the
/// system forgets a program's exit code, and every wait for one fails with `ECHILD`. A started
/// program would ignore it too, so it gets the default action back as well.
///
/// The first act of a `main`, before a program is started.
pub fn keep_exit_codes() -> io::Result<()> {
    default_action(Signal::Child)
}

extern "C" fn on_file_size(_signal: c_int) {}

/// Let a write beyond the limit on file sizes fail with `EFBIG`, as Python does, instead of ending
/// this process. A handler, because a program started later gets the default action back.
pub fn outlive_file_size_limit() -> io::Result<()> {
    let action = SigAction {
        handler: on_file_size as extern "C" fn(c_int) as usize,
        mask: [0; 16],
        flags: SA_RESTART,
        restorer: 0,
    };
    // SAFETY: `action` has the C layout and outlives the call; the handler has the signature
    // that flags without SA_SIGINFO ask for, and does nothing.
    checked(unsafe { sigaction(Signal::FileSize as c_int, &action, std::ptr::null_mut()) })
        .map(drop)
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

    /// Whether the last [`poll`] found room for a write, not only a failure (`POLLOUT`).
    pub fn has_room(&self) -> bool {
        self.found & POLLOUT != 0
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

/// `os.getuid()`, which cannot fail.
pub fn user_id() -> u32 {
    // SAFETY: takes no argument and touches no memory.
    unsafe { getuid() }
}

/// `socket.gethostname()`, as bytes. It needs no `/proc`.
pub fn host_name() -> io::Result<Vec<u8>> {
    let mut name = [0_u8; 1024];
    // SAFETY: the buffer is valid for the size given, which leaves its last byte zero.
    checked(unsafe { gethostname(name.as_mut_ptr().cast(), name.len() - 1) })?;
    let text = name.split(|byte| *byte == 0).next();
    Ok(text.unwrap_or_default().to_vec())
}

/// `os.geteuid()`, which cannot fail.
pub fn effective_user_id() -> u32 {
    // SAFETY: takes no argument and touches no memory.
    unsafe { geteuid() }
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

/// The id of one process. 0 and the negative ids stand for groups or for every process.
fn one_process(pid: i32) -> io::Result<c_int> {
    if pid < 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{pid} is not the id of one process"),
        ));
    }
    Ok(pid)
}

/// Send `signal` to the process `pid` (`os.kill`). An id below 1 is refused with
/// [`io::ErrorKind::InvalidInput`].
pub fn signal_process(pid: i32, signal: Signal) -> io::Result<()> {
    let pid = one_process(pid)?;
    // SAFETY: plain integers; the check above keeps the signal to one process.
    checked(unsafe { kill(pid, signal as c_int) }).map(drop)
}

/// Reap the child `pid` if it has ended (`os.waitpid(pid, os.WNOHANG)`): whether it was reaped.
/// Its exit status is lost. An id below 1 is refused with [`io::ErrorKind::InvalidInput`].
pub fn reap(pid: i32) -> io::Result<bool> {
    let pid = one_process(pid)?;
    // SAFETY: a null status is allowed and nothing is written; the check above keeps the call to
    // one child, and WNOHANG makes it return at once.
    checked(unsafe { waitpid(pid, std::ptr::null_mut(), WNOHANG) }).map(|reaped| reaped == pid)
}

/// Whether this process is a child subreaper: the parent of descendants that lose theirs.
pub fn child_subreaper() -> io::Result<bool> {
    let mut value: c_int = 0;
    let none: c_ulong = 0;
    // SAFETY: this option writes one `int` to its second argument, which is writable and outlives
    // the call; the others are the zeros that the option asks for.
    checked(unsafe { prctl(PR_GET_CHILD_SUBREAPER, &raw mut value, none, none, none) })?;
    Ok(value != 0)
}

/// Make this process a child subreaper, or an ordinary process again.
pub fn set_child_subreaper(on: bool) -> io::Result<()> {
    let (on, none) = (c_ulong::from(on), 0 as c_ulong);
    // SAFETY: plain integers of the width that the call reads; it touches no memory of ours.
    checked(unsafe { prctl(PR_SET_CHILD_SUBREAPER, on, none, none, none) }).map(drop)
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

/// The size of a pipe and how many bytes in it are not read yet.
pub fn pipe_fill(pipe: &impl AsFd) -> io::Result<(usize, usize)> {
    let fd = pipe.as_fd().as_raw_fd();
    // SAFETY: the borrow keeps the descriptor open; the command takes no argument.
    let size = checked(unsafe { fcntl(fd, F_GETPIPE_SZ) })?;
    let mut unread: c_int = 0;
    // SAFETY: the borrow keeps the descriptor open; FIONREAD writes one `int`.
    checked(unsafe { ioctl(fd, FIONREAD, &raw mut unread) })?;
    let count = |n: c_int| usize::try_from(n).unwrap_or(0);
    Ok((count(size), count(unread)))
}

/// A time on the local calendar, with the abbreviation of its zone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalTime {
    pub year: i64,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
    pub zone: String,
}

/// `time.localtime(epoch)`: `TZ` or `/etc/localtime`, as the C library reads them at its first
/// use. `None` when the year does not fit.
pub fn local_time(epoch: i64) -> Option<LocalTime> {
    let mut tm = Tm {
        sec: 0,
        min: 0,
        hour: 0,
        mday: 0,
        mon: 0,
        year: 0,
        wday: 0,
        yday: 0,
        isdst: 0,
        gmtoff: 0,
        zone: std::ptr::null(),
    };
    // SAFETY: `time_t` is an `i64` on these targets, `Tm` has the layout of `struct tm`, and
    // both pointers are valid for the call.
    if unsafe { localtime_r(&epoch, &mut tm) }.is_null() {
        return None;
    }
    let zone = if tm.zone.is_null() {
        String::new()
    } else {
        // SAFETY: the C library points to a NUL-terminated name that it keeps as long as the
        // zone does not change; nothing here calls `tzset`, and the name is copied at once.
        unsafe { CStr::from_ptr(tm.zone) }
            .to_string_lossy()
            .into_owned()
    };
    Some(LocalTime {
        year: i64::from(tm.year) + 1900,
        month: tm.mon + 1,
        day: tm.mday,
        hour: tm.hour,
        minute: tm.min,
        second: tm.sec,
        zone,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The system counts whole milliseconds.
    #[test]
    fn a_wait_is_not_shorter_than_asked_for() {
        let (read, _write) = std::io::pipe().unwrap();
        let (asked, start) = (Duration::from_micros(900), std::time::Instant::now());
        poll(&mut [PollFd::readable(&read)], Some(asked)).unwrap();
        assert!(start.elapsed() >= asked);
    }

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
    fn only_an_inherited_descriptor_is_replaced() {
        let null = std::fs::File::open("/dev/null").unwrap();
        let own = std::fs::File::open("/dev/zero").unwrap();
        let refused = replace_inherited(own.as_raw_fd(), &null).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        let closed = replace_inherited(i32::MAX, &null).unwrap_err();
        assert_eq!(closed.raw_os_error(), Some(9));
    }

    #[test]
    fn a_descriptor_is_kept_for_the_next_program_or_from_it() {
        let null = std::fs::File::open("/dev/null").unwrap();
        let flags = descriptor_flags;
        let copy = duplicate_for_exec(&null).unwrap();
        assert!(copy >= 3);
        assert_eq!(flags(copy).unwrap(), 0);
        assert_eq!(flags(null.as_raw_fd()).unwrap(), FD_CLOEXEC);
        close_on_exec(copy).unwrap();
        assert_eq!(flags(copy).unwrap(), FD_CLOEXEC);
        let other = duplicate_for_exec(&null).unwrap();
        // Without `/proc` the numbers are tried.
        for open in [open_files(), open_files_from(Path::new("/dev/null/fd"))] {
            for fd in [null.as_raw_fd(), copy, other] {
                assert!(open.contains(&fd), "{fd} {open:?}");
            }
            assert!(![0, 1, 2].iter().any(|fd| open.contains(fd)));
        }
        let inherited = inherited_files().unwrap();
        assert!(inherited.contains(&other));
        assert!(![0, 1, 2, copy, null.as_raw_fd()]
            .iter()
            .any(|fd| inherited.contains(fd)));
        keep_open_files().unwrap();
        for fd in [copy, other] {
            assert_eq!(flags(fd).unwrap(), FD_CLOEXEC);
        }
        // The standard streams stay for the programs.
        assert_eq!(flags(0).unwrap(), 0);
        keep_over_exec(other).unwrap();
        assert_eq!(flags(other).unwrap(), 0);
        // SAFETY: as below.
        drop(unsafe { OwnedFd::from_raw_fd(other) });
        // SAFETY: the copy is open and nothing else owns it.
        drop(unsafe { OwnedFd::from_raw_fd(copy) });
        assert_eq!(close_on_exec(i32::MAX).unwrap_err().raw_os_error(), Some(9));
    }

    #[test]
    fn the_numbers_to_try_have_an_end() {
        for (limit, tried) in [(64, 64), (1 << 20, 1 << 20), (1 << 30, 1 << 20)] {
            assert_eq!(numbers_to_try(limit), tried);
        }
        assert_eq!(numbers_to_try(-1), 1 << 20);
    }

    #[test]
    fn ids_that_are_no_single_process_are_refused() {
        for pid in [0, -1, i32::MIN] {
            let kill = signal_process(pid, Signal::Kill).unwrap_err();
            assert_eq!(kill.kind(), io::ErrorKind::InvalidInput, "{pid}");
            assert_eq!(kill.raw_os_error(), None, "{pid}");
            let reap = reap(pid).unwrap_err();
            assert_eq!(reap.kind(), io::ErrorKind::InvalidInput, "{pid}");
            assert_eq!(reap.raw_os_error(), None, "{pid}");
        }
        // Over the kernel's largest id.
        let missing = signal_process(i32::MAX, Signal::Kill).unwrap_err();
        assert_eq!(missing.raw_os_error(), Some(ESRCH));
        assert_eq!(reap(i32::MAX).unwrap_err().raw_os_error(), Some(ECHILD));
    }

    #[test]
    fn one_child_is_signalled_and_reaped() {
        // It ends by itself when this test does.
        let mut child = std::process::Command::new("cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        assert!(!reap(pid).unwrap());
        signal_process(pid, Signal::Kill).unwrap();
        while !reap(pid).unwrap() {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(reap(pid).unwrap_err().raw_os_error(), Some(ECHILD));
        assert_eq!(child.wait().unwrap_err().raw_os_error(), Some(ECHILD));
    }

    #[test]
    fn the_child_subreaper_is_set_and_given_up() {
        let before = child_subreaper().unwrap();
        for on in [true, false, before] {
            set_child_subreaper(on).unwrap();
            assert_eq!(child_subreaper().unwrap(), on);
        }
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

    #[test]
    fn a_pipe_tells_its_size_and_what_is_unread() {
        let (read, write) = pipe().unwrap();
        let (size, unread) = pipe_fill(&write).unwrap();
        assert!(size >= 4096);
        assert_eq!(unread, 0);
        let mut file = std::fs::File::from(write);
        io::Write::write_all(&mut file, b"hello").unwrap();
        assert_eq!(pipe_fill(&file).unwrap(), (size, 5));
        let mut fds = [PollFd::writable(&file)];
        poll(&mut fds, Some(Duration::ZERO)).unwrap();
        assert!(fds[0].has_room());
        drop(read);
        let plain = std::fs::File::open("/dev/null").unwrap();
        assert!(pipe_fill(&plain).is_err());
    }

    #[test]
    fn a_local_time_is_a_calendar_date() {
        // Every zone is within a day of UTC.
        let at = local_time(1_790_386_810).unwrap();
        assert_eq!((at.year, at.month), (2026, 9));
        assert!((25..=27).contains(&at.day));
        assert_eq!(at.second, 10);
        assert!(!at.zone.is_empty());
        assert_eq!(local_time(i64::MAX), None);
    }
}
