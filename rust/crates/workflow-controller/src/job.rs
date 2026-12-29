//! Port of `controller/job.py`: what a job records, and what its end means.
//!
//! - `pre_state`: the state before a step, and the phase after it;
//! - `release`: whether the target still runs the Workflow that the step was admitted under;
//! - `resolution`: the fields that the end of a job writes into its record;
//! - `validity`: whether a record that was read can be believed;
//! - `files`: the job files of a runtime root, the kinds of their records, and the commands that a
//!   message about one names;
//! - `record`: the blocks of a record, and [`persist`], which writes it with its event;
//! - `run`: the record of a `step` or `run`, and the records of a step that starts no worker;
//! - `accounting`: what a job takes from the usage budget;
//! - `codex_clone`: what a job of Codex leaves behind: processes, credentials and its clone;
//! - `codex_landing`: the landing of its commits, and its end after its Controller was lost;
//! - `codex_review`: a review by Codex, and its end after its Controller was lost;
//! - `carry_judgement`, with `carry_gate` and `carry_handover`: what the end of a job means whose
//!   changes were carried back;
//! - `carry_end`: that end: the changes carried back, the review bundle made again, the record;
//! - `supervisor`: the lock of the Controller that watches a job;
//! - `processes`: the processes that a question about a job is asked of;
//! - `holds`: why a record must wait, while something of its job runs or nobody can tell;
//! - `pending`: the open jobs of a target, which no new step may pass;
//! - `lifecycle`: the lifecycle lock, and who holds it;
//! - `supervise` and `reattach`: how a later Controller goes on with the worker of a lost one;
//! - `plan`: what the next step does, which only reads;
//! - `own_job`: what the jobs share in which the Controller itself acts at an external gate;
//! - `resume`, with `external_end`: the end of each job whose Controller was lost;
//! - `abandon`: a job that its operator gives up;
//! - `review_job`: the job that runs an external review and hands its verdict to the Workflow;
//! - `functional_job` and `functional_end`: the job that runs the functional tester and hands the
//!   result of each flow to the Workflow;
//! - `report`: the job that reports a pull request to the Workflow;
//! - `figures`: the telemetry and the usage in the record of an ended job;
//! - `events`: what a record means to the user, as the events of the notifications;
//! - `notices`: these events sent, and sent again after a crash.
//!
//! These functions run only Git commands that read and the Workflow's reading commands. What writes
//! a file says so.
//!
//! # What is not ported
//!
//! Every admitted target speaks the orchestration protocol, and there the Workflow's own `reconcile`
//! judges a step. Python judges a job of Workflow 2.5.1 and 2.6.0 itself, from a table. Those
//! releases are dropped (D-031), and with them all that only their jobs use:
//!
//! - the table: `EXPECTED_OUTCOMES`, `ExpectedOutcome`, `WriterCall`, `BranchSpec`,
//!   `expected_outcomes_for`, `_expected_outcome_for`, `_expected_transition`, `_row_branch` and
//!   `_INCOMPLETE_EFFECT_PHASES`;
//! - its self-checks, the `property_*` functions;
//! - its conditions, the `_predicate_*` and `_postcondition_*` functions, and what only they read;
//! - the judgement by it: `_verification_contract`, `_row_clauses_failure`, `_verify_transition`,
//!   `_row2_verified` and `_transition_not_observed_evidence`;
//! - the ending `INCOMPLETE` of an ordinary job; old records still hold it;
//! - in the pre-state, the digest of the review bundle and the readers of its manifest, of the
//!   functional review and of its checklist. A protocol target's files are the Workflow's to read.
//!
//! `resume` judges no open record of such a release, which has no `protocol` block: once its worker is
//! verifiably gone the job has failed, because the release changed. Anything else refuses the record
//! like the release itself.

mod abandon;
mod accounting;
mod carry_end;
mod carry_gate;
mod carry_handover;
mod carry_judgement;
mod codex_apply;
mod codex_clone;
mod codex_job;
mod codex_landing;
mod codex_review;
mod events;
mod external_end;
mod figures;
mod files;
mod functional_end;
mod functional_job;
mod gates;
mod holds;
mod job_processes;
mod launch;
mod lifecycle;
mod notices;
mod own_job;
mod pending;
mod plan;
mod pre_state;
mod processes;
mod reattach;
mod record;
mod release;
mod report;
mod resolution;
mod resume;
mod review_choice;
mod review_job;
mod run;
mod step;
mod supervise;
mod supervisor;
mod validity;
mod worker_route;

pub use abandon::OPERATOR_ABANDONED_CODE;
pub use accounting::*;
pub use carry_end::*;
pub use carry_gate::{lands_commits, CARRY_BUNDLE_GATE_CODE};
pub use carry_judgement::{judge_carry, Judged, Judgement};
pub use codex_clone::*;
pub use codex_landing::*;
pub use codex_review::*;
pub use events::*;

// The end of a live launch, a review and a functional test use them too.
pub(crate) use figures::*;
pub use files::*;
pub use functional_job::*;
pub use gates::*;
pub use holds::*;
pub(crate) use job_processes::recorded_worker;
pub use lifecycle::*;
pub use notices::*;
pub use own_job::{NewJobId, UsageGate};
pub use pending::*;
pub use plan::*;
pub use pre_state::{observe_post_phase, tracked_changes_baseline, PreState};
pub use processes::Processes;
pub use reattach::*;
pub use record::*;
pub use release::{installed_release, refuse_changed_release, ManifestError};
pub use report::*;
pub use resolution::{
    branch_invariant_violation, failure_evidence, job_ending, limit_moved_nothing,
    protocol_resolution, usage_limit_interrupted, usage_limit_of, usage_limit_valid, Fields,
    RuntimeRoots, BRANCH_INVARIANT_VIOLATED_CODE, COMPLETION_NOT_COMMITTED_REASON,
    RECONCILE_INVALID_REASON, USAGE_LIMIT_REACHED_CODE, WORKFLOW_PROTOCOL_FAILED_REASON,
    WORKFLOW_RELEASE_CHANGED_REASON,
};
pub use resume::Resuming;
pub use review_choice::*;
pub use review_job::*;
pub use run::*;
pub use step::*;
pub use supervise::*;
pub use supervisor::*;
pub use validity::{validate_record, Invalid};
pub use worker_route::*;

use validity::repr;

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::Interrupts;

use crate::errors::ControllerError;
use crate::evidence;
use crate::gitrepo::GitRepoError;
use crate::review::snapshot::raised;
use crate::runtime;
use crate::value::Value;
use crate::workflow_contract::QueryError;

/// The `schema_version` of an ordinary job record.
const SCHEMA_VERSION: i64 = 1;

/// The `status` of a job that is written down and has no worker yet.
pub const STATUS_PLANNED: &str = "PLANNED";
/// The `status` of a job whose worker is about to start, or runs.
pub const STATUS_LAUNCHED: &str = "LAUNCHED";
/// The `status` of a job whose worker has ended and whose step is not judged yet.
pub const STATUS_COMPLETED: &str = "COMPLETED";
/// The `status` of a job whose step is proven.
pub const STATUS_FINISHED: &str = "FINISHED";
/// The `status` of a job that failed, or whose effect cannot be proven.
pub const STATUS_FAILED: &str = "FAILED";
/// The `status` of a job that stopped early and moved nothing.
pub const STATUS_INTERRUPTED: &str = "INTERRUPTED";
/// The `status` of a job that moved something but not all: only old records have it.
pub const STATUS_INCOMPLETE: &str = "INCOMPLETE";
/// The `status` of a step that waits for a person.
pub const STATUS_GATE_BLOCKED: &str = "GATE_BLOCKED";
/// The `status` of a step whose action this Controller does not run.
pub const STATUS_DECLINED: &str = "DECLINED";
/// The `status` of a step that a newer Controller is to take.
pub const STATUS_HANDOFF_PENDING: &str = "HANDOFF_PENDING";

/// The statuses that `resume` still has to bring to an end.
pub const NON_TERMINAL_STATUSES: [&str; 3] = [STATUS_PLANNED, STATUS_LAUNCHED, STATUS_COMPLETED];
/// The statuses that are an end. There is no other status than these ten.
pub const TERMINAL_STATUSES: [&str; 7] = [
    STATUS_FINISHED,
    STATUS_FAILED,
    STATUS_INTERRUPTED,
    STATUS_INCOMPLETE,
    STATUS_GATE_BLOCKED,
    STATUS_DECLINED,
    STATUS_HANDOFF_PENDING,
];

/// What a function of this module raises.
pub type JobError = QueryError;

pub type Result<T, E = JobError> = std::result::Result<T, E>;

/// The commit at `HEAD`, or `None` when Git names none.
pub fn current_head(root: &Path, interrupts: &Interrupts) -> Result<Option<String>> {
    interrupts.check()?;
    let done = evidence::run_git(root, &["rev-parse", "HEAD"], None).map_err(JobError::Raised)?;
    if done.returncode != 0 {
        // A Ctrl-C reaches Git too, and then it is why the command failed.
        interrupts.check()?;
        return Ok(None);
    }
    Ok(Some(py_strip(&done.stdout).to_owned()))
}

/// Runs a reading of [`crate::gitrepo`] unless a Ctrl-C is pending. `Err` inside is Git's refusal.
fn git_read<T>(
    interrupts: &Interrupts,
    read: impl FnOnce() -> Result<T, GitRepoError>,
) -> Result<Result<T, ControllerError>> {
    interrupts.check()?;
    match read() {
        Ok(found) => Ok(Ok(found)),
        Err(GitRepoError::Refused(error)) => {
            interrupts.check()?;
            Ok(Err(error))
        }
        Err(GitRepoError::Raised(error)) => Err(JobError::from(raised(error))),
    }
}

/// `value.get(key)`, `None` when the key is absent.
pub(crate) fn get<'a>(value: &'a Value, key: &str) -> Result<&'a Value> {
    match value {
        Value::Dict(_) => Ok(value.get(key).unwrap_or(&Value::None)),
        other => {
            let message = format!("'{}' object has no attribute 'get'", other.type_name());
            Err(python_error("AttributeError", message))
        }
    }
}

/// `str(value)`.
fn text(value: &Value) -> Result<String> {
    value.py_str().map_err(JobError::Raised)
}

/// `str(block.get(key))`.
pub(crate) fn text_of(block: &Value, key: &str) -> Result<String> {
    text(block.get(key).unwrap_or(&Value::None))
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn strings<'a>(values: impl IntoIterator<Item = &'a str>) -> Value {
    Value::List(values.into_iter().map(string).collect())
}

fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(runtime::evidence(items))
}

/// A refusal as a job record holds it.
fn error_dict(error: &ControllerError) -> Value {
    dict(vec![
        ("code", string(error.kind.code())),
        ("message", string(&error.message)),
        ("evidence", Value::Dict(error.evidence.clone())),
    ])
}

fn python_error(class: &'static str, message: impl Into<String>) -> JobError {
    JobError::Raised(WorkflowError::builtin(class, message.into()))
}
