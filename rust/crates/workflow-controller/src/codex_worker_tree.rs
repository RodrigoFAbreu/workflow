//! Port of `controller/codex_worker_tree.py`: the private clone that a Codex worker runs in.
//!
//! A worker never runs in the managed repository. [`prepare`] clones the managed branch at the commit
//! that the Controller recorded before the job, and cuts every connection back: the clone has no remote,
//! no alternates and no hooks. It refuses when the branch has moved or its tree is not clean. No Git
//! command here sees the configuration of the system or of the operator. The managed repository is only
//! read, without optional locks and without its fsmonitor program.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput};
use workflow_core::pyfmt::os::{path_text, py_normalize, py_realpath};
use workflow_core::pyfmt::splitlines;
use workflow_platform::process::Interrupts;

use crate::codex_sandbox::contains;
use crate::codex_worker_sandbox::{check_worktree, guard_digest, WorkerLayout};
use crate::errors::ControllerError;
use crate::gitrepo::{self, status_path, GitRepoError, Runner};
use crate::review::snapshot::raised;
use crate::review::{private_git_environ, ReviewError};
use crate::runtime::{remove_tree, Raised};
use crate::value::Value;

/// The author of every commit of a worker. The commands in the sandbox have no identity of their own, so
/// the clone's configuration names it.
pub const WORKER_AUTHOR_NAME: &str = "Codex worker";
pub const WORKER_AUTHOR_EMAIL: &str = "codex-worker@controller.invalid";

/// Why there is no clone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    DetachedHead,
    ManagedBranchMoved,
    ManagedTreeNotClean,
    RuntimeInsideManaged,
    ManagedHooksConfigured,
    CloneFailed,
}

/// Every cause, in Python's order.
pub const CAUSES: [Cause; 6] = [
    Cause::DetachedHead,
    Cause::ManagedBranchMoved,
    Cause::ManagedTreeNotClean,
    Cause::RuntimeInsideManaged,
    Cause::ManagedHooksConfigured,
    Cause::CloneFailed,
];

impl Cause {
    pub fn name(self) -> &'static str {
        match self {
            Cause::DetachedHead => "detached_head",
            Cause::ManagedBranchMoved => "managed_branch_moved",
            Cause::ManagedTreeNotClean => "managed_tree_not_clean",
            Cause::RuntimeInsideManaged => "runtime_inside_managed",
            Cause::ManagedHooksConfigured => "managed_hooks_configured",
            Cause::CloneFailed => "clone_failed",
        }
    }
}

/// The clone could not be made, or the managed repository is in no state for one. The evidence ends with
/// the cause.
#[derive(Clone, Debug)]
pub struct CodexTreeError {
    pub cause: Cause,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl CodexTreeError {
    /// Both the Python class and its `code`.
    pub const CODE: &'static str = "CodexTreeError";

    fn new(cause: Cause, message: String, mut evidence: Vec<(String, Value)>) -> Self {
        evidence.push(("cause".to_owned(), string(cause.name())));
        CodexTreeError {
            cause,
            message,
            evidence,
        }
    }
}

/// What a function of this module raises.
#[derive(Clone, Debug)]
pub enum TreeError {
    Refused(CodexTreeError),
    /// Any other Python exception.
    Raised(Raised),
    /// Ctrl-C.
    Interrupted,
}

impl From<WorkflowError> for TreeError {
    fn from(error: WorkflowError) -> Self {
        TreeError::Raised(error.into())
    }
}

pub type Result<T, E = TreeError> = std::result::Result<T, E>;

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn strings(values: &[String]) -> Value {
    Value::List(values.iter().map(string).collect())
}

fn refused(cause: Cause, message: impl Into<String>, evidence: Vec<(&str, Value)>) -> TreeError {
    let evidence = crate::runtime::evidence(evidence);
    TreeError::Refused(CodexTreeError::new(cause, message.into(), evidence))
}

/// The refusal for a command or a check that failed, with its evidence.
fn failed(what: &str, error: ControllerError) -> TreeError {
    let message = format!("{what}: {}", error.message);
    TreeError::Refused(CodexTreeError::new(
        Cause::CloneFailed,
        message,
        error.evidence,
    ))
}

const UNREADABLE: &str = "the managed repository could not be read";
const NOT_MADE: &str = "the clone could not be made";

/// Runs one step unless a Ctrl-C is pending. A Ctrl-C reaches Git too, so when both are there it is why
/// the step failed.
fn step<T>(
    interrupts: &Interrupts,
    what: &str,
    run: impl FnOnce() -> Result<T, GitRepoError>,
) -> Result<T> {
    let check = || interrupts.check().map_err(|_| TreeError::Interrupted);
    check()?;
    run().map_err(|error| match (check(), error) {
        (Err(interrupted), _) => interrupted,
        (_, GitRepoError::Refused(error)) => failed(what, error),
        (_, GitRepoError::Raised(error)) => TreeError::Raised(raised(error)),
    })
}

/// What [`prepare`] accepts and records besides the defaults.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options<'a> {
    /// For a job that lands nothing: a tree with changes is accepted, and [`Prepared::dirty`] has them.
    pub read_only: bool,
    /// For a carry: a tree with changes is accepted when each changed path is one of these.
    pub allow_dirty: Option<&'a [String]>,
    /// For the implementer: the guard leaves out the Workflow's own folder in `.git`.
    pub workflow_metadata: bool,
}

/// The changed and the untracked paths of the managed repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dirty {
    /// The entries of `git status --porcelain`.
    pub tracked_changes: Vec<String>,
    pub untracked: Vec<String>,
}

impl Dirty {
    fn items(&self) -> Vec<(&'static str, Value)> {
        vec![
            ("tracked_changes", strings(&self.tracked_changes)),
            ("untracked", strings(&self.untracked)),
        ]
    }

    /// Both lists, by their names.
    pub fn to_value(&self) -> Value {
        Value::Dict(crate::runtime::evidence(self.items()))
    }
}

/// A clone, ready for a worker.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub path: PathBuf,
    /// The branch that is checked out, and its commit.
    pub branch: String,
    pub base: String,
    /// The digest of `.git` before the job.
    pub guard: Value,
    /// Only for a read-only job.
    pub dirty: Option<Dirty>,
}

impl Prepared {
    /// The `clone` block of the job's record.
    pub fn to_value(&self) -> Value {
        let mut block = vec![
            ("path", string(path_text(&self.path))),
            ("branch", string(self.branch.as_str())),
            ("base", string(self.base.as_str())),
            ("guard", self.guard.clone()),
        ];
        let dirty = self.dirty.as_ref().map(Dirty::to_value);
        block.extend(dirty.map(|dirty| ("dirty", dirty)));
        Value::Dict(crate::runtime::evidence(block))
    }
}

/// Runs Git with no configuration of the system or the operator, with no repository above `ceiling`, and
/// without optional locks.
pub fn scrubbed_runner(
    ceiling: &Path,
) -> impl Fn(&[OsString]) -> Result<GitOutput, GitError> + Send + Sync {
    gitrepo::subprocess_runner(Some(private_git_environ(ceiling)), None)
}

/// The hooks that the managed repository's configuration defines, also in a file that it includes.
pub fn managed_hooks(
    repo_root: &Path,
    runner: Option<&Runner>,
) -> Result<Vec<String>, GitRepoError> {
    let args = ["--get-regexp", r"^hook\."];
    let output = gitrepo::config_probe(repo_root, &args, runner)?.unwrap_or_default();
    let lines = splitlines(&output, false).into_iter();
    let lines = lines.filter(|line| !line.is_empty());
    Ok(lines.map(str::to_owned).collect())
}

/// Whether the runtime root is the managed root or lies below it, links resolved.
pub fn runtime_is_inside(runtime_root: &Path, managed_root: &Path) -> Result<bool, WorkflowError> {
    Ok(contains(
        &py_realpath(managed_root)?,
        &py_realpath(runtime_root)?,
    ))
}

/// The managed repository's changes, read without optional locks.
pub fn managed_dirty(root: &Path, layout: &WorkerLayout, interrupts: &Interrupts) -> Result<Dirty> {
    dirty_with(root, &scrubbed_runner(&layout.base()), interrupts)
}

fn dirty_with(root: &Path, runner: &Runner, interrupts: &Interrupts) -> Result<Dirty> {
    Ok(Dirty {
        tracked_changes: step(interrupts, UNREADABLE, || {
            gitrepo::tracked_changes(root, Some(runner), true)
        })?,
        untracked: step(interrupts, UNREADABLE, || {
            gitrepo::untracked_files(root, Some(runner), true)
        })?,
    })
}

/// Refuses a managed repository that a clone may not start from, and gives its branch. Nothing is
/// written.
pub fn check_managed(
    root: &Path,
    layout: &WorkerLayout,
    base: &str,
    options: &Options,
    interrupts: &Interrupts,
) -> Result<String> {
    let runner = scrubbed_runner(&layout.base());
    check_with(root, layout, base, options, &runner, interrupts)
}

fn check_with(
    root: &Path,
    layout: &WorkerLayout,
    base: &str,
    options: &Options,
    runner: &Runner,
    interrupts: &Interrupts,
) -> Result<String> {
    let head = step(interrupts, UNREADABLE, || {
        gitrepo::head_state(root, Some(runner), true)
    })?;
    let optional = |text: Option<String>| text.map_or(Value::None, Value::Str);
    let Some(branch) = head.branch else {
        let message =
            "the managed repository's HEAD is detached; a Codex worker's clone starts from a branch";
        let evidence = vec![("commit", optional(head.commit))];
        return Err(refused(Cause::DetachedHead, message, evidence));
    };
    let commit = step(interrupts, UNREADABLE, || {
        gitrepo::ref_commit(root, &format!("refs/heads/{branch}"), Some(runner), true)
    })?;
    if commit.as_deref() != Some(base) {
        let message = format!(
            "the managed branch {branch} is at {}, not at {base}, the commit recorded before the job",
            commit.as_deref().unwrap_or("None")
        );
        let evidence = vec![
            ("branch", string(branch)),
            ("branch_commit", optional(commit)),
            ("base", string(base)),
        ];
        return Err(refused(Cause::ManagedBranchMoved, message, evidence));
    }
    let dirty = dirty_with(root, runner, interrupts)?;
    let changed = dirty.tracked_changes.iter().map(|entry| status_path(entry));
    let mut changed = changed.chain(dirty.untracked.iter().map(String::as_str));
    let is_allowed = |path: &str| {
        let allowed = options.allow_dirty.unwrap_or_default();
        allowed.iter().any(|allowed| allowed == path)
    };
    if !options.read_only && !changed.all(is_allowed) {
        let message =
            "the managed repository has uncommitted changes, which a clone cannot receive and a \
                       landing could not return";
        return Err(refused(Cause::ManagedTreeNotClean, message, dirty.items()));
    }
    if runtime_is_inside(layout.runtime_root(), root)? {
        let message =
            "the Controller's runtime root lies inside the managed repository; a landing could \
                       add a file to the Controller's own state";
        let evidence = vec![
            ("runtime_root", string(path_text(layout.runtime_root()))),
            ("managed_root", string(path_text(root))),
        ];
        return Err(refused(Cause::RuntimeInsideManaged, message, evidence));
    }
    let hooks = step(interrupts, UNREADABLE, || managed_hooks(root, Some(runner)))?;
    if !hooks.is_empty() {
        let message =
            "the managed repository defines a config hook, which a landing would have to switch \
                       off event by event";
        let evidence = vec![("hooks", strings(&hooks))];
        return Err(refused(Cause::ManagedHooksConfigured, message, evidence));
    }
    Ok(branch)
}

/// Runs a Git command that only has to succeed; `what` names it in a refusal.
fn run_git(argv: Vec<OsString>, runner: &Runner, what: &str) -> Result<(), GitRepoError> {
    match runner(&argv) {
        Ok(done) if done.status == 0 => Ok(()),
        Ok(done) => Err(gitrepo::failed(what, &argv, &done)),
        Err(error) => Err(gitrepo::could_not_run(what, &argv, error)),
    }
}

/// Refuses as [`check_managed`] does, then makes the private clone at the layout's worktree. When that
/// fails or a Ctrl-C ends it, nothing is left there.
pub fn prepare(
    root: &Path,
    layout: &WorkerLayout,
    base: &str,
    options: &Options,
    interrupts: &Interrupts,
) -> Result<Prepared> {
    let runners = Runners {
        managed: &scrubbed_runner(&layout.base()),
        clone: &scrubbed_runner(&layout.base()),
    };
    prepare_with(root, layout, base, options, &runners, interrupts)
}

/// What runs the commands of [`prepare`]: those that read the managed repository, without optional
/// locks, and those that make the clone.
pub struct Runners<'a> {
    pub managed: &'a Runner<'a>,
    pub clone: &'a Runner<'a>,
}

/// [`prepare`] with the runs of its commands as an argument.
pub fn prepare_with(
    root: &Path,
    layout: &WorkerLayout,
    base: &str,
    options: &Options,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<Prepared> {
    let branch = check_with(root, layout, base, options, runners.managed, interrupts)?;
    let dirty = match options.read_only {
        true => Some(dirty_with(root, runners.managed, interrupts)?),
        false => None,
    };
    // Until here nothing was made, so nothing is removed.
    interrupts.check().map_err(|_| TreeError::Interrupted)?;
    let clone = layout.worktree();
    let made = make_clone(
        root,
        &clone,
        &branch,
        base,
        options,
        runners.clone,
        interrupts,
    );
    let guard = made.inspect_err(|_| {
        // The reason why there is no clone is told, not one why it could not be removed.
        let _ = remove_tree(layout.runtime_root(), layout.rel(&["tree"]), &[]);
    })?;
    Ok(Prepared {
        path: clone,
        branch,
        base: base.to_owned(),
        guard,
        dirty,
    })
}

/// Makes the clone and gives the digest of its `.git`.
fn make_clone(
    root: &Path,
    clone: &Path,
    branch: &str,
    base: &str,
    options: &Options,
    runner: &Runner,
    interrupts: &Interrupts,
) -> Result<Value> {
    let mut argv: Vec<OsString> = [
        "git",
        "clone",
        "--no-checkout",
        "--no-local",
        "--no-hardlinks",
        "--no-tags",
        "--single-branch",
        "--branch",
        branch,
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "--",
    ]
    .map(OsString::from)
    .into();
    argv.extend([py_normalize(root).into(), clone.into()]);
    step(interrupts, NOT_MADE, || run_git(argv, runner, "clone"))?;
    let in_clone = |args: &[&str], what: &str| {
        let mut argv: Vec<OsString> = vec!["git".into(), "-C".into(), clone.into()];
        argv.extend(args.iter().map(OsString::from));
        step(interrupts, NOT_MADE, || run_git(argv, runner, what))
    };
    in_clone(&["remote", "remove", "origin"], "remote remove")?;
    for (key, value) in [
        ("core.hooksPath", "/dev/null"),
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
        ("user.name", WORKER_AUTHOR_NAME),
        ("user.email", WORKER_AUTHOR_EMAIL),
    ] {
        in_clone(&["config", "--local", key, value], "config")?;
    }
    step(interrupts, NOT_MADE, || {
        gitrepo::checkout_branch_at(clone, branch, base, Some(runner))
    })?;
    interrupts.check().map_err(|_| TreeError::Interrupted)?;
    let guard = check_worktree(clone);
    let guard = guard.and_then(|()| guard_digest(clone, options.workflow_metadata));
    guard.map_err(|error| match error {
        ReviewError::Raised(Raised::Refusal(error)) => failed(NOT_MADE, error),
        ReviewError::Raised(error) => TreeError::Raised(error),
        ReviewError::Interrupted => TreeError::Interrupted,
    })
}
