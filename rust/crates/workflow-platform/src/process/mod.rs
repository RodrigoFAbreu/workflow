//! Child processes and Ctrl-C for the ports of the Workflow Manager and the Workflow Controller.
//!
//! - [`Interrupts`]: where a Ctrl-C is seen. The handler only records it; [`Interrupts::check`]
//!   and every wait here return [`Interrupted`].
//! - [`Command`]: run a program with its output captured, in the terminal's process group or in
//!   a session of its own, and stop it on a timeout or a Ctrl-C. [`Command::hand_over`] starts
//!   one that may outlive this process.
//! - [`trusted_path`]: the `PATH` for a program that runs on a repository.
//! - [`coerced_ctype`]: the `LC_CTYPE` that a Python program would give to its children.
//! - [`start_launcher_if_asked`]: the first call of a `main` that uses [`Place::OwnSession`] or
//!   [`Command::hand_over`].
//! - [`keep_open_files`]: an open file that this process inherited goes to no program.
//! - [`end_unhandled`] and [`EXIT_INTERRUPTED`]: how an interrupted process ends.
//!
//! A `main` that uses all of it:
//!
//! ```no_run
//! use std::process::ExitCode;
//! use workflow_platform::process::{self, Command, Error, Interrupts};
//!
//! fn main() -> ExitCode {
//!     process::start_launcher_if_asked();
//!     let interrupts = Interrupts::install().expect("a SIGINT handler");
//!     match Command::new("git").arg("fetch").run(&interrupts) {
//!         Ok(done) if done.success() => ExitCode::SUCCESS,
//!         Err(Error::Interrupted) => process::end_unhandled(),
//!         _ => ExitCode::FAILURE,
//!     }
//! }
//! ```
//!
//! The Controller has its own anchor process, child subreaper and scans of `/proc`.

mod command;
mod environment;
mod interrupt;
mod launcher;

#[cfg(test)]
mod tests;

use std::fmt;
use std::io;
use std::time::{Duration, Instant};

pub use command::{Accepts, Child, Command, Finished, Input, Place, Stop, Streams};
pub use environment::{coerced_ctype, leads_into, trusted_path};
pub use interrupt::{end_unhandled, Interrupted, Interrupts, Waker, EXIT_INTERRUPTED};
pub use launcher::{start_launcher_if_asked, LAUNCHER_ARGUMENT};
pub use workflow_core::sys_access::{
    group_exists, group_of, keep_open_files, session_of, signal_group, signalable_group, PollFd,
    Signal,
};

/// Why an operation of this module gave no result.
#[derive(Debug)]
pub enum Error {
    /// Ctrl-C. Code that handles "any other error" must let this one through.
    Interrupted,
    /// The program did not start.
    Start(StartError),
    Os(io::Error),
}

/// A program that did not start, with the system's error.
#[derive(Debug)]
pub struct StartError {
    pub part: StartPart,
    pub error: io::Error,
}

/// What a [`StartError`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartPart {
    /// The working directory cannot be entered.
    Directory,
    /// The program is missing or cannot be executed.
    Program,
    /// The step that creates the session failed; the program is not to blame.
    Launcher,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Interrupted => Interrupted.fmt(f),
            Error::Start(e) => e.fmt(f),
            Error::Os(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let part = match self.part {
            StartPart::Directory => "the working directory",
            StartPart::Program => "the program",
            StartPart::Launcher => "the launcher",
        };
        write!(f, "{part}: {}", self.error)
    }
}

impl std::error::Error for StartError {}

impl From<Interrupted> for Error {
    fn from(_: Interrupted) -> Error {
        Error::Interrupted
    }
}

impl From<StartError> for Error {
    fn from(e: StartError) -> Error {
        Error::Start(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Os(e)
    }
}

/// The end of a wait; `None` is never.
#[derive(Clone, Copy)]
struct Deadline(Option<Instant>);

impl Deadline {
    fn after(timeout: Option<Duration>) -> Deadline {
        Deadline(timeout.and_then(|t| Instant::now().checked_add(t)))
    }

    fn left(self) -> Option<Duration> {
        self.0
            .map(|end| end.saturating_duration_since(Instant::now()))
    }

    /// This end, or `least` from now if that is later.
    fn at_least(self, least: Duration) -> Deadline {
        let least = Instant::now().checked_add(least);
        Deadline(self.0.and_then(|end| Some(end.max(least?))))
    }

    fn passed(self) -> bool {
        self.left() == Some(Duration::ZERO)
    }
}
