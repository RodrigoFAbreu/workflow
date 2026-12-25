//! Port of `controller/milestone_branch.py`: the binding of a milestone to its branch and its pull
//! request.
//!
//! One short-lived branch per milestone, bound by a durable record under the runtime root:
//!
//! - `repositories/<repo_key>/milestones/<work_item_id>.json` is the record. `repo_key` is the
//!   SHA-256 of the Git common directory, so every worktree of a repository shares it;
//! - `.../milestones/<work_item_id>/events.jsonl` is the append-only log of every binding of that id;
//! - `.../milestones/<work_item_id>.abandoned-<n>.json` are retired `ABANDONED` records.
//!
//! This file holds the states, the gates, the records and the reads of Git and the Workflow state;
//! `preflight` finds the binding that governs a step and goes through the states of its branch;
//! `trunk` is a step on the trunk; `bind` makes the branch and completes an interrupted bind;
//! `adopt` takes a branch without a record, and has the operator's `milestone-binding`; `branch`
//! the checks and pushes of the bound branch; `pull_request` the pull request until it is ready;
//! `merge` the merge and what it left on the trunk; `close_out` the release wait and the return to
//! the trunk; `wait` the bounded wait of `run`; `views` the probe and what `inspect` and `status`
//! show; `predict` what `explain` tells.
//!
//! Every write of a record is checked against [`transitions`]. An action on the remote or on GitHub
//! that must not be repeated is recorded as an intent first. Nothing here deletes a ref or forces
//! anything.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    is_not_found, path_text, py_is_dir, py_join, py_realpath, read_bytes, scandir_names,
};
use workflow_core::pyfmt::py_strip;

use crate::errors::{ControllerError, ErrorKind};
use crate::forge::{self, Forge};
use crate::gitrepo::{self, GitRepoError, HeadState, Runner};
use crate::repo_policy::{self, RepositoryPolicy, MERGE_METHOD_MERGE};
use crate::runtime;
use crate::value::{loads_bytes, Value};

mod adopt;
mod bind;
mod branch;
mod close_out;
mod merge;
mod predict;
mod preflight;
mod pull_request;
mod trunk;
mod views;
mod wait;

pub use adopt::*;
pub use branch::*;
pub use close_out::*;
pub use merge::*;
pub use predict::*;
pub use preflight::*;
pub use pull_request::*;
pub use views::*;
pub use wait::*;

use bind::*;
use trunk::*;

/// What a function of this module raises: a `BranchBindingError`, a refusal of the policy, Git or
/// GitHub boundary, or another Python exception that the module lets through.
pub use crate::gitrepo::GitRepoError as BranchError;

type Res<T> = Result<T, BranchError>;

pub const SCHEMA_VERSION: i64 = 1;
pub const STATE_REL_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

// ---------------------------------------------------------------------------
// States, their classes, and the transition table.
// ---------------------------------------------------------------------------

pub const BRANCH_PLANNED: &str = "BRANCH_PLANNED";
pub const BRANCH_BOUND: &str = "BRANCH_BOUND";
pub const PR_PLANNED: &str = "PR_PLANNED";
pub const PR_OPEN: &str = "PR_OPEN";
pub const READY: &str = "READY";
pub const MERGED: &str = "MERGED";
pub const MERGED_SQUASHED: &str = "MERGED_SQUASHED";
pub const CLOSED: &str = "CLOSED";
pub const MERGED_REWRITTEN: &str = "MERGED_REWRITTEN";
pub const MERGED_BEFORE_ACCEPTANCE: &str = "MERGED_BEFORE_ACCEPTANCE";
pub const PR_CLOSED_UNMERGED: &str = "PR_CLOSED_UNMERGED";
pub const ABANDONED: &str = "ABANDONED";

pub const STATES: &[&str] = &[
    BRANCH_PLANNED,
    BRANCH_BOUND,
    PR_PLANNED,
    PR_OPEN,
    READY,
    MERGED,
    MERGED_SQUASHED,
    CLOSED,
    MERGED_REWRITTEN,
    MERGED_BEFORE_ACCEPTANCE,
    PR_CLOSED_UNMERGED,
    ABANDONED,
];

/// The Controller drives these.
pub const NON_TERMINAL_STATES: &[&str] = &[
    BRANCH_PLANNED,
    BRANCH_BOUND,
    PR_PLANNED,
    PR_OPEN,
    READY,
    MERGED,
    MERGED_SQUASHED,
];
/// These block until an exit moves the record out.
pub const REFUSAL_STATES: &[&str] = &[MERGED_BEFORE_ACCEPTANCE, PR_CLOSED_UNMERGED];
/// These never block.
pub const TERMINAL_STATES: &[&str] = &[CLOSED, MERGED_REWRITTEN, ABANDONED];

/// What the handling of a merged pull request can write; `MERGED_SQUASHED` only under the `squash`
/// merge method.
pub const MERGED_PR_HANDLING: &[&str] = &[
    MERGED,
    MERGED_SQUASHED,
    MERGED_REWRITTEN,
    MERGED_BEFORE_ACCEPTANCE,
];
/// The merged states that close-out runs from.
pub const CLOSE_OUT_STATES: &[&str] = &[MERGED, MERGED_SQUASHED];

/// The transition table: each state (`None`: no record) with the states a write may take it to. A
/// rewrite in the same state is no transition and always allowed.
const TRANSITIONS: &[(Option<&str>, &[&str])] = &[
    (None, &[BRANCH_PLANNED, BRANCH_BOUND]),
    (Some(BRANCH_PLANNED), &[BRANCH_BOUND, ABANDONED]),
    (
        Some(BRANCH_BOUND),
        &[PR_PLANNED, MERGED, MERGED_BEFORE_ACCEPTANCE, ABANDONED],
    ),
    (
        Some(PR_PLANNED),
        &[
            BRANCH_BOUND,
            PR_OPEN,
            PR_CLOSED_UNMERGED,
            MERGED,
            MERGED_SQUASHED,
            MERGED_REWRITTEN,
            MERGED_BEFORE_ACCEPTANCE,
        ],
    ),
    (
        Some(PR_OPEN),
        &[
            READY,
            PR_CLOSED_UNMERGED,
            MERGED,
            MERGED_SQUASHED,
            MERGED_REWRITTEN,
            MERGED_BEFORE_ACCEPTANCE,
        ],
    ),
    (
        Some(READY),
        &[
            PR_CLOSED_UNMERGED,
            MERGED,
            MERGED_SQUASHED,
            MERGED_REWRITTEN,
            MERGED_BEFORE_ACCEPTANCE,
        ],
    ),
    (
        Some(PR_CLOSED_UNMERGED),
        &[
            PR_OPEN,
            MERGED,
            MERGED_SQUASHED,
            MERGED_REWRITTEN,
            MERGED_BEFORE_ACCEPTANCE,
            BRANCH_BOUND,
            ABANDONED,
        ],
    ),
    (Some(MERGED_BEFORE_ACCEPTANCE), &[BRANCH_BOUND, ABANDONED]),
    (Some(MERGED), &[CLOSED]),
    (Some(MERGED_SQUASHED), &[CLOSED]),
];

/// Every `(from, to)` that a record write may make.
pub fn transitions() -> impl Iterator<Item = (Option<&'static str>, &'static str)> {
    TRANSITIONS
        .iter()
        .flat_map(|(from, targets)| targets.iter().map(|to| (*from, *to)))
}

/// The phases of the plan stage, from which a branch is bound. `AMENDING_PLAN` always has an
/// approved plan and is not one.
pub const PLAN_STAGE_PHASES: &[&str] = &[
    "PLANNING",
    "SELF_REVIEWING_PLAN",
    "AWAITING_EXTERNAL_PLAN_REVIEW",
    "AWAITING_LOCAL_PLAN_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
    "REVISING_PLAN",
    "AWAITING_PLAN_APPROVAL",
];
/// The Workflow's terminal phase.
pub const MILESTONE_COMPLETE: &str = "MILESTONE_COMPLETE";

pub const TRAILER_WORK_ITEM: &str = "Workflow-Work-Item";
pub const TRAILER_PLAN_APPROVAL: &str = "Workflow-Plan-Approval";

// ---------------------------------------------------------------------------
// Gates.
// ---------------------------------------------------------------------------

// The codes; `decision::BRANCH_GATE_TEXTS` has the text of each.
pub const GATE_SWITCH_TO_TRUNK: &str = "switch_to_trunk";
pub const GATE_BOUND_ITEM_MISSING: &str = "bound_item_missing";
pub const GATE_PR_CLOSED_UNMERGED: &str = "pr_closed_unmerged";
pub const GATE_MERGED_BEFORE_ACCEPTANCE: &str = "merged_before_acceptance";
pub const GATE_FAST_FORWARD_TRUNK: &str = "fast_forward_trunk";
pub const GATE_POST_ACCEPTANCE_COMMITS: &str = "post_acceptance_commits";
pub const GATE_INTEGRATION_REQUIRED: &str = "integration_required";
pub const GATE_CHECKS_PENDING: &str = "checks_pending";
pub const GATE_CHECKS_FAILING: &str = "checks_failing";
pub const GATE_CHECKS_CANCELLED: &str = "checks_cancelled";
pub const GATE_PR_HEAD_NOT_ACCEPTED: &str = "pr_head_not_accepted";
pub const GATE_MERGE_PULL_REQUEST: &str = "merge_pull_request";
pub const GATE_MERGE_METHOD_REWROTE_HISTORY: &str = "merge_method_rewrote_history";
pub const GATE_UNMERGED_COMMITS: &str = "unmerged_commits";
pub const GATE_DIRTY_TREE: &str = "dirty_tree";
pub const GATE_PR_TITLE_INVALID: &str = "pr_title_invalid";
pub const GATE_RELEASE_NOTES_INVALID: &str = "release_notes_invalid";
pub const GATE_MERGE_PENDING: &str = "merge_pending";
pub const GATE_MERGE_HELD: &str = "merge_held";
pub const GATE_RELEASE_PENDING: &str = "release_pending";
pub const GATE_RELEASE_FAILED: &str = "release_failed";

/// Needs a person to repair something.
pub const GATE_BLOCKER: &str = "blocker";
/// Needs a person's decision.
pub const GATE_USER: &str = "user_gate";
/// The normal end of a step that has to wait.
pub const GATE_WAIT: &str = "wait";

pub const BLOCKER_GATES: &[&str] = &[
    GATE_CHECKS_FAILING,
    GATE_CHECKS_CANCELLED,
    GATE_RELEASE_FAILED,
    GATE_MERGE_METHOD_REWROTE_HISTORY,
    GATE_PR_CLOSED_UNMERGED,
    GATE_MERGED_BEFORE_ACCEPTANCE,
    GATE_POST_ACCEPTANCE_COMMITS,
    GATE_UNMERGED_COMMITS,
    GATE_INTEGRATION_REQUIRED,
    GATE_PR_TITLE_INVALID,
    GATE_RELEASE_NOTES_INVALID,
    GATE_DIRTY_TREE,
    GATE_BOUND_ITEM_MISSING,
    GATE_SWITCH_TO_TRUNK,
    GATE_FAST_FORWARD_TRUNK,
];
pub const USER_GATES: &[&str] = &[GATE_MERGE_PULL_REQUEST, GATE_MERGE_HELD];
pub const WAIT_GATES: &[&str] = &[
    GATE_CHECKS_PENDING,
    GATE_MERGE_PENDING,
    GATE_RELEASE_PENDING,
    GATE_PR_HEAD_NOT_ACCEPTED,
];

/// Every gate code.
pub fn gate_codes() -> impl Iterator<Item = &'static str> {
    [BLOCKER_GATES, USER_GATES, WAIT_GATES]
        .into_iter()
        .flatten()
        .copied()
}

/// The time of the latest `release_failed` event.
pub const OCCURRENCE_RELEASE_EVENT: &str = "release_event";
/// The stored `gate.streak`.
pub const OCCURRENCE_STREAK: &str = "streak";
/// The pull request's head, the time of the latest event and the streak.
pub const OCCURRENCE_HEAD: &str = "head";

/// What tells two notifications of the gate `code` apart; `None` for an unknown code.
pub fn gate_occurrence(code: &str) -> Option<&'static str> {
    match code {
        GATE_RELEASE_FAILED => Some(OCCURRENCE_RELEASE_EVENT),
        GATE_CHECKS_FAILING | GATE_CHECKS_CANCELLED => Some(OCCURRENCE_STREAK),
        _ => gate_codes()
            .any(|known| known == code)
            .then_some(OCCURRENCE_HEAD),
    }
}

/// The class of `gate` for the notifications; `None` for an unknown code. A code of
/// [`WAIT_GATES`] whose gate cannot be waited for (a conflict) needs a person, so it is a blocker.
pub fn classify(gate: &Gate) -> Option<&'static str> {
    if BLOCKER_GATES.contains(&gate.code) {
        Some(GATE_BLOCKER)
    } else if USER_GATES.contains(&gate.code) {
        Some(GATE_USER)
    } else if WAIT_GATES.contains(&gate.code) {
        Some(if gate.waitable {
            GATE_WAIT
        } else {
            GATE_BLOCKER
        })
    } else {
        None
    }
}

// The dispositions of `milestone-binding`.
pub const NEW_PR: &str = "new-pr";
pub const ABANDON: &str = "abandon";
pub const DISPOSITIONS: &[&str] = &[NEW_PR, ABANDON];

// ---------------------------------------------------------------------------
// Context and outcomes.
// ---------------------------------------------------------------------------

/// Makes the [`Forge`] of a repository from its `OWNER/NAME`.
pub type ForgeFactory<'a> = dyn Fn(&str) -> Box<dyn Forge + 'a> + 'a;

/// Where a preflight runs.
pub struct Context<'a> {
    /// The top level of the target worktree.
    pub repo_root: PathBuf,
    /// The Controller's runtime root.
    pub runtime_root: PathBuf,
    /// `None` runs the real `git`. The reads of a committed policy always do.
    pub runner: Option<Box<Runner<'a>>>,
    /// `None` uses the adapter registered for `forge_kind`.
    pub forge_factory: Option<Box<ForgeFactory<'a>>>,
    /// The time, as [`utc_now`] writes it.
    pub clock: Box<dyn Fn() -> String + 'a>,
    /// Receives the name of every event written through this context, in order.
    pub events: Option<&'a RefCell<Vec<String>>>,
    /// The setting `merge.auto`: whether the Controller may merge where the policy opted in.
    pub auto_merge: bool,
    /// The bounded wait of `run`; 0 does not wait.
    pub wait_seconds: u64,
    pub poll_seconds: u64,
    pub forge_kind: String,
    /// Sleeps for some seconds.
    pub sleep: Box<dyn Fn(f64) + 'a>,
}

impl<'a> Context<'a> {
    /// A context with the real programs and clock, and the built-in settings.
    pub fn new(repo_root: impl Into<PathBuf>, runtime_root: impl Into<PathBuf>) -> Self {
        Context {
            repo_root: repo_root.into(),
            runtime_root: runtime_root.into(),
            runner: None,
            forge_factory: None,
            clock: Box::new(utc_now),
            events: None,
            auto_merge: true,
            wait_seconds: 0,
            poll_seconds: 30,
            forge_kind: "github".to_owned(),
            sleep: Box::new(|seconds| std::thread::sleep(Duration::from_secs_f64(seconds))),
        }
    }

    pub fn forge(&self, repository: &str) -> Res<Box<dyn Forge + 'a>> {
        if let Some(factory) = &self.forge_factory {
            return Ok(factory(repository));
        }
        let adapter = forge::adapter_for(&self.forge_kind)?;
        let vet_root = Some(self.repo_root.clone());
        Ok((adapter.implementation)(repository, None, vet_root))
    }

    /// The forge of the repository that `record` is bound in.
    fn forge_of(&self, record: &Value) -> Res<Box<dyn Forge + 'a>> {
        self.forge(text(item(record, "repository")?, "forge_repository")?)
    }

    fn git(&self) -> Option<&Runner<'a>> {
        self.runner.as_deref()
    }
}

/// The step proceeds.
#[derive(Clone, Debug, PartialEq)]
pub struct Proceed {
    /// Replaces the step's own choice of the work item, after the acceptance only.
    pub work_item_override: Option<String>,
    /// The governing record.
    pub binding: Option<Value>,
    /// What this preflight did.
    pub action: &'static str,
    /// The trunk's tip, when a trunk start proved it equal to the remote's.
    pub base: Option<String>,
    /// Ends the step: a close-out whose release wait ran.
    pub stop: bool,
}

impl Default for Proceed {
    fn default() -> Self {
        Proceed {
            work_item_override: None,
            binding: None,
            action: "none",
            base: None,
            stop: false,
        }
    }
}

/// The step stops for a person.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gate {
    pub code: &'static str,
    pub work_item_id: Option<String>,
    pub branch: Option<String>,
    pub message: String,
    /// The actions that clear the gate, in the order of the message.
    pub exits: Vec<String>,
    /// The policy's merge method, for the wording of the gate.
    pub merge_method: &'static str,
    /// Whether the bounded wait of `run` may look at this gate again.
    pub waitable: bool,
}

/// What a step on a record gives: the record to go on with, or a gate.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Record(Value),
    Gate(Gate),
}

/// A gate for the binding `record`, with the defaults of the Python class.
fn gate(code: &'static str, record: &Value, message: String, exits: Vec<String>) -> Res<Gate> {
    Ok(Gate {
        code,
        work_item_id: Some(text(record, "work_item_id")?.to_owned()),
        branch: Some(text(record, "branch")?.to_owned()),
        message,
        exits,
        merge_method: MERGE_METHOD_MERGE,
        waitable: false,
    })
}

// ---------------------------------------------------------------------------
// Refusals and fields.
// ---------------------------------------------------------------------------

type Evidence<'a> = Vec<(&'a str, Value)>;

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

fn number(value: &PyInt) -> Value {
    Value::Int(digits(value))
}

/// `str(n)`.
fn digits(n: &PyInt) -> String {
    format!("{}{}", if n.neg { "-" } else { "" }, n.digits)
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Dict(items.map(|(key, value)| (key.to_owned(), value)).into())
}

/// `dict(record, **fields)`: a known key keeps its place.
fn with<'a>(record: &Value, fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let mut items = match record {
        Value::Dict(items) => items.clone(),
        _ => Vec::new(),
    };
    for (key, value) in fields {
        match items.iter_mut().find(|(known, _)| known == key) {
            Some((_, old)) => *old = value,
            None => items.push((key.to_owned(), value)),
        }
    }
    Value::Dict(items)
}

/// `text`, and the exits after it.
fn refuse(
    message: impl Into<String>,
    work_item_id: Value,
    branch: Value,
    exits: Vec<String>,
    extra: Evidence,
) -> BranchError {
    let mut message = message.into();
    if !exits.is_empty() {
        message = format!("{message} Exit: {}.", exits.join("; or "));
    }
    let exits = Value::List(exits.into_iter().map(string).collect());
    let mut evidence = vec![
        ("work_item_id", work_item_id),
        ("branch", branch),
        ("exits", exits),
    ];
    evidence.extend(extra);
    ControllerError::new(ErrorKind::BranchBindingError, message)
        .with_evidence(runtime::evidence(evidence))
        .into()
}

/// A refusal that names no work item.
fn refuse_plain(message: impl Into<String>, extra: Evidence) -> BranchError {
    refuse(message, Value::None, Value::None, Vec::new(), extra)
}

/// A refusal about the binding `record`.
fn refuse_for(
    record: &Value,
    message: impl Into<String>,
    exits: Vec<String>,
    extra: Evidence,
) -> BranchError {
    let field = |key| record.get(key).cloned().unwrap_or(Value::None);
    refuse(
        message,
        field("work_item_id"),
        field("branch"),
        exits,
        extra,
    )
}

fn raised(class: &'static str, message: impl Into<String>) -> BranchError {
    WorkflowError::builtin(class, message).into()
}

/// `value[key]`.
fn item<'v>(value: &'v Value, key: &str) -> Res<&'v Value> {
    match value {
        Value::Dict(_) => value
            .get(key)
            .ok_or_else(|| raised("KeyError", format!("'{key}'"))),
        other => Err(raised(
            "TypeError",
            format!("'{}' object is not subscriptable", other.type_name()),
        )),
    }
}

/// `value[key]`, which the Controller wrote as a text.
fn text<'v>(value: &'v Value, key: &str) -> Res<&'v str> {
    match item(value, key)? {
        Value::Str(text) => Ok(text),
        other => Err(raised(
            "TypeError",
            format!("{key} must be str, not {}", other.type_name()),
        )),
    }
}

/// `(record.get(outer) or {}).get(key)`, with `None` for an absent value.
fn nested<'v>(record: &'v Value, outer: &str, key: &str) -> Option<&'v Value> {
    let found = record.get(outer)?.get(key)?;
    (!matches!(found, Value::None)).then_some(found)
}

/// [`nested`], when it is a text that is not empty.
fn nested_text<'v>(record: &'v Value, outer: &str, key: &str) -> Option<&'v str> {
    match nested(record, outer, key)? {
        Value::Str(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// `str(value)`; an absent value is `None`.
fn shown(value: Option<&Value>) -> Res<String> {
    Ok(match value {
        None => "None".to_owned(),
        Some(Value::Str(text)) => text.clone(),
        Some(other) => other.py_repr()?,
    })
}

/// `bool(value)`; an absent value is `None`.
fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(Value::truthy)
}

fn or_none(value: Option<&str>) -> &str {
    value.unwrap_or("None")
}

/// `int(value)` of a number that the Controller wrote.
fn int(value: &Value) -> Res<PyInt> {
    match value {
        Value::Int(text) => Ok(PyInt {
            neg: text.starts_with('-'),
            digits: text.trim_start_matches('-').to_owned(),
        }),
        other => Err(raised(
            "TypeError",
            format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                other.type_name()
            ),
        )),
    }
}

/// The order of two integers.
fn compare(a: &PyInt, b: &PyInt) -> Ordering {
    let size = |n: &PyInt| (n.digits.len(), n.digits.clone());
    match (a.neg, b.neg) {
        (false, false) => size(a).cmp(&size(b)),
        (true, true) => size(b).cmp(&size(a)),
        (a, b) => b.cmp(&a),
    }
}

/// The items of `record.get(key) or []`.
fn list<'v>(record: &'v Value, key: &str) -> &'v [Value] {
    match record.get(key) {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

/// The commit at `HEAD` as an argument of Git. Without one Python fails to start Git.
fn tip(head: &HeadState) -> Res<&str> {
    head.commit.as_deref().ok_or_else(|| {
        raised(
            "TypeError",
            "expected str, bytes or os.PathLike object, not NoneType",
        )
    })
}

// ---------------------------------------------------------------------------
// Durable records.
// ---------------------------------------------------------------------------

/// `%Y-%m-%dT%H:%M:%SZ` of now.
pub fn utc_now() -> String {
    SystemClock.utc_now_stamp()
}

/// The SHA-256 of the canonical Git common directory.
pub fn repo_key(common_dir: &Path) -> Res<String> {
    let resolved = py_realpath(common_dir)?;
    let text = resolved.to_str().ok_or_else(|| {
        let message = "'utf-8' codec can't encode the path: surrogates not allowed";
        raised("UnicodeEncodeError", message)
    })?;
    Ok(sha256_hex(text.as_bytes()))
}

pub fn milestones_rel(key: &str) -> PathBuf {
    ["repositories", key, "milestones"].iter().collect()
}

pub fn record_rel(key: &str, work_item_id: &str) -> PathBuf {
    milestones_rel(key).join(format!("{work_item_id}.json"))
}

pub fn events_rel(key: &str, work_item_id: &str) -> PathBuf {
    milestones_rel(key).join(work_item_id).join("events.jsonl")
}

fn load_record(path: &Path) -> Res<Option<Value>> {
    let place = || vec![("path", string(path_text(path)))];
    let record = match runtime::read_json(path) {
        Ok(record) => record,
        Err(error) if error.is_a("OSError") || error.is_a("ValueError") => {
            let message = format!(
                "the binding record {} cannot be read: {error}",
                path_text(path)
            );
            return Err(refuse_plain(message, place()));
        }
        Err(error) => return Err(error.into()),
    };
    // A file that holds `null` reads as no record.
    let Some(record) = record.filter(|record| !matches!(record, Value::None)) else {
        return Ok(None);
    };
    let is_text = |key| matches!(record.get(key), Some(Value::Str(_)));
    let known_state =
        matches!(record.get("state"), Some(Value::Str(state)) if STATES.contains(&state.as_str()));
    if record.get("schema_version") != Some(&Value::int(SCHEMA_VERSION))
        || !known_state
        || !["work_item_id", "branch", "trunk"].into_iter().all(is_text)
    {
        let message = format!("the binding record {} is malformed", path_text(path));
        return Err(refuse_plain(message, place()));
    }
    Ok(Some(record))
}

/// The live binding record of `work_item_id`.
pub fn read_record(runtime_root: &Path, key: &str, work_item_id: &str) -> Res<Option<Value>> {
    let record = load_record(&py_join(runtime_root, &record_rel(key, work_item_id)))?;
    if let Some(record) = &record {
        let named = text(record, "work_item_id")?;
        if named != work_item_id {
            return Err(refuse(
                format!("the binding record for {work_item_id} names {named}"),
                string(work_item_id),
                Value::None,
                Vec::new(),
                Vec::new(),
            ));
        }
    }
    Ok(record)
}

/// The names in the directory of the records, sorted. Python's `glob` passes over a directory that
/// it cannot list.
fn record_names(runtime_root: &Path, key: &str) -> Vec<String> {
    let directory = py_join(runtime_root, &milestones_rel(key));
    if !py_is_dir(&directory) {
        return Vec::new();
    }
    let names = scandir_names(&directory).unwrap_or_default();
    let mut names: Vec<String> = names
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .collect();
    names.sort();
    names
}

/// `(work item, record)` of every live binding record of the repository, in the order of the file
/// names. A retired record is never live.
pub fn live_records(runtime_root: &Path, key: &str) -> Res<Vec<(String, Value)>> {
    let mut records = Vec::new();
    for name in record_names(runtime_root, key) {
        let id = name.strip_suffix(".json");
        let Some(id) = id.filter(|id| repo_policy::is_work_item_id(id)) else {
            continue;
        };
        // A file that holds `null` counts as a record, as in Python.
        let record = read_record(runtime_root, key, id)?;
        records.push((id.to_owned(), record.unwrap_or(Value::None)));
    }
    Ok(records)
}

/// `(n, record)` of every retired record of `work_item_id`, by `n`.
pub fn abandoned_records(
    runtime_root: &Path,
    key: &str,
    work_item_id: &str,
) -> Res<Vec<(PyInt, Option<Value>)>> {
    let directory = py_join(runtime_root, &milestones_rel(key));
    let mut found = Vec::new();
    for name in record_names(runtime_root, key) {
        let n = name
            .strip_prefix(work_item_id)
            .and_then(|rest| rest.strip_prefix(".abandoned-")?.strip_suffix(".json"))
            .filter(|n| !n.starts_with('0') && !n.is_empty())
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()));
        if let Some(n) = n.filter(|_| repo_policy::is_work_item_id(work_item_id)) {
            let n = PyInt {
                neg: false,
                digits: n.to_owned(),
            };
            found.push((n, load_record(&directory.join(&name))?));
        }
    }
    found.sort_by(|(a, _), (b, _)| compare(a, b));
    Ok(found)
}

/// Writes `record`, checked against [`transitions`] from the state on disk, which is read now.
/// Without a record on disk it is created, never replaced. Anything else refuses and writes
/// nothing. Returns the written record.
pub fn write_record(runtime_root: &Path, key: &str, record: &Value, now: &str) -> Res<Value> {
    let id = record.get("work_item_id").cloned().unwrap_or(Value::None);
    let target = record.get("state").unwrap_or(&Value::None);
    let (work_item_id, to) = match (&id, target) {
        (Value::Str(id), Value::Str(to)) if STATES.contains(&to.as_str()) => (id.as_str(), to),
        _ => {
            let message = format!(
                "refusing to write a binding record in state {}",
                target.py_repr()?
            );
            return Err(refuse(message, id, Value::None, Vec::new(), Vec::new()));
        }
    };
    let current = read_record(runtime_root, key, work_item_id)?;
    let from = match &current {
        None => None,
        Some(current) => Some(text(current, "state")?),
    };
    if from != Some(to) && !transitions().any(|allowed| allowed == (from, to.as_str())) {
        let message = format!(
            "refusing the binding transition {} -> {to} for {work_item_id}: it is not in the \
             transition table",
            from.unwrap_or("(no record)")
        );
        let states = vec![("from_state", optional(from)), ("to_state", string(to))];
        return Err(refuse_for(record, message, Vec::new(), states));
    }
    let written = with(record, [("updated_at", string(now))]);
    let rel = record_rel(key, work_item_id);
    if current.is_some() {
        runtime::write_json(runtime_root, rel, &written)?;
    } else if let Err(error) = runtime::create_json(runtime_root, rel, &written) {
        if !error.is_a("FileExistsError") {
            return Err(error.into());
        }
        let message = format!("the binding record for {work_item_id} was created concurrently");
        return Err(refuse(
            message,
            string(work_item_id),
            Value::None,
            Vec::new(),
            Vec::new(),
        ));
    }
    Ok(written)
}

/// Renames the live `ABANDONED` record aside, to the next free `<work_item_id>.abandoned-<n>.json`.
/// An earlier rename that was interrupted, so that both names hold the same bytes, is completed.
pub fn retire_abandoned(runtime_root: &Path, key: &str, work_item_id: &str) -> Res<()> {
    let rel = record_rel(key, work_item_id);
    let live = py_join(runtime_root, &rel);
    let Some(record) = read_record(runtime_root, key, work_item_id)? else {
        return Ok(());
    };
    let state = text(&record, "state")?;
    if state != ABANDONED {
        return Err(refuse(
            format!("refusing to retire the {state} binding of {work_item_id}"),
            string(work_item_id),
            Value::None,
            Vec::new(),
            Vec::new(),
        ));
    }
    let retired = |n: &PyInt| format!("{work_item_id}.abandoned-{}.json", n.digits);
    let read = |path: &Path| read_bytes(path).map_err(|error| error.exception(path));
    let data = read(&live)?;
    let taken = abandoned_records(runtime_root, key, work_item_id)?;
    for (n, _) in &taken {
        if read(&live.with_file_name(retired(n)))? == data {
            return Ok(runtime::remove_file(runtime_root, rel)?);
        }
    }
    let next = taken
        .last()
        .map_or_else(|| PyInt::from_u64(1), |(n, _)| n.plus_one());
    let target = milestones_rel(key).join(retired(&next));
    runtime::rename_exclusive(runtime_root, rel, target)?;
    Ok(())
}

/// Appends an event of the binding `record`.
fn event(ctx: &Context, key: &str, record: &Value, name: &str, details: Evidence) -> Res<()> {
    let line = with(
        &dict([
            ("at", string((ctx.clock)())),
            ("event", string(name)),
            (
                "binding_generation",
                item(record, "binding_generation")?.clone(),
            ),
            ("state", item(record, "state")?.clone()),
        ]),
        details,
    );
    let rel = events_rel(key, text(record, "work_item_id")?);
    runtime::append_jsonl(&ctx.runtime_root, rel, &line)?;
    if let Some(events) = ctx.events {
        events.borrow_mut().push(name.to_owned());
    }
    Ok(())
}

/// Writes a record and no event.
fn rewrite(ctx: &Context, key: &str, record: &Value) -> Res<Value> {
    write_record(&ctx.runtime_root, key, record, &(ctx.clock)())
}

/// Writes a record, then the event that says why.
fn write(ctx: &Context, key: &str, record: &Value, name: &str, details: Evidence) -> Res<Value> {
    let written = rewrite(ctx, key, record)?;
    event(ctx, key, &written, name, details)?;
    Ok(written)
}

/// The policy that the binding recorded at its branch point. A snapshot whose bytes do not match
/// the recorded SHA-256, or that no longer parses, refuses.
pub fn binding_policy(record: &Value) -> Res<RepositoryPolicy> {
    let snapshot = record.get("policy").unwrap_or(&Value::None);
    match (snapshot.get("raw"), snapshot.get("sha256")) {
        (Some(Value::Str(raw)), Some(Value::Str(sha256)))
            if sha256_hex(raw.as_bytes()) == *sha256 =>
        {
            repo_policy::parse_policy(raw.as_bytes())
        }
        _ => {
            let id = item(record, "work_item_id")?;
            Err(refuse(
                format!(
                    "the policy snapshot of the {} binding is damaged",
                    shown(Some(id))?
                ),
                id.clone(),
                Value::None,
                Vec::new(),
                Vec::new(),
            ))
        }
    }
}

/// Whether the binding's policy opted in to auto-merge, whatever the setting `merge.auto` is.
pub fn release_wait_applies(record: &Value) -> Res<bool> {
    Ok(binding_policy(record)?.milestone_branches.auto_merge)
}

/// Whether the Controller merges this binding's pull request itself.
pub fn auto_merge_applies(record: &Value, ctx: &Context) -> Res<bool> {
    Ok(ctx.auto_merge && release_wait_applies(record)?)
}

/// The `policy` field of a new record.
pub fn policy_snapshot(policy: &RepositoryPolicy) -> Value {
    dict([
        ("sha256", string(&policy.sha256)),
        ("raw", string(String::from_utf8_lossy(&policy.raw))),
        ("snapshot", policy.data.clone()),
    ])
}

// ---------------------------------------------------------------------------
// Reads of Git and of the Workflow state.
// ---------------------------------------------------------------------------

/// The work items of a Workflow state, which must be objects.
fn work_items(state: &Value, place: &str) -> Res<Value> {
    let empty = Value::Dict(Vec::new());
    let items = state.get("work_items").unwrap_or(&empty);
    match items {
        Value::Dict(all) if all.iter().all(|(_, v)| matches!(v, Value::Dict(_))) => {
            Ok(items.clone())
        }
        _ => Err(refuse_plain(
            format!("{place} has no readable work_items mapping"),
            Vec::new(),
        )),
    }
}

fn parse_state(raw: &[u8], place: &str) -> Res<Value> {
    let state = match loads_bytes(raw).map_err(|error| runtime::loads_exception(&error)) {
        Ok(state) => state,
        Err(error) if error.is_a("ValueError") => {
            let message = format!("{place} is not readable JSON: {}", error.message());
            return Err(refuse_plain(message, Vec::new()));
        }
        Err(error) => return Err(error.into()),
    };
    if !matches!(state, Value::Dict(_)) {
        let message = format!("{place} is not a JSON object");
        return Err(refuse_plain(message, Vec::new()));
    }
    work_items(&state, place)?;
    Ok(state)
}

/// The `WORKFLOW_STATE.json` of the working tree; an absent file is an empty state.
pub fn worktree_state(ctx: &Context) -> Res<Value> {
    let path = py_join(&ctx.repo_root, Path::new(STATE_REL_PATH));
    match read_bytes(&path) {
        Ok(raw) => parse_state(&raw, &format!("the working tree's {STATE_REL_PATH}")),
        Err(error) if is_not_found(&error.err) => Ok(Value::Dict(Vec::new())),
        Err(error) => {
            let error = error.exception(&path);
            let message = format!("cannot read {}: {}", path_text(&path), error.message());
            Err(refuse_plain(message, Vec::new()))
        }
    }
}

/// The `WORKFLOW_STATE.json` committed at `rev`; an absent file is an empty state.
pub fn committed_state(ctx: &Context, rev: &str) -> Res<Value> {
    match gitrepo::show(&ctx.repo_root, rev, STATE_REL_PATH, ctx.git())? {
        None => Ok(Value::Dict(Vec::new())),
        Some(raw) => parse_state(&raw, &format!("{STATE_REL_PATH} at {rev}")),
    }
}

/// The phase of a work item, when the state has one.
fn phase<'v>(state: &'v Value, work_item_id: &str) -> Option<&'v Value> {
    let phase = state.get("work_items")?.get(work_item_id)?.get("phase")?;
    (!matches!(phase, Value::None)).then_some(phase)
}

fn is_complete(state: &Value, work_item_id: &str) -> bool {
    matches!(phase(state, work_item_id), Some(Value::Str(phase)) if phase == MILESTONE_COMPLETE)
}

fn non_terminal(state: &Value, work_item_id: &str) -> bool {
    phase(state, work_item_id).is_some() && !is_complete(state, work_item_id)
}

/// What a search for the acceptance commit of a work item found.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AcceptanceSearch {
    pub commit: Option<String>,
    /// The commit that completes the work item without the trailer, when the path has that instead.
    pub untrailered: Option<String>,
}

/// The first commit on the first-parent path `start..end` that takes `work_item_id` to
/// `MILESTONE_COMPLETE` in the committed state, and carries the `Workflow-Work-Item` trailer.
pub fn find_acceptance_commit(
    ctx: &Context,
    work_item_id: &str,
    start: &str,
    end: &str,
) -> Res<AcceptanceSearch> {
    let complete =
        |rev: &str| Ok::<_, BranchError>(is_complete(&committed_state(ctx, rev)?, work_item_id));
    if !complete(end)? {
        return Ok(AcceptanceSearch::default());
    }
    let mut previous = complete(start)?;
    for commit in gitrepo::first_parent_log(&ctx.repo_root, start, end, ctx.git())? {
        let now = complete(&commit)?;
        if now && !previous {
            let trailers = gitrepo::commit_trailers(&ctx.repo_root, &commit, ctx.git())?;
            return Ok(if names_item(&trailers, work_item_id) {
                AcceptanceSearch {
                    commit: Some(commit),
                    untrailered: None,
                }
            } else {
                AcceptanceSearch {
                    commit: None,
                    untrailered: Some(commit),
                }
            });
        }
        previous = now;
    }
    Ok(AcceptanceSearch::default())
}

fn names_item(trailers: &[(String, String)], work_item_id: &str) -> bool {
    trailers
        .iter()
        .any(|(key, value)| key == TRAILER_WORK_ITEM && value == work_item_id)
}

/// The commits on the first-parent path `start..end` that approve a plan of `work_item_id`.
pub fn approval_commits(
    ctx: &Context,
    work_item_id: &str,
    start: &str,
    end: &str,
) -> Res<Vec<String>> {
    let mut found = Vec::new();
    for commit in gitrepo::first_parent_log(&ctx.repo_root, start, end, ctx.git())? {
        let trailers = gitrepo::commit_trailers(&ctx.repo_root, &commit, ctx.git())?;
        if names_item(&trailers, work_item_id)
            && trailers.iter().any(|(key, _)| key == TRAILER_PLAN_APPROVAL)
        {
            found.push(commit);
        }
    }
    Ok(found)
}

/// `OWNER/NAME` of the URL of a GitHub remote; `None` for any other URL.
pub fn forge_repository_of(url: Option<&str>) -> Option<String> {
    let url = url?;
    let ssh = url.strip_prefix("ssh://").unwrap_or(url);
    let rest = url.strip_prefix("https://github.com/").or_else(|| {
        let rest = ssh.strip_prefix("git@github.com")?;
        rest.strip_prefix(':').or_else(|| rest.strip_prefix('/'))
    })?;
    let (owner, tail) = rest.split_once('/')?;
    // The shortest name wins, so the longest ending goes. `$` also matches before a last newline.
    let name = [".git/\n", ".git/", ".git\n", ".git", "/\n", "/", "\n", ""]
        .into_iter()
        .filter_map(|ending| tail.strip_suffix(ending))
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .min_by_key(|name| name.len())?;
    (!owner.is_empty()).then(|| format!("{owner}/{name}"))
}

/// The commit of each of `branches` on `remote`, `None` for an absent one. A present one is
/// fetched, so that its commit can be read here.
fn remote_refs<const N: usize>(
    ctx: &Context,
    remote: &str,
    branches: [&str; N],
) -> Res<[Option<String>; N]> {
    let names = branches.map(|branch| format!("refs/heads/{branch}"));
    let listing = gitrepo::ls_remote(&ctx.repo_root, remote, &names, ctx.git())?;
    let mut found = [const { None }; N];
    for (index, branch) in branches.into_iter().enumerate() {
        if listing.iter().any(|(name, _)| *name == names[index]) {
            let commit = gitrepo::fetch_branch(&ctx.repo_root, remote, branch, ctx.git())?;
            found[index] = Some(commit);
        }
    }
    Ok(found)
}

fn remote_trunk(ctx: &Context, remote: &str, trunk: &str) -> Res<String> {
    let [tip] = remote_refs(ctx, remote, [trunk])?;
    tip.ok_or_else(|| refuse_plain(format!("{remote} has no {trunk} branch"), Vec::new()))
}

fn local_branch(ctx: &Context, branch: &str) -> Res<Option<String>> {
    let name = format!("refs/heads/{branch}");
    gitrepo::ref_commit(&ctx.repo_root, &name, ctx.git(), false)
}

fn ancestor(ctx: &Context, a: &str, b: &str) -> Res<bool> {
    gitrepo::is_ancestor(&ctx.repo_root, a, b, ctx.git())
}

/// The work item whose branch is `branch`, by the policy's `branch_format`.
pub fn invert_branch(branch_format: &str, branch: &str) -> Option<String> {
    let (prefix, suffix) = branch_format
        .split_once("{work_item_id}")
        .unwrap_or((branch_format, ""));
    let id = branch.strip_prefix(prefix)?.strip_suffix(suffix)?;
    repo_policy::is_work_item_id(id).then(|| id.to_owned())
}

/// The command line of a disposition, as a text for people.
fn cli(work_item_id: &str, disposition: &str, repo_root: &Path) -> String {
    format!(
        "`workflow-controller --work-item {work_item_id} milestone-binding --{disposition} {}`",
        path_text(repo_root)
    )
}

/// Refuses when another worktree has the bound branch checked out. A record may be written without
/// `HEAD` on the branch only then.
pub fn require_not_checked_out_elsewhere(ctx: &Context, record: &Value) -> Res<()> {
    let bound = text(record, "branch")?;
    let here = py_realpath(&ctx.repo_root)?;
    for (path, branch) in gitrepo::worktree_branches(&ctx.repo_root, ctx.git())? {
        if branch.as_deref() == Some(bound) && py_realpath(Path::new(&path))? != here {
            let message = format!(
                "{bound} is checked out in the worktree {path}; run this there, or switch that \
                 worktree off it first"
            );
            let place = vec![("worktree", string(path))];
            return Err(refuse_for(record, message, Vec::new(), place));
        }
    }
    Ok(())
}

fn last_tip(record: &Value) -> Res<&str> {
    match nested_text(record, "last_observation", "tip") {
        Some(tip) => Ok(tip),
        None => text(record, "branch_point"),
    }
}

/// The tip of the bound branch as the trunk reads it: the local one, else the remote one.
pub(crate) fn branch_tip_for_trunk_side(ctx: &Context, record: &Value) -> Res<String> {
    let branch = text(record, "branch")?;
    let remote = text(item(record, "repository")?, "remote")?;
    if let Some(tip) = local_branch(ctx, branch)? {
        return Ok(tip);
    }
    let [tip] = remote_refs(ctx, remote, [branch])?;
    if let Some(tip) = tip {
        return Ok(tip);
    }
    let last = last_tip(record)?;
    Err(refuse_for(
        record,
        format!("{branch} exists neither locally nor on {remote}; its last observed tip is {last}"),
        vec![format!(
            "restore it there by hand (`git branch {branch} {last}`)"
        )],
        vec![("last_tip", string(last))],
    ))
}

/// Refuses unless `HEAD` is on `branch` at `commit`.
fn verify_on(ctx: &Context, branch: &str, commit: &str) -> Res<()> {
    let after = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?;
    if after.branch.as_deref() == Some(branch) && after.commit.as_deref() == Some(commit) {
        return Ok(());
    }
    let at = or_none(after.commit.as_deref());
    let message = format!(
        "HEAD is on {} at {at}, not on {branch} at {commit}",
        after.branch.as_deref().unwrap_or("a detached commit")
    );
    let evidence = vec![
        ("branch", string(branch)),
        ("commit", string(commit)),
        ("head_branch", optional(after.branch.as_deref())),
        ("head", optional(after.commit.as_deref())),
    ];
    Err(
        ControllerError::new(ErrorKind::BranchInvariantViolatedError, message)
            .with_evidence(runtime::evidence(evidence))
            .into(),
    )
}

/// The preconditions of `--abandon` that fail for `record`. Contacts the remote.
pub fn abandon_problems(ctx: &Context, record: &Value, head: &HeadState) -> Res<Vec<String>> {
    let work_item_id = text(record, "work_item_id")?;
    let (branch, state) = (text(record, "branch")?, text(record, "state")?);
    let (remote, trunk) = (
        text(item(record, "repository")?, "remote")?,
        text(record, "trunk")?,
    );
    let refused = REFUSAL_STATES.contains(&state);
    if !refused && state != BRANCH_PLANNED && state != BRANCH_BOUND {
        return Ok(vec![format!(
            "--abandon does not apply to a {state} binding"
        )]);
    }
    let mut problems = Vec::new();
    let [remote_trunk, remote_branch] = remote_refs(ctx, remote, [trunk, branch])?;
    match &remote_trunk {
        None => problems.push(format!("{remote} has no {trunk} branch")),
        Some(tip) if non_terminal(&committed_state(ctx, tip)?, work_item_id) => {
            problems.push(format!(
                "{remote}/{trunk} already carries {work_item_id}'s non-terminal state, and \
                 Workflow 2.5.1 and 2.6.0 have no abandonment transition"
            ));
        }
        Some(_) => {}
    }
    if refused {
        return Ok(problems);
    }
    let local = local_branch(ctx, branch)?;
    let on = head.branch.as_deref();
    if state == BRANCH_PLANNED {
        if local.is_some() || remote_branch.is_some() {
            problems.push(format!("{branch} exists"));
        }
        if on != Some(trunk) {
            problems.push(format!("HEAD is not on {trunk}"));
        }
    } else {
        let start = text(record, "branch_point")?;
        if local.as_deref() != Some(start) {
            problems.push(format!(
                "the tip of {branch} ({}) is not the branch point {start}",
                or_none(local.as_deref())
            ));
        }
        if remote_branch.is_some() {
            problems.push(format!("{remote}/{branch} exists"));
        }
        let had_pr = !matches!(record.get("pr"), None | Some(Value::None));
        if had_pr || !list(record, "superseded_prs").is_empty() {
            problems.push("a pull request existed for this binding".to_owned());
        }
        if let Some(last) = nested(record, "last_observation", "tip") {
            if *last != string(start) {
                problems.push(format!(
                    "a preflight observed a commit on {branch} ({})",
                    shown(Some(last))?
                ));
            }
        }
        if on != Some(trunk) && on != Some(branch) {
            problems.push(format!("HEAD is on neither {trunk} nor {branch}"));
        }
    }
    if non_terminal(&worktree_state(ctx)?, work_item_id) {
        problems.push(format!(
            "the working tree's {STATE_REL_PATH} still has {work_item_id} in progress"
        ));
    }
    if head.commit.is_some() && non_terminal(&committed_state(ctx, "HEAD")?, work_item_id) {
        problems.push(format!(
            "HEAD's committed {STATE_REL_PATH} still has {work_item_id} in progress"
        ));
    }
    Ok(problems)
}
