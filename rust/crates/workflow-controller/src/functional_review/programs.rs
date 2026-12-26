//! The programs that the preparation of a tester runs: how the host's checks find and run theirs, and
//! what a program that could not be run says.

use std::ffi::OsString;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, Timeout};
use workflow_platform::process::{Input, Interrupts, Place};

use super::{Result, ReviewError};
use crate::gitrepo::subprocess::{environ, shown};
use crate::gitrepo::target::target;
pub use crate::gitrepo::target::which;
use crate::workflow_contract::{execute, first_python, Completed, Unfinished};

const HOST_SECONDS: u64 = 30;
/// How much of a program's error output a message shows, in characters.
const SHOWN_ERROR: usize = 300;

/// Finds a program: `shutil.which`.
pub type Which<'a> = &'a dyn Fn(&str) -> Result<Option<OsString>, WorkflowError>;
/// Runs a check of the host to its end.
pub type RunCheck<'a> = &'a dyn Fn(&[OsString]) -> Result<Completed, Unfinished>;

/// How the host's checks look for a program and run it.
#[derive(Clone, Copy)]
pub struct Host<'a> {
    pub which: Which<'a>,
    /// The `python3` for the check of the kernel; `None` when none can be used.
    pub python: &'a dyn Fn() -> Option<OsString>,
    pub run: RunCheck<'a>,
}

/// The first `python3` on `PATH` that a script of the target could use, too.
pub fn host_python() -> Option<OsString> {
    first_python(&target()).map(Into::into)
}

/// Runs a check of the host as this process would run it itself.
pub fn run_check(argv: &[OsString], interrupts: &Interrupts) -> Result<Completed, Unfinished> {
    let limit = Duration::from_secs(HOST_SECONDS);
    let place = Place::TerminalGroup;
    execute(
        argv,
        None,
        &environ(),
        Input::Inherit,
        limit,
        place,
        interrupts,
    )
}

/// `except (OSError, subprocess.SubprocessError) as exc`: the text of `exc`, and any other exception
/// as it is.
pub(super) fn caught(argv: &[OsString], seconds: u64, error: Unfinished) -> Result<String> {
    match error {
        Unfinished::TimedOut(_) => Ok(timed_out(argv, seconds).to_string()),
        Unfinished::NotStarted(error) if error.is_a("OSError") => Ok(error.message().to_owned()),
        Unfinished::NotStarted(error) => Err(error.into()),
        Unfinished::Interrupted => Err(ReviewError::Interrupted),
    }
}

pub(crate) fn timed_out(argv: &[OsString], seconds: u64) -> GitError {
    GitError::Timeout {
        cmd: argv.iter().map(|arg| shown(arg)).collect(),
        timeout: Timeout::Int(seconds),
    }
}

/// A check of the host that could not be run.
pub(super) fn check_failure(argv: &[OsString], error: Unfinished) -> Result<String> {
    caught(argv, HOST_SECONDS, error)
}

pub(super) fn error_output(done: &Completed) -> String {
    shown_error(&done.stderr)
}

/// `stderr.decode("utf-8", "replace").strip()[:300]`
pub(super) fn shown_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    super::shapes::cut(workflow_core::pyfmt::py_strip(&text), SHOWN_ERROR).to_owned()
}
