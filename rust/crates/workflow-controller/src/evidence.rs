//! Port of `controller/evidence.py`, the part that a target of the orchestration protocol uses:
//! what the state committed at a revision records, what the working tree records beyond it, and
//! the trailers of a bundle-generation-record commit.
//!
//! The rest of the Python module decides for Workflow 2.5.1 and 2.6.0 only, which are dropped
//! (D-031), so it is not ported: `decide` with its handlers and gates, and the readers of bundles,
//! manifests, feedback, ledgers and rejected-bundle markers. For a protocol target the Workflow
//! itself answers those questions, and the Controller reads none of these files.

use std::collections::BTreeMap;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::programs;
use workflow_core::pyfmt::{py_repr_str, py_strip};
use workflow_core::pyjson::LoadsError;

use crate::gitrepo::subprocess::HostGit;
use crate::runtime::git_exception;
use crate::value::{loads, Value};
use crate::version::{run_git_bytes, run_git_with, GitText};

/// The Workflow's state file, relative to the repository.
pub const STATE_REL_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

const SELF_REVIEWING_IMPLEMENTATION: &str = "SELF_REVIEWING_IMPLEMENTATION";

/// The phases at which `/milestone-implement` runs, sorted.
pub const MILESTONE_IMPLEMENT_PHASES: &[&str] = &["IMPLEMENTING", SELF_REVIEWING_IMPLEMENTATION];

const GENERATION_RECORD_TRAILER: &str = "Workflow-Bundle-Generation-Record";
const WORK_ITEM_TRAILER: &str = "Workflow-Work-Item";
const SUPERSEDES_TRAILER: &str = "Workflow-Supersedes";

type Result<T> = std::result::Result<T, WorkflowError>;

/// `git -C <root> <args>` in text mode. An error is what Python
/// raises instead of a result: Git cannot be started, or its output is not UTF-8.
pub(crate) fn run_git(root: &Path, args: &[&str], input: Option<&str>) -> Result<GitText> {
    // As in `gitrepo`'s own start: Python resolves the folder to look the program up, before anything starts.
    programs::resolved(root)?;
    run_git_with(&HostGit::default(), root, args, input).map_err(|e| git_exception(&e))
}

/// The state file as committed at `rev`, or `None` when the revision or the file cannot be read,
/// or when it is not a JSON object whose `work_items` is an object.
///
/// Only a syntax error counts as unreadable. As in Python, text that is not UTF-8 and an integer
/// that is too long are errors.
pub fn committed_state(root: &Path, rev: &str) -> Result<Option<Value>> {
    let shown = run_git(root, &["show", &format!("{rev}:{STATE_REL_PATH}")], None)?;
    if shown.returncode != 0 {
        return Ok(None);
    }
    let data = match loads(&shown.stdout) {
        Ok(data) => data,
        Err(LoadsError::Decode(_)) => return Ok(None),
        Err(e) => return Err(WorkflowError::from_loads_error(&e)),
    };
    Ok(matches!(data.get("work_items"), Some(Value::Dict(_))).then_some(data))
}

/// The work item's entry in the state committed at `rev`, never the working tree's. `None` when
/// that state is unreadable or holds no object for the work item.
pub fn committed_work_item(root: &Path, work_item_id: &str, rev: &str) -> Result<Option<Value>> {
    let state = committed_state(root, rev)?;
    let items = state.as_ref().and_then(|state| state.get("work_items"));
    let entry = items.and_then(|items| items.get(work_item_id));
    Ok(entry.filter(|e| matches!(e, Value::Dict(_))).cloned())
}

fn committed_phase(root: &Path, work_item_id: &str, rev: &str) -> Result<Option<String>> {
    let entry = committed_work_item(root, work_item_id, rev)?;
    Ok(match entry.as_ref().and_then(|entry| entry.get("phase")) {
        Some(Value::Str(phase)) => Some(phase.clone()),
        _ => None,
    })
}

/// A checkpoint's status, by work item and checkpoint.
pub type CheckpointStatuses = BTreeMap<(String, String), String>;

/// Every checkpoint status in the state committed at `rev`, or `None` when that state is
/// unreadable. A checkpoint without a text as its status is left out, so it never reads as
/// `COMPLETE`.
pub fn committed_checkpoint_statuses(root: &Path, rev: &str) -> Result<Option<CheckpointStatuses>> {
    let Some(state) = committed_state(root, rev)? else {
        return Ok(None);
    };
    let mut statuses = CheckpointStatuses::new();
    for (work_item_id, entry) in members(state.get("work_items")) {
        for (checkpoint_id, checkpoint) in members(entry.get("checkpoints")) {
            if let Some(Value::Str(status)) = checkpoint.get("status") {
                let key = (work_item_id.clone(), checkpoint_id.clone());
                statuses.insert(key, status.clone());
            }
        }
    }
    Ok(Some(statuses))
}

/// The members of a dict; none for any other value.
fn members(value: Option<&Value>) -> &[(String, Value)] {
    match value {
        Some(Value::Dict(items)) => items,
        _ => &[],
    }
}

pub type Trailers = BTreeMap<String, String>;

/// The trailers of a commit as the Workflow reads them: the whole message through `git
/// interpret-trailers --parse`, where the last of a repeated key counts. `None` when the commit or
/// the parse cannot be read. Only a line feed ends a line, as in Git: any other separator is a part of the
/// value.
///
/// `gitrepo::commit_trailers` is another reader: it keeps repeated keys and refuses.
pub fn commit_trailers(root: &Path, commit: &str) -> Result<Option<Trailers>> {
    // As in `run_git`.
    programs::resolved(root)?;
    let git = |args: &[&str], input| {
        run_git_bytes(&HostGit::default(), root, args, input).map_err(|e| git_exception(&e))
    };
    let (status, body) = git(&["log", "-1", "--format=%B", commit], None)?;
    if status != 0 {
        return Ok(None);
    }
    let (status, parsed) = git(&["interpret-trailers", "--parse"], Some(body))?;
    if status != 0 {
        return Ok(None);
    }
    let parsed = String::from_utf8_lossy(&parsed);
    let pairs = parsed.split('\n').filter_map(|line| line.split_once(':'));
    let pairs = pairs.map(|(key, value)| (py_strip(key).to_owned(), py_strip(value).to_owned()));
    Ok(Some(pairs.collect()))
}

/// Whether the trailers name `work_item_id` as their work item and in a generation record,
/// `<work_item_id>/<implementation_revision>`.
fn names_generation_record(trailers: &Trailers, work_item_id: &str) -> bool {
    let named = trailers
        .get(GENERATION_RECORD_TRAILER)
        .and_then(|value| value.rsplit_once('/'));
    trailers.get(WORK_ITEM_TRAILER).map(String::as_str) == Some(work_item_id)
        && named.is_some_and(|(named, _)| named == work_item_id)
}

/// The two legal kinds of a generation-record commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordRole {
    Ordinary,
    Recovered,
}

impl RecordRole {
    pub fn name(self) -> &'static str {
        match self {
            RecordRole::Ordinary => "ordinary",
            RecordRole::Recovered => "recovered",
        }
    }
}

/// The role of a commit with these trailers, for this work item: exactly the record and the work
/// item, or these two and what it supersedes. Any other set of trailers has no role.
pub fn bundle_generation_record_role(
    trailers: Option<&Trailers>,
    work_item_id: &str,
) -> Option<RecordRole> {
    let trailers = trailers.filter(|found| names_generation_record(found, work_item_id))?;
    match (trailers.len(), trailers.contains_key(SUPERSEDES_TRAILER)) {
        (2, false) => Some(RecordRole::Ordinary),
        (3, true) => Some(RecordRole::Recovered),
        _ => None,
    }
}

/// What the working tree's state records for a work item and the state committed at `HEAD` does
/// not: each checkpoint that is `COMPLETE` only in the working tree, in its order, then the
/// `SELF_REVIEWING_IMPLEMENTATION` phase. Empty when `HEAD` records both.
///
/// `/milestone-implement` commits each of these at once, so one that is left is an interrupted or
/// defective run. A checkpoint that is only `IN_PROGRESS` is none: the command resolves that
/// itself. When the committed state is unreadable, every such fact counts.
///
/// `phase` and `checkpoints` are the working tree's.
pub fn uncommitted_implementation_state(
    root: &Path,
    work_item_id: &str,
    phase: &str,
    checkpoints: &Value,
) -> Result<Vec<String>> {
    let statuses = committed_checkpoint_statuses(root, "HEAD")?;
    let mut facts = Vec::new();
    for (checkpoint_id, checkpoint) in members(Some(checkpoints)) {
        if !is_text(checkpoint.get("status"), "COMPLETE") {
            continue;
        }
        let committed = match &statuses {
            None => "unreadable (WORKFLOW_STATE.json cannot be read at HEAD)".to_owned(),
            Some(statuses) => {
                match statuses.get(&(work_item_id.to_owned(), checkpoint_id.clone())) {
                    Some(status) if status == "COMPLETE" => continue,
                    Some(status) => py_repr_str(status),
                    None => "absent".to_owned(),
                }
            }
        };
        facts.push(format!(
            "checkpoint {} is COMPLETE in the working tree's WORKFLOW_STATE.json, but its status in \
             the state committed at HEAD is {committed}",
            py_repr_str(checkpoint_id)
        ));
    }
    if phase == SELF_REVIEWING_IMPLEMENTATION {
        let committed = committed_phase(root, work_item_id, "HEAD")?;
        if committed.as_deref() != Some(SELF_REVIEWING_IMPLEMENTATION) {
            let committed = committed.map_or_else(|| "None".to_owned(), |name| py_repr_str(&name));
            facts.push(format!(
                "the working tree's phase is '{SELF_REVIEWING_IMPLEMENTATION}', but the committed \
                 phase at HEAD is {committed}"
            ));
        }
    }
    Ok(facts)
}

fn is_text(value: Option<&Value>, expected: &str) -> bool {
    matches!(value, Some(Value::Str(text)) if text == expected)
}
