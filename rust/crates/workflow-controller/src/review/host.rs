//! What other modules start through this one: the commands of a rerun on the host, and the launches
//! that verify a `claude` build.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_platform::process::{Input, Interrupts, Place};

use super::claude::{build_claude_home, claude_environment};
use super::functional::functional_argv;
use super::process::{run_bounded, Bounds};
use super::snapshot::snapshot_repository;
use super::JobLayout;
use crate::claude_build as cb;
use crate::functional_review as fr;
use crate::gitrepo::subprocess::environ;
use crate::gitrepo::Environment;
use crate::workflow_contract::{execute, Completed, Unfinished};

/// How long `claude --version` may take.
const VERSION_LIMIT: Duration = Duration::from_secs(30);

/// Runs one command of a rerun on the host, for [`fr::HostRerun::run`].
pub fn run_on_host(command: &fr::HostCommand, interrupts: &Interrupts) -> fr::Result<fr::Ran> {
    let bounds = Bounds {
        cwd: command.cwd,
        env: command.env,
        timeout: command.timeout,
        stdin_text: command.stdin,
    };
    let done = run_bounded(command.argv, &bounds, None, interrupts)?;
    Ok(fr::Ran {
        exit_code: done.exit_code.map(i64::from),
        timed_out: done.timed_out,
        stdout: done.stdout,
        stderr: done.stderr,
    })
}

/// The state of the repository at `root` without the paths `exclude`, for [`fr::HostRerun::snapshot`].
pub fn snapshot_on_host(
    root: &Path,
    exclude: &[PathBuf],
    interrupts: &Interrupts,
) -> fr::Result<fr::Snapshot> {
    Ok(snapshot_repository(root, None, None, exclude, interrupts)?)
}

/// The version that a `claude` build prints, for [`cb::Claude::version`].
pub fn claude_version(binary: &Path, interrupts: &Interrupts) -> fr::Result<Completed> {
    let command = [binary.into(), "--version".into()];
    run_build(
        &command,
        None,
        &environ(),
        Input::Inherit,
        VERSION_LIMIT,
        interrupts,
    )
}

fn layout_of(job: &cb::Job) -> JobLayout {
    JobLayout {
        area: job.area,
        ..JobLayout::new(job.runtime_root, job.job_id)
    }
}

/// Makes the Claude home of a verification, for [`cb::Claude::make_home`].
pub fn make_build_home(job: &cb::Job, operator_home: &Path) -> fr::Result<()> {
    build_claude_home(&layout_of(job), operator_home)?;
    Ok(())
}

/// Runs a `claude` build as the functional tester runs, for [`cb::Claude::launch`].
pub fn launch_build(launch: &cb::Launch, interrupts: &Interrupts) -> fr::Result<Completed> {
    let command = functional_argv(launch.binary, launch.model, launch.effort, launch.flags)?;
    let layout = layout_of(&launch.job);
    let mut env = claude_environment(&layout, launch.binary, launch.job.area, &Environment::new());
    env.insert("TMPDIR".into(), launch.tmp.into());
    if let Some(path) = launch.search_path {
        env.insert("PATH".into(), path.into());
    }
    let input = Input::Bytes(launch.prompt.as_bytes().to_vec());
    let cwd = Some(launch.cwd);
    run_build(&command, cwd, &env, input, launch.timeout, interrupts)
}

fn run_build(
    command: &[OsString],
    cwd: Option<&Path>,
    env: &Environment,
    input: Input,
    limit: Duration,
    interrupts: &Interrupts,
) -> fr::Result<Completed> {
    let place = Place::TerminalGroup;
    execute(command, cwd, env, input, limit, place, interrupts).map_err(|error| match error {
        Unfinished::NotStarted(error) => error.into(),
        Unfinished::Interrupted => fr::ReviewError::Interrupted,
        Unfinished::TimedOut(_) => {
            let message = format!("no end after {} seconds", limit.as_secs());
            WorkflowError::stdlib("TimeoutExpired", message).into()
        }
    })
}
