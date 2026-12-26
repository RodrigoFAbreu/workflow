//! What the end of a job means whose changes were carried back into the managed repository.
//!
//! [`judge_carry`] only reads: Git, files and the Workflow's reading commands. Its one write is the
//! `decision.json` of [`protocol_resolution`], below the folder that the caller gives. So a run that only
//! watches another Controller can call it. What it answers with [`Judgement::Regenerate`] is for
//! [`super::carry_resolution`] to act on.

use std::path::Path;

use workflow_core::pyfmt::os::{is_not_found, py_join};
use workflow_core::pyfmt::{int_of_digits, is_digit, py_strip, splitlines};
use workflow_platform::process::Interrupts;

use super::carry_gate::{
    below, carry_stop, field, gate_fields, generator_stage, generator_stop, lands_commits,
    refused_block, text_of, unasked,
};
use super::carry_handover::self_review_handover;
use super::resolution::{
    branch_invariant_violation, dict_of, failure_evidence, protocol_resolution, required,
};
use super::{current_head, get, python_error, string, Fields, JobError, Result, RuntimeRoots};
use super::{RECONCILE_INVALID_REASON, STATUS_FAILED, STATUS_FINISHED};
use crate::codex_carry::{not_written, read_member, CarryStop, ITEM_ROOT, STATE_PATH};
use crate::generator_run::{check_landing, Landed};
use crate::pynum::Num;
use crate::routing::{APPLY_PLAN_REVIEW, MILESTONE_IMPLEMENT_SELF_REVIEW};
use crate::value::{loads_bytes, Value};
use crate::workflow_contract::set;

/// The reason and the status of the Workflow for a plan bundle that is older than the plan.
const PLAN_NOT_BOUND_CODE: &str = "plan_review_not_bound";
const BUNDLE_UNVERIFIED: &str = "BUNDLE_UNVERIFIED";
/// The `regeneration` stages of a run that was not brought to its end.
const IN_FLIGHT: [&str; 3] = ["checked", "started", "finished"];

/// What to do with the job.
#[derive(Clone, Debug)]
pub enum Judgement {
    /// The fields that its end writes into the record.
    Ending(Fields),
    /// The review bundle is out of date only because the generator has not run since the changes came
    /// back. These are the fields without a new one.
    Regenerate(Fields),
}

/// When a job is judged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Judged {
    /// When its files are back, and again by a resume.
    CarriedBack,
    /// Right after this Controller's own run of the generator. That run is not repeated: what the
    /// Workflow answers, and the rules of the job's branch, are the end.
    Regenerated,
}

fn is_text(value: &Value, wanted: &str) -> bool {
    matches!(value, Value::Str(text) if text == wanted)
}

/// Judges the end of a job of a carried role. A landing that changed what the Workflow's queries run is
/// refused before any of them runs.
pub fn judge_carry(
    record: &Value,
    root: &Path,
    roots: RuntimeRoots,
    worker_outcome: &Value,
    when: Judged,
    interrupts: &Interrupts,
) -> Result<Judgement> {
    let resolution = || {
        // Such a job was started from an answer of the Workflow, so its record has the block.
        match required(record, "protocol")? {
            block @ Value::None => drop(dict_of(block)?),
            block => drop(get(block, "decision")?),
        }
        protocol_resolution(record, root, roots, worker_outcome, interrupts)
    };
    if when == Judged::CarriedBack {
        if let Some(refused) = landing_gate_before_queries(record, root, interrupts)? {
            return Ok(Judgement::Ending(refused));
        }
    }
    let mut fields = resolution()?;
    if !is_text(below(record, "codex_carry", "stage")?, "done") {
        return Ok(Judgement::Ending(fields));
    }
    let is_finished = is_text(field(&fields, "status"), STATUS_FINISHED);
    if is_finished {
        if let Some(violation) = branch_invariant_violation(root, roots.read, record, interrupts)? {
            set(&mut fields, "status", string(STATUS_FAILED));
            set(&mut fields, "transition_verified", Value::Bool(false));
            set(&mut fields, "reconciliation_evidence", violation);
            return Ok(Judgement::Ending(fields));
        }
    }
    if when == Judged::Regenerated {
        return Ok(Judgement::Ending(fields));
    }
    let needs_bundle = if is_finished {
        let is_idle = field(&fields, "protocol").get("progress") == Some(&string("none"));
        let role = below(record, "codex_carry", "role")?;
        // A self-review that is not complete is an end like any other.
        !is_idle
            && (!is_text(role, MILESTONE_IMPLEMENT_SELF_REVIEW)
                || self_review_handover(&fields, record, root, interrupts)?)
    } else {
        is_text(field(&fields, "status"), STATUS_FAILED)
            && (is_expected_stale_bundle(&fields, record, root)?
                || is_interrupted_publication(&fields, record, root)?)
    };
    Ok(match needs_bundle {
        true => Judgement::Regenerate(fields),
        false => Judgement::Ending(fields),
    })
}

/// The end of a job whose landed commits change `scripts/` or `.workflow-manager/`. The queries check the
/// scripts only against a committed file, which the same commits may have changed, so the first query
/// would run what was landed. `None` when nothing landed, or nothing of that kind.
fn landing_gate_before_queries(
    record: &Value,
    root: &Path,
    interrupts: &Interrupts,
) -> Result<Option<Fields>> {
    if !is_text(below(record, "codex_carry", "stage")?, "done") {
        return Ok(None);
    }
    let of_block = |key| {
        let value = below(record, "codex_carry", key)?;
        value.py_str().map_err(JobError::Raised)
    };
    let role = of_block("role")?;
    if !lands_commits(&role) {
        return Ok(None);
    }
    let base = of_block("base_commit")?;
    let head = current_head(root, interrupts)?;
    let landed = Landed {
        base: &base,
        head: head.as_deref(),
    };
    let Err(error) = check_landing(root, landed, interrupts) else {
        return Ok(None);
    };
    let why = generator_stop(error)?;
    let mut fields = unasked(record)?;
    let Some(mut ended) = gate_fields(&fields, record, root, &why, interrupts)? else {
        let observed = match field(&fields, "observed_phase_after") {
            Value::Str(phase) => phase.clone(),
            _ => String::new(),
        };
        let more = vec![("detail", Value::Str(why.detail))];
        let evidence = failure_evidence(why.cause.name(), &observed, &Value::None, more);
        set(&mut fields, "reconciliation_evidence", evidence);
        return Ok(Some(fields));
    };
    let block = refused_block(generator_stage(&role)?, &why, Vec::new());
    set(&mut ended, "regeneration", block);
    let seq = record.get("event_seq").cloned().unwrap_or(Value::None);
    set(&mut ended, "event_seq", seq);
    Ok(Some(ended))
}

/// A file of the work item's folder in the managed repository.
fn item_file(work_item_id: &str, rel: &str) -> String {
    format!("{ITEM_ROOT}/{work_item_id}/{rel}")
}

/// The content of a file; `None` when it is not there, or is not one that a carry would read.
fn content(root: &Path, rel: &str) -> Result<Option<Vec<u8>>> {
    match read_member(root, rel) {
        Ok(member) => Ok(member.map(|member| member.data)),
        Err(CarryStop::Refused(_)) => Ok(None),
        Err(CarryStop::Raised(error)) if error.is_a("OSError") || error.is_a("ValueError") => {
            Ok(None)
        }
        Err(stop) => Err(carry_stop(stop)),
    }
}

/// The `plan_revision:` of the managed `current/MANIFEST.md`; `None` without such a file, such a line or a
/// number in it.
fn manifest_plan_revision(root: &Path, work_item_id: &str) -> Result<Option<Num>> {
    let Some(data) = content(root, &item_file(work_item_id, "current/MANIFEST.md"))? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&data);
    let lines = splitlines(&text, false);
    let value = lines
        .into_iter()
        .find_map(|line| line.strip_prefix("plan_revision:"));
    let Some(value) = value else {
        return Ok(None);
    };
    let value = py_strip(value);
    if value.is_empty() || !value.chars().all(is_digit) {
        return Ok(None);
    }
    // A digit like a superscript two is no number for Python's `int`.
    let digits = int_of_digits(value).map_err(|text| python_error("ValueError", text))?;
    Ok(Some(Num::Int(digits)))
}

/// The work item's entry of the managed state file, `None` when it cannot be read.
fn carried_out_entry(root: &Path, work_item_id: &str) -> Result<Option<Value>> {
    let Some(data) = content(root, STATE_PATH)? else {
        return Ok(None);
    };
    let state = loads_bytes(&data).ok();
    let entry = state
        .as_ref()
        .and_then(|state| state.get("work_items")?.get(work_item_id));
    Ok(entry.filter(|it| matches!(it, Value::Dict(_))).cloned())
}

/// The plan revision of an entry, when it is an integer.
fn plan_revision(entry: Option<&Value>) -> Option<Num> {
    match entry?.get("plan_revision") {
        Some(Value::Int(revision)) => Some(Num::Int(revision.clone())),
        _ => None,
    }
}

/// Whether nothing at all has the name.
fn is_absent(root: &Path, rel: &str) -> bool {
    let found = py_join(root, Path::new(rel)).symlink_metadata();
    matches!(found, Err(error) if is_not_found(&error))
}

/// Whether the Workflow's `invalid` for a plan role is exactly the result of a bundle that is older than the
/// carried plan: every member is written, the bundle is the one reason, its manifest has an older plan
/// revision, and the plan is bound at the new one and not rejected. Only files are read.
fn is_expected_stale_bundle(fields: &Fields, record: &Value, root: &Path) -> Result<bool> {
    let block = match record.get("codex_carry") {
        Some(block @ Value::Dict(_)) => block,
        _ => return Ok(false),
    };
    let is = |key, wanted| is_text(block.get(key).unwrap_or(&Value::None), wanted);
    if !is("role", APPLY_PLAN_REVIEW)
        || !is("stage", "done")
        || !not_written(block, root).map_err(carry_stop)?.is_empty()
    {
        return Ok(false);
    }
    let evidence = field(fields, "reconciliation_evidence");
    let observed = field(fields, "observed_phase_after").py_str();
    let observed = observed.map_err(JobError::Raised)?;
    let expected = format!("{observed} with plan_review_publication_status {BUNDLE_UNVERIFIED}");
    let is_only_reason = matches!(evidence.get("invalid_reasons"), Some(Value::List(reasons))
        if matches!(reasons.as_slice(), [reason]
            if reason.get("code") == Some(&string(PLAN_NOT_BOUND_CODE))
                && reason.get("text") == Some(&string(expected))));
    let reason = evidence.get("reason");
    if reason != Some(&string(RECONCILE_INVALID_REASON)) || !is_only_reason {
        return Ok(false);
    }
    let work_item_id = text_of(record, "work_item_id")?;
    let entry = carried_out_entry(root, &work_item_id)?;
    let manifest = manifest_plan_revision(root, &work_item_id)?;
    let (Some(entry), Some(manifest)) = (entry, manifest) else {
        return Ok(false);
    };
    let Some(revision) = plan_revision(Some(&entry)) else {
        return Ok(false);
    };
    if manifest.compare(&revision) != Some(std::cmp::Ordering::Less)
        || !is_absent(root, &item_file(&work_item_id, "REJECTED"))
    {
        return Ok(false);
    }
    let binding = entry.get("plan_review_binding");
    let binding = binding.unwrap_or(&Value::None);
    let bound = binding.get("bound").and_then(|it| it.get("plan_revision"));
    Ok(binding.get("status") == Some(&string("BOUND")) && bound == Some(&revision.into()))
}

/// Whether the record shows a run of the generator that was cut off, and the Workflow's `invalid` is what
/// it leaves: the generator replaces `current/` before the archive. For the plan role that is a manifest
/// that is missing, or already at the new revision, and no rejected plan; any other shape is another
/// fault. The other roles have no revision to compare.
fn is_interrupted_publication(fields: &Fields, record: &Value, root: &Path) -> Result<bool> {
    let stage = record.get("regeneration").and_then(|it| it.get("stage"));
    let is_in_flight =
        matches!(stage, Some(Value::Str(stage)) if IN_FLIGHT.contains(&stage.as_str()));
    let reason = field(fields, "reconciliation_evidence").get("reason");
    if !is_in_flight || reason != Some(&string(RECONCILE_INVALID_REASON)) {
        return Ok(false);
    }
    if !is_text(below(record, "codex_carry", "role")?, APPLY_PLAN_REVIEW) {
        return Ok(true);
    }
    let work_item_id = text_of(record, "work_item_id")?;
    if !is_absent(root, &item_file(&work_item_id, "REJECTED")) {
        return Ok(false);
    }
    let Some(manifest) = manifest_plan_revision(root, &work_item_id)? else {
        return Ok(is_absent(
            root,
            &item_file(&work_item_id, "current/MANIFEST.md"),
        ));
    };
    let entry = carried_out_entry(root, &work_item_id)?;
    let revision = plan_revision(entry.as_ref());
    Ok(revision
        .is_some_and(|revision| manifest.compare(&revision) == Some(std::cmp::Ordering::Equal)))
}
