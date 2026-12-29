//! Port of `controller/codex_worker_landing.py`: bringing a Codex worker's commits into the managed
//! repository.
//!
//! A worker commits in its private clone. A landing has one question: is what the clone holds exactly a
//! fast-forward of the managed branch, and nothing else. [`land`] makes every check first, fetches the
//! clone's branch into `refs/controller/landing/<job id>`, checks the range again on the fetched objects
//! and moves the managed branch with `merge --ff-only`. No hook and no maintenance runs. What the commits
//! contain is judged only for the implementer ([`Surface`]).
//!
//! After an interruption [`recover`] reads the recorded job and the managed repository and says what
//! happened. It writes nothing. Both use the same check of a moved branch.
//!
//! - `surface`: the paths and the fields of the state file that an implementer may change;
//! - `range`: the checks before the first write;
//! - `land`: the landing;
//! - `recovery`: the decision after an interruption, and the work that no commit has.

mod land;
mod range;
mod recovery;
mod surface;

pub use land::{land, land_with, Landing, OnIntent, Outcome, Request};
pub use range::MAX_LANDED_COMMITS;
pub use recovery::{
    decide as recover, decide_with as recover_with, unfinished_work, unfinished_work_with,
    unseen_work_with, Recovery,
};
pub use surface::{
    StateProfile, Surface, CHECKPOINT, MAX_STATE_BYTES, SELF_REVIEW, STATE_PATH,
    SURFACE_DIRECTORIES, SURFACE_FILES,
};

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_repr_list;
use workflow_platform::process::{Interrupted, Interrupts};

use crate::errors::ControllerError;
use crate::gitrepo::subprocess::also_when_interrupted;
use crate::gitrepo::{self, GitRepoError, Runner};
use crate::review::snapshot::raised;
use crate::review::{private_git_environ, ReviewError};
use crate::runtime::Raised;
use crate::value::Value;

/// Why a landing was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    SandboxBreach,
    CloneGitChanged,
    ExtraRefs,
    ManagedBranchMoved,
    ManagedTreeNotClean,
    RuntimeInsideManaged,
    ManagedHooksConfigured,
    NotADescendant,
    MergeCommit,
    TooManyCommits,
    Submodule,
    SurfaceTouched,
    StateTouched,
    FetchFailed,
    TipMoved,
    WouldOverwriteIgnored,
    FastForwardFailed,
    MergeLeftTreeDirty,
    LandingUnverified,
    LandingError,
    /// Only after an interruption, as the next one.
    LandingInterrupted,
    LandingUnreadable,
}

/// Every cause, in Python's order.
pub const CAUSES: [Cause; 22] = [
    Cause::SandboxBreach,
    Cause::CloneGitChanged,
    Cause::ExtraRefs,
    Cause::ManagedBranchMoved,
    Cause::ManagedTreeNotClean,
    Cause::RuntimeInsideManaged,
    Cause::ManagedHooksConfigured,
    Cause::NotADescendant,
    Cause::MergeCommit,
    Cause::TooManyCommits,
    Cause::Submodule,
    Cause::SurfaceTouched,
    Cause::StateTouched,
    Cause::FetchFailed,
    Cause::TipMoved,
    Cause::WouldOverwriteIgnored,
    Cause::FastForwardFailed,
    Cause::MergeLeftTreeDirty,
    Cause::LandingUnverified,
    Cause::LandingError,
    Cause::LandingInterrupted,
    Cause::LandingUnreadable,
];

impl Cause {
    pub fn name(self) -> &'static str {
        match self {
            Cause::SandboxBreach => "sandbox_breach",
            Cause::CloneGitChanged => "clone_git_changed",
            Cause::ExtraRefs => "extra_refs",
            Cause::ManagedBranchMoved => "managed_branch_moved",
            Cause::ManagedTreeNotClean => "managed_tree_not_clean",
            Cause::RuntimeInsideManaged => "runtime_inside_managed",
            Cause::ManagedHooksConfigured => "managed_hooks_configured",
            Cause::NotADescendant => "not_a_descendant",
            Cause::MergeCommit => "merge_commit",
            Cause::TooManyCommits => "too_many_commits",
            Cause::Submodule => "submodule",
            Cause::SurfaceTouched => "surface_touched",
            Cause::StateTouched => "state_touched",
            Cause::FetchFailed => "fetch_failed",
            Cause::TipMoved => "tip_moved",
            Cause::WouldOverwriteIgnored => "would_overwrite_ignored",
            Cause::FastForwardFailed => "fast_forward_failed",
            Cause::MergeLeftTreeDirty => "merge_left_tree_dirty",
            Cause::LandingUnverified => "landing_unverified",
            Cause::LandingError => "landing_error",
            Cause::LandingInterrupted => "landing_interrupted",
            Cause::LandingUnreadable => "landing_unreadable",
        }
    }
}

/// A refusal of the landing.
#[derive(Debug)]
struct Refusal {
    cause: Cause,
    message: String,
    /// Whether the managed branch was moved, or may have been.
    moved: bool,
    /// The managed paths that are changed.
    dirty: Vec<String>,
}

/// What ends a landing or a decision early.
#[derive(Debug)]
enum Stop {
    Refused(Refusal),
    /// A Git command failed. Where nothing gives it a cause, it is a `landing_error`.
    Git(ControllerError),
    /// Any other Python exception.
    Raised(Raised),
    /// Ctrl-C.
    Interrupted,
}

type Result<T, E = Stop> = std::result::Result<T, E>;

/// A refusal with the managed branch where it was.
fn refused(cause: Cause, message: impl Into<String>) -> Stop {
    Stop::Refused(Refusal {
        cause,
        message: message.into(),
        moved: false,
        dirty: Vec::new(),
    })
}

/// The refusal after the managed branch was moved, or may have been.
fn unverified(message: impl Into<String>) -> Stop {
    Stop::Refused(Refusal {
        cause: Cause::LandingUnverified,
        message: message.into(),
        moved: true,
        dirty: Vec::new(),
    })
}

impl Stop {
    /// A failed Git command as the refusal that `refusal` makes of its message.
    fn or_refused(self, refusal: impl FnOnce(&str) -> Stop) -> Stop {
        match self {
            Stop::Git(error) => refusal(&error.message),
            other => other,
        }
    }

    /// The text of the exception, unless it is a Ctrl-C.
    fn text(self) -> Result<String, Interrupted> {
        match self {
            Stop::Refused(refusal) => Ok(refusal.message),
            Stop::Git(error) => Ok(error.message),
            Stop::Raised(error) => Ok(error.to_string()),
            Stop::Interrupted => Err(Interrupted),
        }
    }
}

impl From<GitRepoError> for Stop {
    fn from(error: GitRepoError) -> Self {
        match error {
            GitRepoError::Refused(error) => Stop::Git(error),
            GitRepoError::Raised(error) => Stop::Raised(raised(error)),
        }
    }
}

impl From<WorkflowError> for Stop {
    fn from(error: WorkflowError) -> Self {
        Stop::Raised(error.into())
    }
}

impl From<ReviewError> for Stop {
    fn from(error: ReviewError) -> Self {
        match error {
            ReviewError::Raised(error) => Stop::Raised(error),
            ReviewError::Interrupted => Stop::Interrupted,
        }
    }
}

/// Runs the Git commands of a landing and looks for a Ctrl-C.
#[derive(Clone, Copy)]
struct Steps<'a> {
    runner: &'a Runner<'a>,
    interrupts: &'a Interrupts,
}

impl Steps<'_> {
    fn check(&self) -> Result<()> {
        self.interrupts.check().map_err(|_| Stop::Interrupted)
    }

    /// Runs one step unless a Ctrl-C is pending.
    fn run<T>(&self, step: impl FnOnce(&Runner) -> Result<T, GitRepoError>) -> Result<T> {
        self.check()?;
        self.finish(step)
    }

    /// Runs one step also when a Ctrl-C is pending: what follows a merge must not be left out. A Ctrl-C
    /// reaches Git too, so when both are there it is why the step failed.
    fn finish<T>(&self, step: impl FnOnce(&Runner) -> Result<T, GitRepoError>) -> Result<T> {
        also_when_interrupted(|| step(self.runner)).map_err(|error| match self.check() {
            Err(interrupted) => interrupted,
            Ok(()) => error.into(),
        })
    }

    /// The changed tracked entries of the managed repository, then its untracked paths.
    fn changes(&self, root: &Path) -> Result<Vec<String>> {
        let mut changes =
            self.finish(|runner| gitrepo::tracked_changes(root, Some(runner), true))?;
        changes.extend(self.finish(|runner| gitrepo::untracked_files(root, Some(runner), true))?);
        Ok(changes)
    }

    /// The commit of a local branch, `None` when there is no such branch. One whose commit is not in the
    /// object store cannot be read, which is an error: it is not a missing one.
    fn branch_commit(&self, root: &Path, branch: &str) -> Result<Option<String>> {
        let name = format!("refs/heads/{branch}");
        let commit = self.finish(|runner| gitrepo::ref_commit(root, &name, Some(runner), true))?;
        if commit.is_none() {
            let what = format!("the branch {branch}");
            self.finish(|runner| gitrepo::check_ref_object(root, &name, &what, Some(runner)))?;
        }
        Ok(commit)
    }

    /// Why the move of the managed branch to `tip` does not hold; `None` when it does: `HEAD` is the
    /// branch, the branch is at `tip` and the tree is clean. A read that fails is a reason too, because it
    /// cannot show that nothing moved.
    fn verify_move(&self, root: &Path, tip: &str, branch: &str) -> Result<Option<String>> {
        let read = || {
            let head = self.finish(|runner| gitrepo::head_state(root, Some(runner), true))?;
            if head.branch.as_deref() != Some(branch) {
                let on = shown_head(head.branch.as_deref());
                return Ok(Some(format!("HEAD is on {on}, not on {branch}")));
            }
            let commit = self.branch_commit(root, branch)?;
            if commit.as_deref() != Some(tip) {
                let at = or_none(commit.as_deref());
                return Ok(Some(format!(
                    "the branch {branch} is at {at}, not at {tip}"
                )));
            }
            let mut changes = self.changes(root)?;
            if changes.is_empty() {
                return Ok(None);
            }
            changes.sort_unstable();
            let changes = first_of(&changes);
            Ok(Some(format!(
                "the managed tree is not clean after the move: {changes}"
            )))
        };
        match read() {
            Err(Stop::Git(error)) => Ok(Some(format!(
                "the managed repository could not be read: {}",
                error.message
            ))),
            other => other,
        }
    }
}

/// `repr(items[:20])`, as the messages show a list.
fn first_of(items: &[String]) -> String {
    py_repr_list(&items[..items.len().min(20)])
}

/// The ref of a landing that could not be deleted, and `message` with the command that deletes it.
pub fn ref_left(message: &str, job_id: &str) -> (String, String) {
    let name = format!("{}{job_id}", gitrepo::LANDING_REF_PREFIX);
    let left =
        format!("the landing ref could not be deleted; delete it with `git update-ref -d {name}`");
    let message = match message {
        "" => left,
        _ => format!("{message}; {left}"),
    };
    (name, message)
}

fn or_none(text: Option<&str>) -> &str {
    text.unwrap_or("None")
}

fn shown_head(branch: Option<&str>) -> &str {
    branch.unwrap_or("a detached commit")
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn strings(values: &[String]) -> Value {
    Value::List(values.iter().map(string).collect())
}

/// Makes what runs the Git commands, for the folder above which no repository is looked for. The second
/// argument is true for the fetch, which alone may use the transport of files.
pub type Runners<'a> = dyn Fn(&Path, bool) -> Box<Runner<'a>> + 'a;

/// The [`Runners`] of a real landing: no configuration of the system or the operator, and no optional
/// locks.
pub fn runner(ceiling: &Path, fetch: bool) -> Box<Runner<'static>> {
    let mut env = private_git_environ(ceiling);
    if fetch {
        env.insert("GIT_ALLOW_PROTOCOL".into(), "file".into());
    }
    Box::new(gitrepo::subprocess_runner(Some(env), None))
}
