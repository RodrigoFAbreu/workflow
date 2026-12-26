//! Port of `controller/codex_carry.py`: the uncommitted Workflow files of a work item, carried into a
//! Codex worker's private clone and back.
//!
//! A clone has only what is committed. The roles that apply a review also need the plan files, the state
//! file and the ignored folder `.ai-review/<work item>/`. [`CarrySet`] says which paths those are; it
//! comes from the managed repository, never from the worker. [`carry_in`] writes them into the clone.
//! When the worker has ended, [`check_out`] makes every check, and only then does [`write_out`] write the
//! changed members into the managed repository.
//!
//! The `codex_carry` block of the job's record says how far a carry came. Each step gives the block to the
//! caller's [`Persist`] function, and [`recover`] finishes or ends a carry from it.
//!
//! - `set`: the paths, and which of them are dirty;
//! - `member`: reading one file, with the checks of its name, place, kind, size and content;
//! - `block`: the recorded block, in which any value may stand;
//! - `inward`: the pending commit and the way into the clone;
//! - `outward`: the checks after the worker and the writes;
//! - `recovery`: what is left to do after an interruption.
//!
//! A Ctrl-C is looked at before each command and before each write into the managed repository, never
//! between the last write and the record of it.

mod block;
mod inward;
mod member;
mod outward;
mod recovery;
mod set;

pub use block::{mark_worker_ran, start_block, Persist, STAGES_IN_ORDER};
pub use inward::{carry_in, carry_in_with, commit_pending, commit_pending_with, remove_carry};
pub use member::{collect_in, managed_digests, read_member, Carried, CarriedIn, Member};
pub use outward::{
    check_out, check_out_with, managed_entry, not_written, write_out, OutPlan, Outcome, StateEntry,
    Write,
};
pub use recovery::{recover, recover_with, Recovery};
pub use set::{
    check_dirty, compute, dirty_paths, verified_sources, workflow_names, CarrySet, Sources,
    WorkflowNames, IN_DIRS, ITEM_ROOT, ITEM_ROOT_DERIVED, ITEM_ROOT_DERIVED_PREFIXES, ROLES,
};

pub use crate::codex_worker_landing::STATE_PATH;

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::decode_utf8_strict;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::Interrupts;

use crate::codex_worker_sandbox::name_order;
use crate::codex_worker_tree::{CodexTreeError, TreeError};
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::also_when_interrupted;
use crate::gitrepo::{GitRepoError, Runner};
use crate::review::snapshot::raised;
use crate::review::ReviewError;
use crate::runtime::{evidence, Raised};
use crate::value::{self, DumpOptions, Value};

/// Why a carry was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    ForeignDirt,
    CommitPendingFailed,
    MemberRefused,
    UnexpectedCommit,
    CloneGitChanged,
    IndexChanged,
    OutOfSet,
    ManagedChanged,
    StateForeign,
    CloneGone,
}

/// Every cause, in Python's order.
pub const CAUSES: [Cause; 10] = [
    Cause::ForeignDirt,
    Cause::CommitPendingFailed,
    Cause::MemberRefused,
    Cause::UnexpectedCommit,
    Cause::CloneGitChanged,
    Cause::IndexChanged,
    Cause::OutOfSet,
    Cause::ManagedChanged,
    Cause::StateForeign,
    Cause::CloneGone,
];

impl Cause {
    pub fn name(self) -> &'static str {
        match self {
            Cause::ForeignDirt => "carry_foreign_dirt",
            Cause::CommitPendingFailed => "carry_commit_pending_failed",
            Cause::MemberRefused => "carry_member_refused",
            Cause::UnexpectedCommit => "carry_unexpected_commit",
            Cause::CloneGitChanged => "clone_git_changed",
            Cause::IndexChanged => "carry_index_changed",
            Cause::OutOfSet => "carry_out_of_set",
            Cause::ManagedChanged => "carry_managed_changed",
            Cause::StateForeign => "carry_state_foreign",
            Cause::CloneGone => "carry_clone_gone",
        }
    }
}

/// A refusal of the carry. The evidence ends with the cause; that of a refused member begins with the
/// `detail`: `name`, `kind`, `git`, `gitlink`, `escape`, `bound`, `armour` or `absent`.
#[derive(Clone, Debug)]
pub struct CarryError {
    pub cause: Cause,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl CarryError {
    /// Both the Python class and its `code`.
    pub const CODE: &'static str = "CarryError";
}

/// What a function of this module raises.
#[derive(Clone, Debug)]
pub enum CarryStop {
    Refused(CarryError),
    /// There is no clone; the reason is the one of [`crate::codex_worker_tree::prepare`].
    NoClone(CodexTreeError),
    /// Any other Python exception.
    Raised(Raised),
    /// Ctrl-C.
    Interrupted,
}

pub type Result<T, E = CarryStop> = std::result::Result<T, E>;

impl CarryStop {
    /// A failed Git command as the refusal that `refusal` makes of it.
    fn or_refused(self, refusal: impl FnOnce(ControllerError) -> CarryStop) -> CarryStop {
        match self {
            CarryStop::Raised(Raised::Refusal(error))
                if error.kind == ErrorKind::GitOperationError =>
            {
                refusal(error)
            }
            other => other,
        }
    }
}

impl<E: Into<Raised>> From<E> for CarryStop {
    fn from(error: E) -> Self {
        CarryStop::Raised(error.into())
    }
}

impl From<GitRepoError> for CarryStop {
    fn from(error: GitRepoError) -> Self {
        match error {
            GitRepoError::Refused(error) => error.into(),
            GitRepoError::Raised(error) => raised(error).into(),
        }
    }
}

impl From<ReviewError> for CarryStop {
    fn from(error: ReviewError) -> Self {
        match error {
            ReviewError::Raised(error) => CarryStop::Raised(error),
            ReviewError::Interrupted => CarryStop::Interrupted,
        }
    }
}

impl From<TreeError> for CarryStop {
    fn from(error: TreeError) -> Self {
        match error {
            TreeError::Refused(error) => CarryStop::NoClone(error),
            TreeError::Raised(error) => CarryStop::Raised(error),
            TreeError::Interrupted => CarryStop::Interrupted,
        }
    }
}

fn refused(cause: Cause, message: impl Into<String>, items: Vec<(&str, Value)>) -> CarryStop {
    refused_with(cause, message, evidence(items))
}

/// A refusal with the evidence of another one.
fn refused_with(
    cause: Cause,
    message: impl Into<String>,
    mut evidence: Vec<(String, Value)>,
) -> CarryStop {
    evidence.push(("cause".to_owned(), string(cause.name())));
    CarryStop::Refused(CarryError {
        cause,
        message: message.into(),
        evidence,
    })
}

/// What runs the Git commands of a carry.
#[derive(Clone, Copy)]
pub struct Runners<'a> {
    /// The managed repository's, before the worker ran; `None` for the default of [`crate::gitrepo`].
    pub managed: Option<&'a Runner<'a>>,
    /// Those that make and fill the clone, without the configuration of the system or the operator.
    pub clone: &'a Runner<'a>,
    /// As `clone`, and without optional locks: those that only read.
    pub quiet: &'a Runner<'a>,
}

/// Runs steps and looks for a Ctrl-C before each.
#[derive(Clone, Copy)]
struct Steps<'a>(&'a Interrupts);

impl Steps<'_> {
    fn check(self) -> Result<()> {
        self.0.check().map_err(|_| CarryStop::Interrupted)
    }

    /// Runs one command unless a Ctrl-C is pending.
    fn run<T>(self, step: impl FnOnce() -> Result<T, GitRepoError>) -> Result<T> {
        self.check()?;
        self.finish(step)
    }

    /// Runs one command also when a Ctrl-C is pending. A Ctrl-C reaches Git too, so when both are there
    /// it is why the command failed.
    fn finish<T>(self, step: impl FnOnce() -> Result<T, GitRepoError>) -> Result<T> {
        also_when_interrupted(step).map_err(|error| match self.check() {
            Err(interrupted) => interrupted,
            Ok(()) => error.into(),
        })
    }
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn strings(values: &[String]) -> Value {
    Value::List(values.iter().map(string).collect())
}

fn optional(value: Option<String>) -> Value {
    value.map_or(Value::None, Value::Str)
}

/// The first of the sorted paths, as messages and evidence show them.
fn head(paths: &[String]) -> Vec<String> {
    let mut paths = sorted(paths);
    paths.truncate(20);
    paths
}

fn sorted(paths: &[String]) -> Vec<String> {
    let mut paths = paths.to_vec();
    paths.sort_by_cached_key(|path| name_order(path));
    paths
}

/// The JSON document in the bytes of a file.
fn document(data: &[u8]) -> Result<Value, WorkflowError> {
    let text = decode_utf8_strict(data)
        .map_err(|error| WorkflowError::builtin("UnicodeDecodeError", error.to_string()))?;
    value::loads(&text).map_err(|error| WorkflowError::from_loads_error(&error))
}

/// The digest of a work item's entry in the state file.
fn entry_digest(entry: &Value) -> Result<String, WorkflowError> {
    let text = value::dumps_with(entry, &DumpOptions::COMPACT_SORTED)?;
    Ok(sha256_hex(text.as_bytes()))
}

/// Runs `run` with the [`Runners`] of a real carry; `ceiling` is the folder above which Git looks for no
/// repository.
fn with_runners<T>(ceiling: &Path, run: impl FnOnce(&Runners) -> T) -> T {
    use crate::codex_worker_tree::scrubbed_runner;
    run(&Runners {
        managed: None,
        clone: &scrubbed_runner(ceiling),
        quiet: &scrubbed_runner(ceiling),
    })
}
