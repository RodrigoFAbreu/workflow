//! Starting a program as the leader of a new session, without code between fork and exec: this
//! binary is started again in a hidden mode, which calls `setsid` and then becomes the program.
//!
//! The launcher reports over a pipe that it opens through `/proc` and that closes when the
//! program starts: `SESSION` once the session exists, then on a failure `FAILED` and the errno.
//!
//! A second mode, [`HANDOVER_ARGUMENT`], gives the program chosen descriptors, as Popen's
//! `pass_fds` does. Each comes in a standard stream, where `std` puts it, so nothing in the parent
//! ever loses its close-on-exec flag, which a child of another thread could use.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::time::Duration;

use workflow_core::sys_access::{self, PollFd, Signal};

use super::{StartError, StartPart};

/// The first argument that selects the launcher mode.
pub const LAUNCHER_ARGUMENT: &str = "--internal-start-in-new-session";

/// The same, with a lock for the program.
///
/// Its first argument is `-`, or the path of the real standard input, which is a pipe that the
/// parent has open. The one that the launcher got is then a lock: the program inherits it, still
/// the same open file, under a number of 3 or higher.
const HANDOVER_ARGUMENT: &str = "--internal-hand-over-in-new-session";
const NOTHING: &str = "-";

const SESSION: u8 = b'S';
const FAILED: u8 = b'F';
/// The launcher's exit status when the program did not start.
const NOT_STARTED: i32 = 127;
/// Where Python looks for a program without a `PATH`.
const DEFAULT_PATH: &str = "/bin:/usr/bin";
const ENOENT: i32 = 2;
const ENOTDIR: i32 = 20;

/// Become the launcher if this process was started as one; otherwise return. It must be the
/// first call in `main`: the program inherits what the process changed before.
pub fn start_launcher_if_asked() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let hand_over = mode.as_ref().is_some_and(|arg| arg == HANDOVER_ARGUMENT);
    if hand_over || mode.is_some_and(|arg| arg == LAUNCHER_ARGUMENT) {
        launch(args, hand_over);
        std::process::exit(NOT_STARTED);
    }
}

/// The launcher. It returns only when the program did not start.
fn launch(mut args: impl Iterator<Item = OsString>, hand_over: bool) {
    // Opened by std with O_CLOEXEC, so the program does not get it.
    let Some(mut report) = args
        .next()
        .and_then(|path| OpenOptions::new().write(true).open(path).ok())
    else {
        return;
    };
    let input = if hand_over { args.next() } else { None };
    let args: Option<Vec<CString>> = args.map(|a| CString::new(a.into_vec()).ok()).collect();
    let Some(args) = args.filter(|args| !args.is_empty()) else {
        return;
    };
    let prepared = arrange_descriptors(input.as_deref().unwrap_or(OsStr::new(NOTHING)));
    let failure = match prepared.and_then(|()| sys_access::new_session()) {
        Err(e) => e,
        Ok(()) => {
            if report.write_all(&[SESSION]).is_err() {
                return; // The parent is gone.
            }
            // Rust ignores SIGPIPE at start. Python's Popen resets both for a child.
            let reset = sys_access::default_action(Signal::Pipe)
                .and_then(|()| sys_access::default_action(Signal::FileSize));
            match reset {
                Err(e) => e,
                Ok(()) => execute(&args),
            }
        }
    };
    let errno = failure.raw_os_error().unwrap_or(0).to_ne_bytes();
    let _ = report.write_all(&[&[FAILED][..], &errno].concat());
}

/// Keep everything but the standard streams from the program. Unless `input` is [`NOTHING`], pass
/// on the lock from the standard input and open `input` in its place.
fn arrange_descriptors(input: &OsStr) -> io::Result<()> {
    const EBADF: i32 = 9;
    let open: Vec<_> = std::fs::read_dir("/proc/self/fd")?.collect::<Result<_, _>>()?;
    let numbers = open
        .iter()
        .filter_map(|fd| fd.file_name().to_str()?.parse().ok());
    for fd in numbers.filter(|fd| *fd > 2) {
        match sys_access::close_on_exec(fd) {
            // The listing itself had it.
            Err(e) if e.raw_os_error() != Some(EBADF) => return Err(e),
            _ => {}
        }
    }
    if input != NOTHING {
        sys_access::duplicate_for_exec(&io::stdin())?;
        sys_access::replace_inherited(0, &File::open(input)?)?;
    }
    Ok(())
}

fn execute(args: &[CString]) -> io::Error {
    let path = std::env::var_os("PATH");
    let program = OsStr::from_bytes(args[0].as_bytes());
    let never: Result<(), io::Error> = first_that_starts(program, path.as_deref(), |candidate| {
        let candidate = CString::new(candidate.as_os_str().as_bytes())?;
        Err(sys_access::execute(&candidate, args))
    });
    never.expect_err("execv returned without an error")
}

/// Try the places where Python's Popen looks for `program`, in its order, and report the error
/// it reports: the first one other than "not found". Without a slash, `path` is searched.
pub(super) fn first_that_starts<T>(
    program: &OsStr,
    path: Option<&OsStr>,
    mut start: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<T> {
    if program.as_bytes().contains(&b'/') {
        return start(Path::new(program));
    }
    let path = path.unwrap_or(OsStr::new(DEFAULT_PATH));
    let mut kept: Option<io::Error> = None;
    for directory in path.as_bytes().split(|byte| *byte == b':') {
        // An empty entry is the working directory; a slash keeps `std` from searching again.
        let directory = if directory.is_empty() {
            b"."
        } else {
            directory
        };
        let mut candidate = OsStr::from_bytes(directory).to_owned();
        if !directory.ends_with(b"/") {
            candidate.push("/");
        }
        candidate.push(program);
        match start(Path::new(&candidate)) {
            Ok(started) => return Ok(started),
            Err(e) => {
                let missing = |e: &io::Error| matches!(e.raw_os_error(), Some(ENOENT | ENOTDIR));
                if kept.as_ref().is_none_or(missing) {
                    kept = Some(e);
                }
            }
        }
    }
    Err(kept.unwrap_or_else(|| io::Error::from_raw_os_error(ENOENT)))
}

/// How a child opens our descriptor `fd`.
fn path_for_child(fd: RawFd) -> io::Result<String> {
    let own = own_number(Path::new("/proc"))?;
    Ok(format!("/proc/{own}/fd/{fd}"))
}

/// The number of this process in `proc`, which can be another than its id here: the one of the PID
/// namespace that this `/proc` belongs to.
pub(super) fn own_number(proc: &Path) -> io::Result<u32> {
    let link = std::fs::read_link(proc.join("self")).ok();
    let number = link.and_then(|link| link.to_str()?.parse().ok());
    number.ok_or_else(|| {
        io::Error::other(format!(
            "{} does not show this process, and a program cannot get a session of its own without \
             that",
            proc.display()
        ))
    })
}

/// The parent's end of the launcher's report.
pub(super) struct Report {
    read: File,
    write: Option<OwnedFd>,
}

impl Report {
    pub fn new() -> io::Result<Report> {
        let (read, write) = sys_access::pipe()?;
        Ok(Report {
            read: read.into(),
            write: Some(write),
        })
    }

    /// The command that starts `program` through the launcher.
    pub fn command(&self, program: &OsStr) -> io::Result<std::process::Command> {
        let mut command = self.launcher(LAUNCHER_ARGUMENT)?;
        command.arg(program);
        Ok(command)
    }

    /// The same for a program that gets only its standard streams, and with an `input` also the
    /// lock that the caller puts in the standard input.
    pub fn handover(
        &self,
        program: &OsStr,
        input: Option<BorrowedFd<'_>>,
    ) -> io::Result<std::process::Command> {
        let mut command = self.launcher(HANDOVER_ARGUMENT)?;
        let input = input.map(|pipe| path_for_child(pipe.as_raw_fd()));
        command.arg(input.transpose()?.unwrap_or(NOTHING.to_owned()));
        command.arg(program);
        Ok(command)
    }

    fn launcher(&self, mode: &str) -> io::Result<std::process::Command> {
        let fd = self.write.as_ref().map_or(-1, AsRawFd::as_raw_fd);
        // The kernel's own link: it works after an update replaced the file of this binary.
        let mut command = std::process::Command::new("/proc/self/exe");
        command.arg(mode).arg(path_for_child(fd)?);
        Ok(command)
    }

    /// Wait until the program runs in its session, or did not start. `pid` is the launcher, not
    /// yet reaped. Like Python's Popen, it does not end on a Ctrl-C.
    pub fn wait(mut self, pid: i32) -> io::Result<Result<(), StartError>> {
        let mut report = Vec::new();
        let mut bytes = [0; 16];
        loop {
            // While we hold the write end, only a look at the launcher shows that it ended.
            let pause = self.write.is_some().then_some(Duration::from_millis(50));
            match sys_access::poll(&mut [PollFd::readable(&self.read)], pause) {
                Err(e) if e.kind() != io::ErrorKind::Interrupted => return Err(e),
                _ => {}
            }
            match self.read.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    report.extend_from_slice(&bytes[..n]);
                    self.write = None;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if self.write.is_some() && sys_access::has_exited(pid)? {
                        self.write = None;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let failure = |part, errno: [u8; 4]| StartError {
            part,
            error: io::Error::from_raw_os_error(i32::from_ne_bytes(errno)),
        };
        Ok(match *report.as_slice() {
            [SESSION] => Ok(()),
            [SESSION, FAILED, a, b, c, d] => Err(failure(StartPart::Program, [a, b, c, d])),
            [FAILED, a, b, c, d] => Err(failure(StartPart::Launcher, [a, b, c, d])),
            _ => Err(StartError {
                part: StartPart::Launcher,
                error: io::Error::other("the launcher ended before it created the session"),
            }),
        })
    }
}
