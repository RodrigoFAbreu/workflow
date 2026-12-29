//! The landing of the commits of a job of Codex, and the end of such a job that lost its Controller.
//!
//! [`land_and_record`] writes in this order: the tip that is to land, before the landing changes
//! anything; then how it ended; and only then the clone goes, when its commits landed. So after a stop
//! at any point, [`apply_landing`] can tell from the record and the managed branch what happened. It
//! never lands anything itself.

use std::path::Path;

use workflow_core::clock::Clock;
use workflow_platform::process::Interrupts;

use super::codex_clone::{
    clone_path, end_group, job_id, landing_refusal_evidence, persist_named_clone,
    settle_credentials, settle_worker_dir, standing_clone_path, JobProcesses, CLONE_NOT_ON_DISK,
};
use super::record::{final_event, now, optional, persist, reconciled_details, set};
use super::resolution::required;
use super::{dict, string, strings, JobError, Result};
use super::{STATUS_COMPLETED, STATUS_FAILED, STATUS_INTERRUPTED};
use crate::codex_worker_landing::{
    land_with, recover_with, ref_left, runner, unfinished_work_with, unseen_work_with, Cause,
    Landing, Outcome, Recovery, Request, Runners, StateProfile, Surface, CHECKPOINT, SELF_REVIEW,
};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::Prepared;
use crate::gitrepo::landing_delete_ref;
use crate::review::ReviewError;
use crate::routing::MILESTONE_IMPLEMENT_SELF_REVIEW;
use crate::runtime::Raised;
use crate::value::Value;

/// The `code` of the evidence of a job that ended with a refused landing.
pub const CODEX_LANDING_REFUSED_CODE: &str = "CodexLandingRefused";

/// Where a job of Codex works, and what its end needs besides the record.
#[derive(Clone, Copy)]
pub struct Site<'a, 'r> {
    pub managed_root: &'a Path,
    pub runtime_root: &'a Path,
    pub clock: &'a dyn Clock,
    pub interrupts: &'a Interrupts,
    /// What runs the Git commands. A test may watch them.
    pub runners: &'a Runners<'r>,
}

impl<'a> Site<'a, 'static> {
    pub fn new(
        managed_root: &'a Path,
        runtime_root: &'a Path,
        clock: &'a dyn Clock,
        interrupts: &'a Interrupts,
    ) -> Self {
        Site {
            managed_root,
            runtime_root,
            clock,
            interrupts,
            runners: &runner,
        }
    }
}

impl Site<'_, '_> {
    /// Writes the record with these fields and the time. `record` changes only when that worked.
    pub(super) fn write(
        &self,
        record: &mut Value,
        fields: Vec<(&str, Value)>,
        event: &str,
        details: &Value,
    ) -> Result<()> {
        let mut next = record.clone();
        for (key, value) in fields {
            set(&mut next, key, value);
        }
        set(&mut next, "updated_at", now(self.clock));
        let id = job_id(&next)?;
        persist(
            self.runtime_root,
            &id,
            &mut next,
            event,
            details,
            self.clock,
        )?;
        *record = next;
        Ok(())
    }
}

/// The record's `codex_worker` block with this `landing`.
pub(super) fn worker_block(record: &Value, landing: Value) -> Value {
    let block = record.get("codex_worker").cloned();
    let mut block = block
        .filter(|it| matches!(it, Value::Dict(_)))
        .unwrap_or_else(|| dict(vec![]));
    set(&mut block, "landing", landing);
    block
}

pub(super) fn set_landing(record: &mut Value, landing: Value) {
    let block = worker_block(record, landing);
    set(record, "codex_worker", block);
}

/// The clone that the record describes; `None` when it has no usable `clone` block.
fn prepared_of(record: &Value) -> Option<Prepared> {
    let clone = record.get("codex_worker")?.get("clone")?;
    let field = |key| match clone.get(key) {
        Some(Value::Str(text)) => Some(text.clone()),
        _ => None,
    };
    Some(Prepared {
        path: field("path")?.into(),
        branch: field("branch")?,
        base: field("base")?,
        guard: clone.get("guard")?.clone(),
        dirty: None,
    })
}

/// Whether the job was the implementer's. Only its landing looks at what the commits change, and only
/// its clone is kept for work that no commit has.
fn is_implementer(record: &Value) -> bool {
    let block = record.get("codex_worker");
    let marker = block.and_then(|block| block.get("implementer"));
    // Python's `is True`: a 1 is not.
    matches!(marker, Some(Value::Bool(true)))
}

/// The fields of the state file that the implementer's commits may change: those of the last review
/// when the record's `codex_carry` block has that role, else those of a checkpoint.
fn state_profile(record: &Value) -> StateProfile {
    let role = record
        .get("codex_carry")
        .and_then(|block| block.get("role"));
    match role {
        Some(Value::Str(role)) if role == MILESTONE_IMPLEMENT_SELF_REVIEW => SELF_REVIEW,
        _ => CHECKPOINT,
    }
}

/// Lands the commits of the job's clone, or refuses: only a Ctrl-C is an error. `record`, whose worker
/// has ended, gets the tip that is to land, and is written with it before anything is fetched. How the
/// landing ended is the caller's to write, and must be written also when a Ctrl-C is pending.
///
/// `breach` says that the launcher found the run not trustworthy.
pub fn land(site: &Site, record: &mut Value, breach: bool) -> Result<Landing> {
    let refused = |base: &str, branch: &str, message: String| Landing {
        outcome: Outcome::Refused(Cause::LandingError),
        base: base.to_owned(),
        tip: None,
        branch: branch.to_owned(),
        commits: Vec::new(),
        moved: false,
        dirty: Vec::new(),
        message,
        left_ref: None,
    };
    let Some(prepared) = prepared_of(record) else {
        let message = "the record holds no usable clone block";
        return Ok(refused("", "", message.to_owned()));
    };
    let (class, error) = match attempt(site, record, &prepared, breach) {
        Ok(landing) => return Ok(landing),
        Err(JobError::Interrupted) => return Err(JobError::Interrupted),
        Err(JobError::Refused(error)) => (error.kind.class_name(), error.message),
        Err(JobError::Raised(error)) => (error.class(), error.message().to_owned()),
    };
    let message = format!("the landing failed unexpectedly: {class}: {error}");
    Ok(refused(&prepared.base, &prepared.branch, message))
}

fn attempt(site: &Site, record: &mut Value, prepared: &Prepared, breach: bool) -> Result<Landing> {
    let id = job_id(record)?;
    let work_item_id = match is_implementer(record) {
        true => {
            let id = required(record, "work_item_id")?;
            Some(id.py_str().map_err(Raised::Exception)?)
        }
        false => None,
    };
    let profile = state_profile(record);
    let request = Request {
        managed_root: site.managed_root,
        prepared,
        runtime_root: site.runtime_root,
        job_id: &id,
        worker_breach: breach,
        surface: work_item_id.as_deref().map(|work_item_id| Surface {
            work_item_id,
            profile,
        }),
    };
    let mut on_intent = |tip: &str| {
        let block = dict(vec![
            ("outcome", string("started")),
            ("base", string(prepared.base.as_str())),
            ("tip", string(tip)),
            ("branch", string(prepared.branch.as_str())),
        ]);
        let fields = vec![("codex_worker", worker_block(record, block))];
        let details = dict(vec![("tip", string(tip))]);
        let written = site.write(record, fields, "codex_landing_started", &details);
        written.map_err(|error| match error {
            JobError::Refused(error) => ReviewError::Raised(Raised::Refusal(error)),
            JobError::Raised(error) => ReviewError::Raised(Raised::Exception(error)),
            JobError::Interrupted => ReviewError::Interrupted,
        })
    };
    let ended = land_with(&request, &mut on_intent, site.runners, site.interrupts);
    ended.map_err(|error| match error {
        ReviewError::Raised(error) => error.into(),
        ReviewError::Interrupted => JobError::Interrupted,
    })
}

/// Lands the commits of a job whose worker has just ended, writes how it went, and removes the clone
/// when nothing is left in it to land. Tells whether the job goes on: a refused landing has ended it as
/// `FAILED`, with the clone kept.
///
/// What a removal left is only in `record` then, for the caller's next write.
pub fn land_and_record(site: &Site, record: &mut Value, breach: bool) -> Result<bool> {
    let landing = land(site, record, breach)?;
    let id = job_id(record)?;
    let clone = record.get("codex_worker").and_then(|it| it.get("clone"));
    let clone = match clone.and_then(|clone| clone.get("path")) {
        Some(Value::Str(path)) => Some(path.clone()),
        _ => None,
    };
    if let Outcome::Refused(cause) = landing.outcome {
        settle_worker_dir(site.runtime_root, &id, true);
        let block = landing.to_value(true);
        let evidence = landing_refusal_evidence(&block, clone.as_deref())?;
        let fields = vec![
            ("codex_worker", worker_block(record, block)),
            ("status", string(STATUS_FAILED)),
            ("transition_verified", Value::Bool(false)),
            ("reconciliation_evidence", evidence),
        ];
        let details = dict(vec![
            ("error", string(CODEX_LANDING_REFUSED_CODE)),
            ("cause", string(cause.name())),
        ]);
        site.write(record, fields, &final_event(STATUS_FAILED), &details)?;
        return Ok(false);
    }
    let block = landing.to_value(false);
    let event = match landing.outcome {
        Outcome::Landed => "codex_landed",
        _ => "codex_nothing_to_land",
    };
    let count = Value::Int(landing.commits.len().to_string());
    let fields = vec![("codex_worker", worker_block(record, block.clone()))];
    site.write(record, fields, event, &dict(vec![("commits", count)]))?;
    let block = remove_landed_clone(site, record, block, &clone.unwrap_or_default())?;
    set_landing(record, block);
    Ok(true)
}

/// Removes the clone of a landing that left nothing in it, and gives the `landing` block. The
/// implementer's clone is kept when it has work that no commit has, or something that does not show: the
/// block says how much. A folder that a tool marked as its own does not keep the clone; `tool_folders` names
/// each that only a rule of the worker ignores. A removal that failed is in the block too.
fn remove_landed_clone(
    site: &Site,
    record: &Value,
    mut block: Value,
    clone: &str,
) -> Result<Value> {
    let id = job_id(record)?;
    let landing = block.clone();
    let keep = |block: &mut Value, left: Value| {
        set(block, "clone_kept", Value::Bool(true));
        set(block, "tree_left", left);
    };
    if is_implementer(record) && !clone.is_empty() {
        let found = unfinished_work_with(
            Path::new(clone),
            site.runtime_root,
            &id,
            site.runners,
            site.interrupts,
        )?;
        if let Some(Value::Dict(found)) = found {
            settle_worker_dir(site.runtime_root, &id, true);
            let mut left = vec![("reason".to_owned(), string("unfinished_work"))];
            left.extend(found);
            keep(&mut block, Value::Dict(left));
            return Ok(block);
        }
        let (unseen, tools) = unseen_work_with(
            Path::new(clone),
            site.runtime_root,
            &id,
            &landing,
            site.runners,
            site.interrupts,
        )?;
        if !tools.is_empty() {
            let tools = tools.iter().map(String::as_str);
            set(&mut block, "tool_folders", strings(tools));
        }
        if let Some(Value::Dict(unseen)) = unseen {
            settle_worker_dir(site.runtime_root, &id, true);
            let mut left = vec![("reason".to_owned(), string("unseen_work"))];
            left.extend(unseen);
            keep(&mut block, Value::Dict(left));
            return Ok(block);
        }
    }
    if let Some(reason) = settle_worker_dir(site.runtime_root, &id, false) {
        let left = vec![("reason", Value::Str(reason)), ("path", string(clone))];
        keep(&mut block, dict(left));
    }
    Ok(block)
}

/// Deletes the job's landing ref in the managed repository: whether it is gone.
pub fn delete_landing_ref(site: &Site, job_id: &str) -> Result<bool> {
    site.interrupts.check()?;
    let ceiling = WorkerLayout::new(site.runtime_root, job_id).base();
    let run = (site.runners)(&ceiling, false);
    let is_gone = landing_delete_ref(site.managed_root, job_id, Some(&*run)).is_ok();
    if !is_gone {
        // A Ctrl-C reaches Git too, and then it is why the command failed.
        site.interrupts.check()?;
    }
    Ok(is_gone)
}

/// Deletes the landing ref when `found` says so, and gives the `landing` block, which names a ref that
/// could not be deleted and the command that deletes it.
pub(super) fn end_landing_ref(site: &Site, found: &Recovery, job_id: &str) -> Result<Value> {
    let mut block = found.landing.clone();
    if found.delete_ref && !delete_landing_ref(site, job_id)? {
        let message = match block.get("message") {
            Some(Value::Str(message)) => message.as_str(),
            _ => "",
        };
        let (name, message) = ref_left(message, job_id);
        set(&mut block, "ref_left", Value::Bool(true));
        set(&mut block, "ref", Value::Str(name));
        set(&mut block, "message", Value::Str(message));
    }
    Ok(block)
}

/// What [`apply_landing`] found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recovered {
    /// Whether the commits count as not landed.
    pub is_refused: bool,
    /// The path of the clone; `None` also when a refused landing's clone is gone.
    pub clone: Option<String>,
}

/// Finds out what the landing of a `COMPLETED` job did before its Controller ended, sets the final
/// `landing` block of `record`, and clears up: the landing ref goes, and the clone when its commits
/// landed or there were none.
///
/// The record is not written: that is the caller's, with the end of the job. After a stop before that
/// write, the same is found again. A ref or a clone that could not be removed is in the block.
pub fn apply_landing(site: &Site, record: &mut Value) -> Result<Recovered> {
    let found = recover_with(site.managed_root, record, site.runners, site.interrupts)?;
    let id = job_id(record)?;
    let is_refused = found.cause.is_some();
    let mut block = end_landing_ref(site, &found, &id)?;
    let mut clone = found.clone;
    if is_refused && clone.is_none() {
        clone = clone_path(record, site.runtime_root)?;
        set(&mut block, "clone", optional(clone.as_deref()));
    }
    if found.remove_tree {
        let path = clone.as_deref().unwrap_or_default();
        block = remove_landed_clone(site, record, block, path)?;
    } else {
        settle_worker_dir(site.runtime_root, &id, true);
        if is_refused && standing_clone_path(record, site.runtime_root)?.is_none() {
            let message = match block.get("message") {
                Some(Value::Str(message)) if !message.is_empty() => {
                    format!("{message}; {CLONE_NOT_ON_DISK}")
                }
                _ => CLONE_NOT_ON_DISK.to_owned(),
            };
            set(&mut block, "clone_kept", Value::Bool(false));
            set(&mut block, "clone_removed", Value::Bool(true));
            set(&mut block, "clone", Value::None);
            set(&mut block, "message", Value::Str(message));
            clone = None;
        }
    }
    set_landing(record, block);
    Ok(Recovered { is_refused, clone })
}

/// The evidence of a job that ended for another reason, with why its commits did not land and where
/// they are. `recovered` is `None` for a job that had nothing to recover.
pub fn with_landing_evidence(
    mut evidence: Value,
    record: &Value,
    recovered: Option<&Recovered>,
) -> Value {
    let Some(recovered) = recovered.filter(|recovered| recovered.is_refused) else {
        return evidence;
    };
    let block = record.get("codex_worker").and_then(|it| it.get("landing"));
    let field = |key| block.and_then(|block| block.get(key));
    let cause = field("cause").cloned().unwrap_or(Value::None);
    set(&mut evidence, "landing_cause", cause);
    set(&mut evidence, "clone", optional(recovered.clone.as_deref()));
    if field("clone_removed").is_some_and(Value::truthy) {
        set(&mut evidence, "message", string(CLONE_NOT_ON_DISK));
    }
    evidence
}

/// Brings the job of a Codex worker whose Controller was lost to its end. Its processes are ended,
/// never followed. A `COMPLETED` one whose landing is refused has `FAILED`; for any other `judge`
/// decides about the step and writes the record. A clone that is kept is named then.
///
/// An error of [`end_group`] comes before anything is written.
pub fn reconcile_codex_worker(
    site: &Site,
    mut record: Value,
    processes: &JobProcesses,
    judge: impl FnOnce(Value) -> Result<Value>,
) -> Result<Value> {
    end_group(&record, processes, site)?;
    settle_credentials(&record, site.runtime_root)?;
    if record.get("status") == Some(&string(STATUS_COMPLETED)) {
        let recovered = apply_landing(site, &mut record)?;
        if recovered.is_refused {
            return refuse(site, record, &recovered);
        }
        let mut judged = judge(record)?;
        persist_named_clone(site, &mut judged, None)?;
        return Ok(judged);
    }
    let mut judged = judge(record)?;
    settle_worker_dir(site.runtime_root, &job_id(&judged)?, true);
    let is_interrupted = judged.get("status") == Some(&string(STATUS_INTERRUPTED));
    let seed = is_interrupted.then(|| {
        let message =
            "the Controller was lost with the Codex worker running; nothing of its commits \
                       landed, and the clone is kept";
        dict(vec![
            ("code", string("CodexWorkerInterrupted")),
            ("message", string(message)),
        ])
    });
    persist_named_clone(site, &mut judged, seed.as_ref())?;
    Ok(judged)
}

/// Writes the end of a job whose landing the recovery refused.
fn refuse(site: &Site, mut record: Value, recovered: &Recovered) -> Result<Value> {
    let block = record.get("codex_worker").and_then(|it| it.get("landing"));
    let block = block.unwrap_or(&Value::None);
    let evidence = landing_refusal_evidence(block, recovered.clone.as_deref())?;
    let time = now(site.clock);
    set(&mut record, "status", string(STATUS_FAILED));
    set(&mut record, "transition_verified", Value::Bool(false));
    set(&mut record, "reconciliation_evidence", evidence);
    set(&mut record, "reconciled_at", time.clone());
    set(&mut record, "updated_at", time);
    let (id, details) = (job_id(&record)?, reconciled_details(&record));
    let root = site.runtime_root;
    persist(root, &id, &mut record, "reconciled", &details, site.clock)?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::loads;

    #[test]
    fn only_true_marks_an_implementer() {
        let of = |marker: &str| {
            let record = format!(r#"{{"codex_worker": {{"implementer": {marker}}}}}"#);
            is_implementer(&loads(&record).unwrap())
        };
        assert!(of("true"));
        for other in ["false", "1", "1.0", "\"true\"", "null", "[true]"] {
            assert!(!of(other), "{other}");
        }
        assert!(!is_implementer(&loads(r#"{"codex_worker": [1]}"#).unwrap()));
    }
}
