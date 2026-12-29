//! The copy of the worktree that a reviewer works in, and what is left of a job at its end.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::pyfmt::os::{py_is_dir, py_join, py_normalize, py_parent, py_realpath};
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::{Input, Interrupts, Place};

use super::policy::{COPY_EXCLUDED_NAMES, SYSTEM_PATH};
use super::{refuse, JobLayout, Result, ReviewError, CLAUDE_HOME_NAME};
use crate::gitrepo::{settle, Environment, Work, NO_REPLACE_OBJECTS};
use crate::runtime::{copy_tree, relative_to, remove_tree};
use crate::value::Value;
use crate::workflow_contract::{execute, Unfinished};

/// The Git commands of the copy have no time limit.
pub(super) const NO_LIMIT: Duration = Duration::from_secs(100 * 365 * 24 * 3600);

/// The commands that make the copy a repository with one commit, so that a `git diff` there is empty
/// and no repository around it is found.
const PRIVATE_REPOSITORY: [&[&str]; 3] = [
    &["init", "-q"],
    &["add", "-A", "-f"],
    &[
        "-c",
        "user.name=review",
        "-c",
        "user.email=review@invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "review copy",
    ],
];

fn is_excluded(rel: &OsStr, runtime: Option<&Path>) -> bool {
    let name = rel.as_bytes().rsplit(|byte| *byte == b'/').next();
    let name = name.unwrap_or_default();
    runtime.is_some_and(|runtime| runtime.as_os_str() == rel)
        || COPY_EXCLUDED_NAMES
            .iter()
            .any(|excluded| excluded.as_bytes() == name)
        || name.ends_with(b".egg-info")
}

/// Makes `<runtime root>/reviews/<job id>/tree`: the worktree as it is now, without its `.git`, the
/// runtime root, caches and build output, and without `strip`, what the harness would load from it. An
/// error leaves what was made until then; [`settle_job_dir`] removes it.
pub fn build_copy(
    worktree: &Path,
    runtime_root: &Path,
    job_id: &OsStr,
    strip: &[&str],
    interrupts: &Interrupts,
) -> Result<PathBuf> {
    interrupts.check().map_err(|_| ReviewError::Interrupted)?;
    let worktree = py_realpath(worktree)?;
    let runtime = relative_to(&py_realpath(runtime_root)?, &worktree);
    let layout = JobLayout::new(runtime_root, job_id);
    let tree = copy_tree(
        runtime_root,
        &worktree,
        layout.rel(&["tree"]),
        &mut |rel, _| is_excluded(rel, runtime.as_deref()),
    )?;
    for rel in strip {
        remove_tree(runtime_root, layout.rel(&["tree", rel]), &[])?;
    }
    let env = private_git_environ(&py_parent(&tree));
    for args in PRIVATE_REPOSITORY {
        let mut argv: Vec<OsString> = vec!["git".into(), "-C".into(), tree.clone().into()];
        argv.extend(args.iter().map(OsString::from));
        let place = Place::TerminalGroup;
        let done = execute(&argv, None, &env, Input::Null, NO_LIMIT, place, interrupts);
        let done = match done {
            Ok(done) | Err(Unfinished::TimedOut(done)) => done,
            Err(Unfinished::NotStarted(error)) => return Err(error.into()),
            Err(Unfinished::Interrupted) => return Err(ReviewError::Interrupted),
        };
        if done.returncode != 0 {
            let problem = String::from_utf8_lossy(&done.stderr);
            let evidence = vec![
                ("check", Value::Str("copy".into())),
                ("value", Value::Str(py_strip(&problem).to_owned())),
            ];
            let message = "could not make the review copy's private repository";
            return Err(refuse(message, evidence));
        }
    }
    Ok(tree)
}

/// The whole environment of a Git command in a copy: no configuration of the system or the operator, and
/// no repository above `ceiling`.
pub fn git_env(ceiling: &Path) -> Environment {
    let ceiling = py_normalize(ceiling).into_os_string();
    let variables = [
        ("PATH", SYSTEM_PATH.into()),
        ("HOME", ceiling.clone()),
        ("LC_ALL", "C".into()),
        ("GIT_CEILING_DIRECTORIES", ceiling),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
        (NO_REPLACE_OBJECTS.0, NO_REPLACE_OBJECTS.1.into()),
    ];
    variables.map(|(name, value)| (name.into(), value)).into()
}

/// [`git_env`] with what every Git command of the Controller gets. The settings of a command that only
/// reads also suit one that changes a copy or a clone of the Controller's own.
pub fn private_git_environ(ceiling: &Path) -> Environment {
    let mut env = git_env(ceiling);
    settle(&mut env, Work::Read);
    env
}

/// Removes everything of the job but, with `keep_sessions`, the sessions of its Codex home, which a later
/// admission still reads. It may be called again.
pub fn settle_job_dir(runtime_root: &Path, job_id: &OsStr, keep_sessions: bool) -> Result<()> {
    let layout = JobLayout::new(runtime_root, job_id);
    let own = [
        "tree",
        "home",
        "tmp",
        "verdict.md",
        "prompt.md",
        CLAUDE_HOME_NAME,
    ];
    for name in own {
        remove_tree(runtime_root, layout.rel(&[name]), &[])?;
    }
    let sessions = py_join(runtime_root, &layout.rel(&["codex-home", "sessions"]));
    let keep: &[&str] = if keep_sessions && py_is_dir(&sessions) {
        &["sessions"]
    } else {
        &[]
    };
    remove_tree(runtime_root, layout.rel(&["codex-home"]), keep)?;
    Ok(())
}
