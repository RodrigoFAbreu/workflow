//! Port of `controller/anchor.py`: the small process that holds a worker's stdin open and the
//! lifecycle lock held, so that both outlive a Controller that dies.
//!
//! It is this program, started again with [`ANCHOR_ARGUMENT`] first and then Python's arguments:
//! the number of the inherited write end of the worker's stdin, the worker's pid and start ticks
//! (`-` when unknown), the ownership tag, the path of the supervisor lock, and the poll interval
//! and the orphan lifetime in seconds. Who starts it gives it an empty environment, `/` as its
//! directory, a session of its own, so that a Ctrl-C cannot end it, and no descriptor but the
//! stdin and the lock's. Without that session it makes one itself, before it catches SIGUSR1. A
//! Python Controller can meet this anchor and a Rust one Python's: a request is SIGUSR1, and
//! `SigCgt` in `/proc/<pid>/status` shows that it is ready.
//!
//! - **stdin**: on SIGUSR1 it gives up the write end, and the worker reads the end of its input.
//! - **lock**: it never touches the lock's descriptor, and ends only by a SIGKILL or as an orphan.
//! - **orphan**: it ends when at every check for the orphan lifetime the worker was gone, no
//!   process carried the job's tag, and no supervisor held its lock.
//!
//! [`crate::worker::spawn_anchor`] starts it.

use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::pyfmt::os::{read_text, ReadTextFail};
use workflow_core::pyfmt::py_split_ws;
use workflow_core::sys_access::{self, user_id, PollFd};

use crate::pynum::{float_from_str, float_repr};

use crate::worker::{c_int, has_ended, int_text, list_ids, proc_numbers_own_namespace, PROC};

/// The first argument that makes this program an anchor.
pub const ANCHOR_ARGUMENT: &str = "--internal-worker-anchor";

/// As the number of the worker's stdin: that one is in the anchor's standard output, and the lock
/// in its standard input. The anchor moves both to other numbers.
pub(crate) const STDIN_SLOT: RawFd = 1;

/// How often the anchor checks whether it is an orphan.
pub const ANCHOR_POLL_SECONDS: f64 = 5.0;
/// How long it must be one, at every check, before it ends.
pub const ANCHOR_ORPHAN_SECONDS: f64 = 60.0;

/// The environment variable with the ownership tags of a process, separated by `:`.
pub const OWNERSHIP_VAR: &str = "WORKFLOW_CONTROLLER_OWNERSHIP";

/// Daemons that a worker may start and later jobs use again. They inherit a tag and are never
/// owned. `argv0` is the base name of the first word, `argv` any word.
pub const RECOGNISED_DAEMONS: [(&str, &str); 8] = [
    ("argv0", "gpg-agent"),
    ("argv0", "keyboxd"),
    ("argv0", "dirmngr"),
    ("argv0", "scdaemon"),
    ("argv0", "ssh-agent"),
    ("argv", "fsmonitor--daemon"),
    ("argv", "org.gradle.launcher.daemon.bootstrap.GradleDaemon"),
    ("argv", "org.jetbrains.kotlin.daemon.KotlinCompileDaemon"),
];

/// The first of [`RECOGNISED_DAEMONS`] that the command line matches.
pub fn daemon_pattern(cmdline: &[impl AsRef<str>]) -> Option<&'static str> {
    let first = cmdline.first()?.as_ref();
    let argv0 = first.rsplit('/').next().unwrap_or(first);
    let matches = |(kind, value): &(&str, &str)| match *kind {
        "argv0" => argv0 == *value,
        _ => cmdline.iter().any(|word| word.as_ref() == *value),
    };
    let found = RECOGNISED_DAEMONS.into_iter().find(matches);
    found.map(|(_, value)| value)
}

/// The words of `/proc/<pid>/cmdline` that are not empty; none when it cannot be read.
pub fn read_cmdline(proc_root: &Path, pid: &str) -> Vec<String> {
    let raw = std::fs::read(proc_root.join(pid).join("cmdline")).unwrap_or_default();
    raw.split(|byte| *byte == 0)
        .filter(|word| !word.is_empty())
        .map(|word| String::from_utf8_lossy(word).into_owned())
        .collect()
}

/// The state and start ticks of a process; `None` when it is gone, cannot be read or its line does
/// not parse. A line that is not UTF-8 is an exception.
fn stat(proc_root: &Path, pid: &str) -> Result<Option<(String, PyInt)>, WorkflowError> {
    let text = match read_text(&proc_root.join(pid).join("stat")) {
        Ok(text) => text,
        Err(ReadTextFail::Os(_)) => return Ok(None),
        Err(ReadTextFail::Decode(e)) => {
            return Err(WorkflowError::builtin("UnicodeDecodeError", e.to_string()))
        }
    };
    let fields = py_split_ws(text.rsplit_once(')').map_or(&*text, |(_, rest)| rest));
    Ok(fields.first().and_then(|state| {
        let start_ticks = py_int_from_str(fields.get(19)?).ok()?;
        Some(((*state).to_owned(), start_ticks))
    }))
}

/// Whether the recorded worker no longer runs. A zombie is gone, and so is what `/proc` does not
/// show.
///
/// Without `numbers_own` that `/proc` has the numbers of another namespace, and the worker's is
/// somebody else's there. The worker leads a group, so it is gone when the kernel knows no such
/// group; any doubt means that it runs.
pub fn worker_gone(
    proc_root: &Path,
    numbers_own: bool,
    pid: &PyInt,
    start_ticks: Option<&PyInt>,
) -> Result<bool, WorkflowError> {
    if !numbers_own {
        return Ok(c_int(pid).is_ok_and(|pid| matches!(sys_access::group_exists(pid), Ok(false))));
    }
    Ok(match stat(proc_root, &int_text(pid))? {
        Some((state, found)) if !has_ended(&state) => start_ticks.is_some_and(|t| *t != found),
        _ => true,
    })
}

/// Whether a running process of this user carries `tag` in its [`OWNERSHIP_VAR`], recognised
/// daemons and this process aside. One whose environment cannot be read does not count; when
/// `/proc` cannot be listed the answer is yes, so that nothing ends on a missing answer. Without
/// `numbers_own` our own number is somebody else's there and is looked at like the others.
pub fn tagged_process_alive(
    proc_root: &Path,
    numbers_own: bool,
    tag: &OsStr,
) -> Result<bool, WorkflowError> {
    let Ok(ids) = list_ids(proc_root) else {
        return Ok(true);
    };
    let uid = user_id();
    let own = PyInt::from_u64(std::process::id().into());
    for id in ids {
        if py_int_from_str(&id)? == own && numbers_own {
            continue;
        }
        let directory = proc_root.join(&id);
        if !std::fs::metadata(&directory).is_ok_and(|found| found.uid() == uid) {
            continue;
        }
        let Ok(environ) = std::fs::read(directory.join("environ")) else {
            continue;
        };
        let tagged = environ.split(|byte| *byte == 0).any(|item| {
            item.strip_prefix(OWNERSHIP_VAR.as_bytes())
                .and_then(|rest| rest.strip_prefix(b"="))
                .is_some_and(|tags| tags.split(|b| *b == b':').any(|t| t == tag.as_bytes()))
        });
        if tagged
            && stat(proc_root, &id)?.is_some_and(|(state, _)| !has_ended(&state))
            && daemon_pattern(&read_cmdline(proc_root, &id)).is_none()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a supervisor holds the lock at `path`. Without the file none does; when the lock
/// cannot be tested, one does.
pub fn supervisor_attached(path: &Path) -> bool {
    match File::open(path) {
        Err(e) => e.kind() != io::ErrorKind::NotFound,
        // Closing the file gives a lock that was taken here back at once.
        Ok(file) => matches!(
            file.try_lock(),
            Err(TryLockError::WouldBlock | TryLockError::Error(_))
        ),
    }
}

/// Whether nothing is left to hold stdin and the lock for. `numbers_own`: whether `proc_root`
/// numbers processes as this process does.
pub fn orphaned(
    proc_root: &Path,
    numbers_own: bool,
    pid: &PyInt,
    start_ticks: Option<&PyInt>,
    tag: &OsStr,
    supervisor_lock: &Path,
) -> Result<bool, WorkflowError> {
    Ok(worker_gone(proc_root, numbers_own, pid, start_ticks)?
        && !tagged_process_alive(proc_root, numbers_own, tag)?
        && !supervisor_attached(supervisor_lock))
}

/// The anchor's command line. The program is the kernel's own link to this one, which works after
/// an update replaced the file.
pub fn command(
    stdin_fd: RawFd,
    worker_pid: i32,
    worker_start_ticks: Option<&PyInt>,
    tag: &str,
    supervisor_lock: &Path,
    poll: Option<f64>,
    orphan_seconds: Option<f64>,
) -> Vec<OsString> {
    vec![
        "/proc/self/exe".into(),
        ANCHOR_ARGUMENT.into(),
        stdin_fd.to_string().into(),
        worker_pid.to_string().into(),
        worker_start_ticks
            .map_or_else(|| "-".to_owned(), int_text)
            .into(),
        tag.into(),
        supervisor_lock.into(),
        float_repr(poll.unwrap_or(ANCHOR_POLL_SECONDS)).into(),
        float_repr(orphan_seconds.unwrap_or(ANCHOR_ORPHAN_SECONDS)).into(),
    ]
}

/// Become the anchor if this process was started as one; otherwise return. The first call of
/// `main`.
pub fn start_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == ANCHOR_ARGUMENT) {
        let args: Vec<OsString> = args.collect();
        let status = match run(&args) {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(io::stderr(), "the worker's anchor ended: {e}");
                1
            }
        };
        std::process::exit(status);
    }
}

/// `anchor.main`. It returns when the anchor is an orphan.
fn run(args: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    // It fails only for the leader of a group, which was started with a session of its own.
    let _ = sys_access::new_session();
    let [stdin_fd, pid, start_ticks, tag, supervisor_lock, poll, orphan_seconds] = args else {
        return Err("it takes seven arguments".into());
    };
    let text = |arg: &OsString| arg.to_string_lossy().into_owned();
    let stdin_fd: RawFd = text(stdin_fd).parse()?;
    let pid = py_int_from_str(&text(pid))?;
    let start_ticks = match text(start_ticks).as_str() {
        "-" => None,
        ticks => Some(py_int_from_str(ticks)?),
    };
    let poll = Duration::try_from_secs_f64(float_from_str(&text(poll))?)?;
    let orphan_seconds = float_from_str(&text(orphan_seconds))?;

    let mut stdin = Stdin::catch_requests(stdin_fd)?;
    let mut orphaned_since: Option<Instant> = None;
    loop {
        stdin.sleep(poll);
        if orphaned(
            Path::new(PROC),
            proc_numbers_own_namespace(Path::new(PROC)),
            &pid,
            start_ticks.as_ref(),
            tag,
            Path::new(supervisor_lock),
        )? {
            let since = *orphaned_since.get_or_insert_with(Instant::now);
            if since.elapsed().as_secs_f64() >= orphan_seconds {
                return Ok(());
            }
        } else {
            orphaned_since = None;
        }
    }
}

/// The write end of the worker's stdin, and the requests to give it up.
struct Stdin {
    /// `None` once given up: a repeated request must not touch the number again.
    write_end: Option<WriteEnd>,
    /// Takes the place of an inherited write end. Opened early, so that a request cannot fail.
    null: File,
    requests: File,
    /// Only held.
    _lock: Option<OwnedFd>,
}

enum WriteEnd {
    /// Under this number since the start.
    Inherited(RawFd),
    /// Moved here from [`STDIN_SLOT`].
    Moved(OwnedFd),
}

impl Stdin {
    fn catch_requests(fd: RawFd) -> io::Result<Stdin> {
        let null = File::open("/dev/null")?;
        let mut lock = None;
        let write_end = if fd == STDIN_SLOT {
            lock = Some(io::stdin().as_fd().try_clone_to_owned()?);
            let write_end = io::stdout().as_fd().try_clone_to_owned()?;
            for slot in [0, STDIN_SLOT] {
                sys_access::replace_inherited(slot, &null)?;
            }
            WriteEnd::Moved(write_end)
        } else {
            WriteEnd::Inherited(fd)
        };
        let (read, write): (OwnedFd, OwnedFd) = sys_access::pipe()?;
        sys_access::catch_sigusr1(write)?;
        Ok(Stdin {
            write_end: Some(write_end),
            null,
            requests: read.into(),
            _lock: lock,
        })
    }

    /// Sleep for `time`, and answer a request at once.
    fn sleep(&mut self, time: Duration) {
        let started = Instant::now();
        loop {
            // A failure to wait must not end the anchor.
            let left = time.saturating_sub(started.elapsed());
            let waited = sys_access::poll(&mut [PollFd::readable(&self.requests)], Some(left));
            if waited.is_err_and(|e| e.kind() != io::ErrorKind::Interrupted) {
                std::thread::sleep(left.min(Duration::from_millis(50)));
            }
            if matches!(self.requests.read(&mut [0; 64]), Ok(n) if n > 0) {
                match self.write_end.take() {
                    Some(WriteEnd::Moved(write_end)) => drop(write_end),
                    // As in Python, a number that is not open is no error.
                    Some(WriteEnd::Inherited(fd)) => {
                        let _ = sys_access::replace_inherited(fd, &self.null);
                    }
                    None => {}
                }
            }
            if started.elapsed() >= time {
                return;
            }
        }
    }
}
