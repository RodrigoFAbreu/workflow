//! Port of `controller/cli.py`: the command line.
//!
//! [`start`] is the whole of a `main`. One [`Invocation`] holds what lives as long as the command:
//! the open run, the thread that follows it and what was printed. `Invocation::dispatch` does what
//! every command needs before it starts, and `Invocation::finish` ends a command, however it ended.

mod args;
mod budget_clock;
mod explain;
mod failure;
mod follow;
mod inspect;
mod io;
mod notifications;
mod options;
mod parser;
mod pinned;
mod resume;
mod settings;
mod status;
mod step;
mod telemetry;
#[cfg(test)]
mod tests;
mod usage;
mod usage_pause;
mod usage_text;
mod usage_view;
mod verify;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use workflow_core::clock::SystemClock;
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv, ParseError};
use workflow_core::sys_access::{keep_exit_codes, outlive_file_size_limit};
use workflow_platform::process::{end_unhandled, start_launcher_if_asked, Interrupted, Interrupts};

use crate::console::stderr_lost;
use crate::errors::ErrorKind;
use crate::gitrepo::subprocess;
use crate::gitrepo::target::{set_target, set_target_of_working_directory};
use crate::identity::{describe_runtime, RUNTIME_KIND_BINARY, UNKNOWN_VERSION};
use crate::job::{self, RunRecord};
use crate::managed_repo;
use crate::notify;
use crate::self_copy::{self, keep_files_for_the_copy, OwnProgram};
use crate::settings::EffectiveSettings;

use args::Args;
pub use budget_clock::{BudgetClock, SystemBudgetClock};
use failure::{Failure, Result};
use io::Output;

/// The exit codes of the frame, and those that several commands share.
pub const EXIT_OK: u8 = 0;
/// A step stopped for a person.
pub const EXIT_GATE: u8 = 10;
/// The Workflow's next action is not one that the Controller runs.
pub const EXIT_DECLINED: u8 = 15;
/// `run` took as many steps as it may.
pub const EXIT_MAX_STEPS: u8 = 16;
/// The usage budget admits no job, or a job met the usage limit.
pub const EXIT_USAGE_PAUSED: u8 = 17;
pub const EXIT_FAIL_CLOSED: u8 = 20;
pub const EXIT_WORKER_FAILED: u8 = 30;
pub const EXIT_INCOMPLETE: u8 = 35;
/// A job ended without a result.
pub const EXIT_INTERRUPTED: u8 = 40;
pub const EXIT_WORKER_ACTIVE: u8 = 45;
/// A newer generation of the Controller is to go on.
pub const EXIT_HANDOFF_PENDING: u8 = 50;
/// A Ctrl-C while `run` waited for something outside.
pub const SIGINT_EXIT_STATUS: u8 = 130;

/// Python's exit code for an exception that nothing caught.
const UNCAUGHT: u8 = 1;
/// Python's exit code when it cannot flush a stream at exit.
const UNWRITTEN: u8 = 120;

/// How long the end of a command waits for the thread that follows it.
const FOLLOWER_JOIN: Duration = Duration::from_secs(2);

/// How an invocation ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Status(u8),
    /// A Ctrl-C that nothing handled.
    Interrupted,
}

/// The whole of a `main`. `block` is the program's own build information
/// ([`embed_build_information`](crate::embed_build_information)).
pub fn start(block: &'static [u8]) -> ExitCode {
    start_with(block, &SystemBudgetClock)
}

/// [`start`] with another clock for the usage budget.
pub fn start_with(block: &'static [u8], budget: &dyn BudgetClock) -> ExitCode {
    // Before everything else, so that the launcher and the anchor have it too, as each Python process
    // does. A program that is started gets the default action back, a worker too.
    if let Err(error) = outlive_file_size_limit().and_then(|()| keep_exit_codes()) {
        io::error_line(&format!("error: {error}"));
        return ExitCode::from(UNCAUGHT);
    }
    start_launcher_if_asked();
    crate::anchor::start_if_asked();
    crate::stand_in::start_if_asked();
    if let Err(error) = keep_files_for_the_copy() {
        io::error_line(&format!("error: {error}"));
        return ExitCode::from(UNCAUGHT);
    }
    let interrupts = match Interrupts::install() {
        Ok(interrupts) => interrupts,
        Err(error) => {
            io::error_line(&format!("error: {error}"));
            return ExitCode::from(UNCAUGHT);
        }
    };
    let argv = std::env::args_os().skip(1).collect();
    match run(argv, block, &interrupts, budget) {
        Ending::Status(status) => ExitCode::from(status),
        Ending::Interrupted => end_unhandled(),
    }
}

/// One invocation, without the process around it.
pub fn run(
    argv: Vec<OsString>,
    block: &'static [u8],
    interrupts: &Interrupts,
    budget: &dyn BudgetClock,
) -> Ending {
    let mut out = Output::new(&argv);
    let ending = invoke(argv, block, interrupts, budget, &mut out);
    if ending == Ending::Interrupted {
        return ending;
    }
    if let Some(failure) = out.flush_failure() {
        io::error_text(&failure);
        return Ending::Status(UNWRITTEN);
    }
    if stderr_lost() {
        return Ending::Status(UNWRITTEN);
    }
    ending
}

fn invoke(
    argv: Vec<OsString>,
    block: &'static [u8],
    interrupts: &Interrupts,
    budget: &dyn BudgetClock,
    out: &mut Output,
) -> Ending {
    let env = FormatEnv::from_process();
    let parser = parser::build_parser(move || version_lines(block), can_colorize_stdout());
    let args = match parser.parse_args_os(&argv, &env) {
        Ok(namespace) => Args(namespace),
        Err(exit) => return leave(exit, out),
    };
    if let Some(message) = args.wrong_combination() {
        return leave(parser.usage_error(message, &env), out);
    }
    let mut invocation = Invocation {
        args: &args,
        argv: &argv,
        block,
        interrupts,
        budget,
        out,
        settings: None,
        open_run: None,
        follower: None,
        brief_warned: false,
    };
    let done = invocation.dispatch();
    // A Ctrl-C that nothing saw still ends the command: it never becomes a success, or the refusal
    // of what a program said that died of it.
    let done = match (done, interrupts.check()) {
        (Err(wait @ (Failure::WaitInterrupted(_) | Failure::UsageWaitInterrupted(_))), _) => {
            Err(wait)
        }
        (_, Err(Interrupted)) => Err(Failure::Interrupted),
        (done, Ok(())) => done,
    };
    invocation.end(done)
}

/// `--version`: the first line is a contract of the releases.
///
/// It reports and never fails: a program that cannot say what it is has the version `unknown`.
fn version_lines(block: &'static [u8]) -> String {
    let found = OwnProgram::open(block).and_then(|own| self_copy::identity(&own, &SystemClock));
    let (version, runtime) = match found {
        Ok(identity) => match describe_runtime(&identity) {
            Ok(runtime) => (identity.version, runtime),
            Err(error) => (
                identity.version,
                format!("unidentified ({})", error.message()),
            ),
        },
        Err(error) => (
            UNKNOWN_VERSION.to_owned(),
            format!("unidentified ({error})"),
        ),
    };
    format!("workflow-controller {version}\nruntime: {runtime}")
}

/// What a parser that exits writes.
fn leave(exit: ParseError, out: &mut Output) -> Ending {
    match exit {
        ParseError::Exit {
            status,
            stdout,
            stderr,
        } => {
            out.write(&stdout);
            io::error_text(&stderr);
            Ending::Status(status as u8)
        }
        ParseError::Raised(message) => {
            io::error_line(&message);
            Ending::Status(UNCAUGHT)
        }
    }
}

/// A thread that shows a run while it works, and what tells it to stop.
type Follower = (JoinHandle<()>, Arc<AtomicBool>);

/// One command from its parsed arguments to its end.
struct Invocation<'a> {
    args: &'a Args,
    /// The same as they were given, for the restart.
    argv: &'a [OsString],
    /// The program's own build information.
    block: &'static [u8],
    interrupts: &'a Interrupts,
    budget: &'a dyn BudgetClock,
    out: &'a mut Output,
    /// The settings in force, once they are resolved.
    settings: Option<EffectiveSettings>,
    /// The run that `step` or `run` opened. Its exit code is only known at the end.
    open_run: Option<RunRecord<'static>>,
    follower: Option<Follower>,
    /// The user knows that the brief of the settings is not used.
    brief_warned: bool,
}

impl Invocation<'_> {
    /// `_dispatch`
    fn dispatch(&mut self) -> Result<u8> {
        if let Some(repo) = self.args.path("repo") {
            set_target(&repo);
            managed_repo::refuse_a_gone_folder(&repo)?;
        } else {
            set_target_of_working_directory();
        }
        match self.args.command() {
            // These read only, so they need neither a pinned program nor a runtime root.
            "notifications" => {
                self.apply_settings(false, None)?;
                self.notifications()
            }
            "follow" => {
                self.apply_settings(false, None)?;
                self.follow()
            }
            "settings" => self.settings_command(),
            "telemetry" => {
                self.apply_settings(false, None)?;
                self.telemetry()
            }
            "usage" => {
                self.apply_settings(false, None)?;
                self.usage()
            }
            _ => self.dispatch_pinned(),
        }
    }

    /// The end of `main`: what the failure says, then the last work of the command.
    fn end(&mut self, done: Result<u8>) -> Ending {
        let command = self.args.command();
        let failure = match done {
            Ok(status) => {
                self.finish(Some(status), false);
                return Ending::Status(status);
            }
            Err(failure) => failure,
        };
        if let Some(line) = failure.line() {
            io::error_line(&line);
        }
        let is_refusal = match &failure {
            Failure::Refused(error) => !error.kind.is_a(ErrorKind::LifecycleWorkerActiveError),
            Failure::OtherRefused(_) => true,
            _ => false,
        };
        if is_refusal {
            let repo = self.args.path("repo").unwrap_or_default();
            let named = !repo.as_os_str().is_empty();
            let place = if named { &repo } else { Path::new(".") };
            if let Some(note) = subprocess::unused_repository(place) {
                io::error_text(&note);
            }
        }
        let status = match &failure {
            Failure::Refused(error) if error.kind.is_a(ErrorKind::LifecycleWorkerActiveError) => {
                EXIT_WORKER_ACTIVE
            }
            Failure::Refused(error) => {
                if matches!(command, "step" | "run" | "resume") {
                    let repo = self.args.path("repo").unwrap_or_default();
                    job::notify_refusal(&repo, error);
                }
                EXIT_FAIL_CLOSED
            }
            Failure::OtherRefused(error) => {
                let repo = self.args.path("repo").unwrap_or_default();
                job::notify_other_refusal(&repo, error);
                EXIT_FAIL_CLOSED
            }
            Failure::WaitInterrupted(_) | Failure::UsageWaitInterrupted(_) => {
                self.finish(None, true);
                return Ending::Status(SIGINT_EXIT_STATUS);
            }
            Failure::Interrupted => {
                self.finish(None, true);
                return Ending::Interrupted;
            }
            Failure::Raised(_) => {
                // The run stays open in its record, as after a kill.
                self.finish(None, false);
                return Ending::Status(UNCAUGHT);
            }
        };
        self.finish(Some(status), false);
        Ending::Status(status)
    }

    /// Closes the run, sends the last notifications and stops the follower, in this order. A Ctrl-C
    /// during it only shortens the waits.
    fn finish(&mut self, status: Option<u8>, interrupted: bool) {
        if let Some(mut run) = self.open_run.take() {
            if interrupted {
                run.interrupt();
            } else if let Some(status) = status {
                run.close(status.into());
                job::notify_run_finished(&mut run, status.into(), self.interrupts);
            }
        }
        notify::flush(None, interrupted, self.interrupts);
        notify::uninstall();
        if let Some((thread, stop)) = self.follower.take() {
            stop.store(true, Ordering::SeqCst);
            let end = Instant::now() + FOLLOWER_JOIN;
            while !interrupted && !thread.is_finished() && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// The runtime root of a command that only reads: nothing is made.
    fn runtime_root_to_read(&self) -> Result<PathBuf> {
        Ok(self.runtime_root_and_row()?.0)
    }

    /// `_follow_runtime_root_row`: the runtime root and the row of the ladder that gave it.
    fn runtime_root_and_row(&self) -> Result<(PathBuf, i64)> {
        let named = self.args.path("runtime_dir");
        // Only the root of a checkout depends on where the program is, and a program has none.
        let found = crate::runtime::resolve_runtime_root(
            named.as_deref(),
            PathBuf::new().as_path(),
            RUNTIME_KIND_BINARY,
            None,
        )?;
        Ok(found)
    }
}
