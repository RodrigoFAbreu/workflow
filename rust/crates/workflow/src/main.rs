//! The `workflow` binary (step 7): the version line, the pass-through subcommands of the Python
//! Workflow's command lines, and the step subcommands. `dispatch::WORDS` lists the former.
//!
//! - `workflow` and `workflow --version` print the version line: `workflow <release version>`, or
//!   `workflow development build` for a build without one.
//! - `workflow -h` and `workflow --help` print the usage.
//! - `workflow protocol <argv...>` is `scripts/workflow_protocol.py <argv...>`: same bytes, exit
//!   status 0, 1, 2 or 3 ([`protocol`]).
//! - `workflow state <argv...>` is `scripts/workflow_state.py <argv...>`: same bytes, exit status
//!   0, 1 or 2; its `prog` follows the invocation ([`state`], [`dispatch::state_prog`]).
//! - `workflow fingerprint <argv...>` is `scripts/workflow_fingerprint.py <argv...>`: same bytes,
//!   exit status 0, 1 or 2; its `prog` follows the invocation as `state`'s does (slice FG3,
//!   [`fingerprint`]).
//! - `workflow [--repo-root P] [--now T] <noun> <verb> [--option value ...]` is a step
//!   subcommand (slice A2a, [`steps`]): one JSON envelope on stdout, exit status 0 to 4
//!   (`docs/protocol/step-conventions.md` in `workflow-core`).
//! - Anything else is a usage error, exit status 2 ([`dispatch`]).
//!
//! A panic anywhere below `main` is exit status 1, the status of a Python traceback. Under
//! `workflow protocol` stdout carries the `internal_error` envelope Python writes for an
//! unexpected exception ([`protocol`]); everywhere else stdout is empty ([`guard`]). Every
//! subcommand builds its whole output before writing it, so a panic leaves no partial output.
//! `docs/rust-port/WORKFLOW_CLI.md` documents the grammar and the audit.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod backlog;
mod dispatch;
mod fingerprint;
mod generator_g2;
mod protocol;
mod retention;
mod state;
mod steps;

use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::ExitCode;

use dispatch::Command;
use workflow_core::pyfmt::os::{left_note, oserror_class, oserror_text};
use workflow_core::sys_access::{keep_exit_codes, keep_open_files, outlive_file_size_limit};
use workflow_core::{generator_g1, git_environment};

/// What the process writes and exits with. Built whole before anything is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub stdout: String,
    pub stderr: String,
    pub status: i32,
}

// The mapping below catches a panic; with `panic = "abort"` there would be nothing to catch.
#[cfg(not(panic = "unwind"))]
compile_error!("the workflow binary maps a panic to exit status 1 and needs panic = \"unwind\"");

/// The exit status of a panic: Python's status for an uncaught exception.
const PANIC_STATUS: i32 = 1;

/// Python's exit status when it cannot flush stdout at exit.
const UNWRITTEN_STATUS: u8 = 120;

/// What Python says on stderr when it cannot flush stdout at exit.
pub(crate) fn unwritten(error: &std::io::Error) -> String {
    let class = oserror_class(error.raw_os_error().unwrap_or(0));
    let text = oserror_text(error, None, None);
    format!("Exception ignored while flushing sys.stdout:\n{class}: {text}\n")
}

/// Run `body` and map a panic to [`PANIC_STATUS`] with empty stdout and stderr (the default
/// panic hook has already written its message to stderr).
fn guard(body: impl FnOnce() -> generator_g1::Output) -> generator_g1::Output {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| generator_g1::Output {
        status: PANIC_STATUS,
        ..generator_g1::Output::default()
    })
}

/// The outcome of one invocation: `argv0` is the process's `argv[0]`, `command` what the rest asks.
fn run(
    argv0: Option<&std::ffi::OsStr>,
    command: Command,
    cwd: Option<&Path>,
) -> generator_g1::Output {
    let output = match command {
        Command::Version => Outcome {
            stdout: format!("{}\n", version()),
            stderr: String::new(),
            status: 0,
        },
        Command::Help => Outcome {
            stdout: dispatch::help(),
            stderr: String::new(),
            status: 0,
        },
        Command::Usage(message) => Outcome {
            stdout: String::new(),
            stderr: dispatch::usage_error(&message),
            status: dispatch::USAGE_STATUS,
        },
        Command::Protocol(rest) => protocol::run(rest, cwd),
        Command::State(rest) => state::run(&dispatch::state_prog(argv0), rest, cwd),
        Command::Fingerprint(rest) => {
            fingerprint::run(&dispatch::prog_for(argv0, "fingerprint"), rest, cwd)
        }
        Command::PrepareReview(args) => return generator_g2::run(argv0, &args, cwd),
        Command::Backlog(rest) => {
            let prog = dispatch::prog_for(argv0, "backlog");
            backlog::run(
                if prog.ends_with(".py") {
                    &prog
                } else {
                    "workflow_backlog.py"
                },
                rest,
            )
        }
        Command::Retention(rest) => {
            retention::run(&dispatch::prog_for(argv0, "retention"), rest, cwd)
        }
        Command::Generator(args) => return generator_g1::run(&args),
        Command::Step(args) => steps::run(args, cwd),
    };
    generator_g1::Output {
        stdout: output.stdout.into_bytes(),
        stderr: output.stderr.into_bytes(),
        status: output.status,
    }
}

/// The version line of this build. Only a release build has `WORKFLOW_RELEASE_VERSION`, the variable
/// that `protocol_constants::WORKFLOW_RELEASE` reads. Without it that constant names the release the
/// code ports, which is not a version of this build.
fn version() -> String {
    version_text(option_env!("WORKFLOW_RELEASE_VERSION"))
}

fn version_text(release: Option<&str>) -> String {
    let name = env!("CARGO_PKG_NAME");
    match release {
        Some(release) => workflow_core::version_line(name, release),
        None => format!("{name} development build"),
    }
}

fn emit(out: &generator_g1::Output) -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    let written = stdout.write_all(&out.stdout).and_then(|()| stdout.flush());
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(&out.stderr);
    if let Some(note) = left_note() {
        let _ = writeln!(stderr, "workflow: {note}");
    }
    let status = match written {
        Ok(()) => u8::try_from(out.status).unwrap_or(1),
        Err(error) => {
            let _ = stderr.write_all(unwritten(&error).as_bytes());
            UNWRITTEN_STATUS
        }
    };
    let _ = stderr.flush();
    ExitCode::from(status)
}

fn main() -> ExitCode {
    if let Err(error) = keep_exit_codes() {
        eprintln!("error: the end of other programs cannot be seen: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = outlive_file_size_limit() {
        eprintln!("error: the signal of the limit on file sizes cannot be handled: {error}");
        return ExitCode::from(1);
    }
    let out = guard(|| {
        let mut raw = std::env::args_os();
        let argv0 = raw.next();
        let command = dispatch::parse(raw.collect());
        // Python closes the files that it inherited in each program that it starts. The original of
        // `prepare-review` is a Bash script, which passes them on.
        if !matches!(command, Command::PrepareReview(_)) {
            if let Err(error) = keep_open_files() {
                eprintln!("error: open files cannot be kept from other programs: {error}");
                return generator_g1::Output {
                    status: 1,
                    ..generator_g1::Output::default()
                };
            }
        }
        // `current_dir().ok()` maps every getcwd failure to the FileNotFoundError text; on Linux
        // only ENOENT (a removed working directory) is practical, so the one text is the right
        // one (as in workflow-core-protocol-cli and workflow-core-state-cli).
        let cwd = std::env::current_dir().ok();
        let mut out = run(argv0.as_deref(), command, cwd.as_deref());
        out.stderr.extend(
            git_environment::unused_repository()
                .unwrap_or_default()
                .bytes(),
        );
        out
    });
    emit(&out)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn a_panic_is_status_1_with_nothing_on_stdout() {
        let out = guard(|| panic!("boom"));
        assert_eq!(
            out,
            generator_g1::Output {
                stdout: Vec::new(),
                stderr: Vec::new(),
                status: 1
            }
        );
    }

    #[test]
    fn a_normal_outcome_passes_through_the_guard() {
        let want = generator_g1::Output {
            stdout: b"x\n".to_vec(),
            stderr: b"y".to_vec(),
            status: 3,
        };
        assert_eq!(guard(|| want.clone()), want);
    }

    #[test]
    fn the_version_line_names_the_release_or_says_there_is_none() {
        assert_eq!(version_text(Some("2.30.0")), "workflow 2.30.0");
        assert_eq!(version_text(None), "workflow development build");
    }

    #[test]
    fn bare_and_version_print_the_version_line() {
        for args in [vec![], vec![OsString::from("--version")]] {
            let out = run(Some("workflow".as_ref()), dispatch::parse(args), None);
            assert_eq!(out.stdout, format!("{}\n", version()).into_bytes());
            assert!(out.stderr.is_empty());
            assert_eq!(out.status, 0);
        }
    }

    #[test]
    fn an_unknown_subcommand_is_a_usage_error() {
        let out = run(None, dispatch::parse(vec![OsString::from("bogus")]), None);
        assert!(out.stdout.is_empty());
        assert_eq!(out.status, 2);
        assert_eq!(
            out.stderr,
            dispatch::usage_error(&format!(
                "unknown subcommand \"bogus\" (choose from {})",
                dispatch::choices()
            ))
            .into_bytes()
        );
    }
}
