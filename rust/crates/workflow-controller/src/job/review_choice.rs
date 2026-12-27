//! Choose a review at an external gate and read evidence of earlier refusals.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::{
    dict, stored_job_records, string, JobError, Result, REVIEW_DISTINCT_MODEL_CODE, REVIEW_KIND,
};
use crate::decision::Decision;
use crate::protocol::{self, Digests};
use crate::protocol_decision::Repo;
use crate::review;
use crate::review_mode::{self, Choice, Kind, Signal, Stage};
use crate::routing::RoutingOptions;
use crate::value::{dict_from_pairs, Value};

/// Identify the stage and verdict kind of an external gate a review can courier.
pub fn external_review_stage(decision: &Decision) -> Option<(Stage, &'static str)> {
    let info = decision.protocol.as_ref()?;
    if info.disposition != "external_gate" {
        return None;
    }
    let (stage, kind) = match info.action_id.as_deref()? {
        "plan.review.external" => (Stage::Plan, protocol::VERDICT_KINDS[0]),
        "implementation.review.external" => (Stage::Implementation, protocol::VERDICT_KINDS[1]),
        _ => return None,
    };
    let spec = review::stage(stage.name()).ok()?;
    match info.document.get("snapshot")?.get("phase") {
        Some(Value::Str(phase)) if phase == spec.phase => Some((stage, kind)),
        _ => None,
    }
}

/// Copy the script digests retained at admission, when present.
pub fn admitted_digests(repo: &Repo) -> Option<Digests> {
    repo.script_digests.cloned()
}

/// Read the policy signal from the Workflow's verification checks.
pub fn review_mode_signal(repo: &Repo, interrupts: &Interrupts) -> Result<Option<Signal>> {
    let digests = admitted_digests(repo);
    let options = protocol::Options {
        expected_digests: digests.as_ref(),
        ..protocol::Options::new(interrupts)
    };
    match protocol::verify(repo.root, options) {
        Ok(health) => Ok(review_mode::signal_of_checks(&health.checks)),
        Err(JobError::Refused(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Effective review settings and the routing used to find the workers' providers.
pub struct ReviewOptions<'a> {
    pub mode: &'a str,
    pub source: &'a str,
    pub reviewer: Option<&'a str>,
    pub routes: &'a RoutingOptions,
}

/// Choose what to do at an external review gate.
pub fn choose_review(
    repo: &Repo,
    decision: &Decision,
    options: &ReviewOptions<'_>,
    interrupts: &Interrupts,
) -> Result<Option<((Stage, &'static str), Choice)>> {
    let Some(target) = external_review_stage(decision) else {
        return Ok(None);
    };
    let ReviewOptions {
        mode,
        reviewer,
        routes,
        ..
    } = *options;
    let workers = review_mode::worker_families(routes)?;
    let signal = if review_mode::needs_signal(mode, reviewer, Some(&workers))? {
        review_mode_signal(repo, interrupts)?
    } else {
        None
    };
    let mut choice =
        review_mode::choose(mode, reviewer, target.0, signal.as_ref(), Some(&workers))?;
    if choice.kind == Kind::Refused && workers.len() > 1 {
        choice.reason = review_mode::mixed_lane_reason(routes, reviewer, target.0)?;
    }
    Ok(Some((target, choice)))
}

pub(crate) fn sticky_stop_message(mode: &str, stage: Stage) -> String {
    format!("The last same-provider review of this stage was refused by the Workflow for the distinct-model rule \
      and neither the state nor the policy signal has changed, so no review is paid for twice. {}",
      review_mode::remedies(mode, stage))
}

/// Describe the next review choice, including an earlier refusal that still applies.
pub fn review_mode_report(
    runtime_root: &Path,
    repo: &Repo,
    work_item_id: Option<&str>,
    decision: &Decision,
    options: &ReviewOptions<'_>,
    interrupts: &Interrupts,
) -> Result<Option<Value>> {
    let Some(((stage, _), mut choice)) = choose_review(repo, decision, options, interrupts)? else {
        return Ok(None);
    };
    if let Some(signal) = choice.signal.as_ref().filter(|_| choice.lowered) {
        let identity = decision
            .protocol
            .as_ref()
            .and_then(|info| info.state_identity.as_deref());
        if sticky_review_stop(
            runtime_root,
            repo.root,
            work_item_id,
            stage,
            identity,
            signal.key(stage),
        ) {
            choice.kind = Kind::Refused;
            choice.harness = None;
            choice.lowered = false;
            choice.reason = sticky_stop_message(options.mode, stage);
        }
    }
    let mut report = vec![
        ("mode", string(options.mode)),
        ("source", string(options.source)),
        ("stage", string(stage.name())),
        ("choice", string(choice.kind.name())),
        ("harness", choice.harness.map_or(Value::None, string)),
        ("lowered", Value::Bool(choice.lowered)),
    ];
    if choice.kind == Kind::Refused {
        report.push(("reason", string(choice.reason)));
    }
    Ok(Some(dict(report)))
}

/// Stop if the latest review was refused under the same state and policy signal.
pub fn sticky_review_stop(
    runtime_root: &Path,
    target_root: &Path,
    work_item_id: Option<&str>,
    stage: Stage,
    state_identity: Option<&str>,
    signal_key: (&str, bool, bool, bool),
) -> bool {
    let (Some(work_item_id), Some(state_identity)) = (work_item_id, state_identity) else {
        return false;
    };
    let repo = string(path_text(target_root));
    let item = string(work_item_id);
    let kind = string(REVIEW_KIND);
    let records = stored_job_records(runtime_root);
    let latest = records
        .iter()
        .rev()
        .filter_map(|record| {
            if record.get("kind") != Some(&kind)
                || record.get("target_repo") != Some(&repo)
                || record.get("work_item_id") != Some(&item)
            {
                return None;
            }
            let (Some(Value::Str(created_at)), Some(Value::Str(job_id))) =
                (record.get("created_at"), record.get("job_id"))
            else {
                return None;
            };
            Some(((created_at, job_id), record))
        })
        .max_by_key(|(key, _)| *key);
    let Some((_, record)) = latest else {
        return false;
    };
    let (status, lowered, label, other) = signal_key;
    let signal = Value::List(vec![
        string(status),
        Value::Bool(lowered),
        Value::Bool(label),
        Value::Bool(other),
    ]);
    let review = record.get("review").unwrap_or(&Value::None);
    let evidence = record
        .get("reconciliation_evidence")
        .unwrap_or(&Value::None);
    evidence.get("code") == Some(&string(REVIEW_DISTINCT_MODEL_CODE))
        && review.get("stage") == Some(&string(stage.name()))
        && review.get("state_identity") == Some(&string(state_identity))
        && review.get("signal_key") == Some(&signal)
}

fn list_field(result: &Value, key: &str) -> Value {
    match result.get(key) {
        Some(value @ Value::List(_)) => value.clone(),
        _ => Value::List(Vec::new()),
    }
}

/// Copy the verdicts, subagent usage and any telemetry obtained by the harness.
pub fn obtained(result: &Value) -> Value {
    let mut fields = vec![
        ("verdicts", list_field(result, "verdicts")),
        ("subagents", list_field(result, "subagents")),
    ];
    if let Some(telemetry @ Value::Dict(_)) = result.get("telemetry") {
        fields.push(("telemetry", telemetry.clone()));
    }
    dict(fields)
}

/// Set the recorded disposition of each verdict the harness marked as returned.
pub fn with_disposition(common: &Value, disposition: &str) -> Value {
    let mut verdicts = list_field(common, "verdicts");
    if let Value::List(entries) = &mut verdicts {
        for entry in entries {
            if let Value::Dict(fields) = entry {
                for (key, value) in fields {
                    if key == "disposition"
                        && matches!(value, Value::Str(label) if label == "returned")
                    {
                        *value = string(disposition);
                    }
                }
            }
        }
    }
    let mut fields = match common {
        Value::Dict(fields) => fields.clone(),
        _ => Vec::new(),
    };
    fields.push(("verdicts".to_owned(), verdicts));
    dict_from_pairs(fields)
}
