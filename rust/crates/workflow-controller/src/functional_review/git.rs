//! The Git commands that are run for the sandbox, under an environment that takes nothing from the
//! operator or the target.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_platform::process::{Input, Interrupts, Place};

use super::programs::{caught, error_output, timed_out};
use super::{unavailable, Result, ReviewError, SYSTEM_PATH, UNAVAILABLE_ENFORCEMENT};
use crate::gitrepo::subprocess::{shown, Environment};
use crate::gitrepo::NO_REPLACE_OBJECTS;
use crate::workflow_contract::{execute, Completed, Unfinished, PINNED_CONFIG};

const GIT_SECONDS: u64 = 600;

/// The whole environment of every Git command that is run for the sandbox: no configuration but the
/// pinned entries, no prompt, only local transport.
pub(crate) fn git_environment() -> Environment {
    let fixed = [
        ("PATH", SYSTEM_PATH),
        ("HOME", "/nonexistent"),
        ("LC_ALL", "C"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ALLOW_PROTOCOL", "file"),
        ("GIT_OPTIONAL_LOCKS", "0"),
    ];
    let mut env: Environment = fixed.map(|(k, v)| (k.into(), v.into())).into();
    for (index, (key, value)) in PINNED_CONFIG.iter().enumerate() {
        env.insert(format!("GIT_CONFIG_KEY_{index}").into(), key.into());
        env.insert(format!("GIT_CONFIG_VALUE_{index}").into(), value.into());
    }
    let count = PINNED_CONFIG.len().to_string();
    env.insert("GIT_CONFIG_COUNT".into(), count.into());
    env
}

/// Runs `git ARGS` in `cwd` and gives its output. Without `stdin`, Git has this process's own.
pub(crate) fn git(
    cwd: &Path,
    args: &[&OsStr],
    stdin: Option<Vec<u8>>,
    interrupts: &Interrupts,
) -> Result<Vec<u8>> {
    let argv: Vec<OsString> = git_argv(args);
    let input = stdin.map_or(Input::Inherit, Input::Bytes);
    let done = run_git(&argv, cwd, &git_environment(), input, interrupts);
    let done = match done {
        Ok(done) => done,
        Err(error) => {
            let problem = caught(&argv, GIT_SECONDS, error)?;
            let message = format!("git could not be run for the sandbox: {problem}");
            return Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
        }
    };
    if done.returncode != 0 {
        let command: Vec<String> = argv.iter().take(4).map(|arg| shown(arg)).collect();
        let message = format!(
            "`{}` failed for the sandbox: {}",
            command.join(" "),
            error_output(&done)
        );
        return Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
    }
    Ok(done.stdout)
}

fn git_argv(args: &[&OsStr]) -> Vec<OsString> {
    let args = args.iter().map(|arg| arg.to_os_string());
    std::iter::once("git".into()).chain(args).collect()
}

fn run_git(
    argv: &[OsString],
    cwd: &Path,
    env: &Environment,
    input: Input,
    interrupts: &Interrupts,
) -> Result<Completed, Unfinished> {
    let limit = Duration::from_secs(GIT_SECONDS);
    let mut env = env.clone();
    env.insert(NO_REPLACE_OBJECTS.0.into(), NO_REPLACE_OBJECTS.1.into());
    execute(
        argv,
        Some(cwd),
        &env,
        input,
        limit,
        Place::TerminalGroup,
        interrupts,
    )
}

/// Runs `git ARGS` with one more variable. A Git that does not run is the exception itself, and its
/// status is the caller's to read.
pub(super) fn git_status(
    cwd: &Path,
    args: &[&OsStr],
    variable: (&str, OsString),
    stdin: Vec<u8>,
    interrupts: &Interrupts,
) -> Result<Completed> {
    let argv = git_argv(args);
    let mut env = git_environment();
    env.insert(variable.0.into(), variable.1);
    run_git(&argv, cwd, &env, Input::Bytes(stdin), interrupts).map_err(|error| match error {
        Unfinished::TimedOut(_) => {
            let error = timed_out(&argv, GIT_SECONDS);
            WorkflowError::stdlib("TimeoutExpired", error.to_string()).into()
        }
        Unfinished::NotStarted(error) => error.into(),
        Unfinished::Interrupted => ReviewError::Interrupted,
    })
}
