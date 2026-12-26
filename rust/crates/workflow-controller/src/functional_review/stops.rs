//! The step's own names, and the text of each of its stops: what the step did, why it stopped and
//! what a person can do.

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_repr_str;

use super::prompt::RefusedPattern;
use super::{
    GATE_CHECKLIST_UNRECOGNISED, GATE_FLOWS_NOT_RUNNABLE, GATE_ISOLATION_BREACH,
    GATE_RECORDING_REFUSED, GATE_RESULTS_INVALID, GATE_ROUNDS_EXHAUSTED, GATE_TESTED_BYTES_UNBOUND,
    GATE_TESTER_UNAVAILABLE, GATE_UNCHANGED, ROUND_BOUND, SATISFIED_BY, SECTION_TITLE,
};
use crate::value::Value;

/// `selected_action.command` of the step's job records.
pub const JOB_COMMAND: &str = "functional.test";

/// The outcomes of a job record besides [`super::OUTCOMES`].
pub const OUTCOME_UNAVAILABLE: &str = "unavailable";
pub const OUTCOME_BREACH: &str = "isolation_breach";
pub const OUTCOME_UNBOUND: &str = "tested_bytes_unbound";
pub const OUTCOME_INVALID: &str = "results_invalid";
pub const OUTCOME_REFUSED: &str = "recording_refused";
pub const OUTCOME_LIMIT: &str = "limit";
pub const OUTCOME_TIMEOUT: &str = "timeout";
pub const OUTCOME_ERROR: &str = "error";
pub const OUTCOME_INTERRUPTED: &str = "interrupted";
pub const OUTCOME_STALE: &str = "stale";

pub const SETTING_AUTOMATED: &str = "functional.automated";
pub const SETTING_HOST_RERUN: &str = "functional.host_rerun";
/// What a person can do instead of the step.
pub const MANUAL_REMEDY: &str =
    "test the head by hand and record one `functional_evidence` result per flow with the Workflow's protocol script; \
     `settings set functional.automated false` keeps the stop for a person so this step does not run the tester again";

/// Why a flow was not rerun on the host.
pub const NO_BLOCK_REASON: &str = "no well-formed `host-rerun` block";
pub const NO_SETUP_REASON: &str = "the `host-setup` block is not well formed";

/// Whether the Workflow's answer is the gate that the step acts at: satisfied by functional evidence,
/// at an acceptance that is automatic.
pub fn step_applies(document: &Value) -> bool {
    let is = |value: Option<&Value>, text: &str| matches!(value, Some(Value::Str(s)) if s == text);
    let policy = document.get("policy");
    let of_policy = |key: &str| policy.and_then(|policy| policy.get(key));
    is(document.get("satisfied_by"), SATISFIED_BY)
        && is(of_policy("gate"), "acceptance")
        && is(of_policy("mode"), "automatic")
}

/// The lines of the `.gitignore` that are no writable location.
fn refused_text(refused: &[RefusedPattern]) -> String {
    if refused.is_empty() {
        return String::new();
    }
    let listed = refused
        .iter()
        .map(|item| format!("{} ({})", item.pattern, item.reason));
    format!(
        " The patterns of the repository's .gitignore that the sandbox does not make writable: {}.",
        listed.collect::<Vec<_>>().join("; ")
    )
}

/// `str(mapping.get(key))`
fn shown(mapping: &Value, key: &str) -> Result<String, WorkflowError> {
    mapping.get(key).unwrap_or(&Value::None).py_str()
}

/// `mapping[key]`
fn required<'a>(mapping: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    let missing = || WorkflowError::builtin("KeyError", py_repr_str(key));
    mapping.get(key).ok_or_else(missing)
}

fn is_true(mapping: &Value, key: &str) -> bool {
    mapping.get(key).is_some_and(Value::truthy)
}

/// `mapping.get(key) or ()`
fn listed<'a>(mapping: &'a Value, key: &str) -> &'a [Value] {
    match mapping.get(key) {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

/// How a command of a rerun ended; `None` when it did not fail.
fn failed_command(item: &Value) -> Result<Option<String>, WorkflowError> {
    let timed_out = required(item, "timed_out")?.truthy();
    let refused = |ok: &Value| matches!(ok, Value::Bool(false));
    let failed = timed_out
        || *required(item, "status")? != Value::int(0)
        || item.get("ok").is_some_and(refused);
    if !failed {
        return Ok(None);
    }
    let command = required(item, "command")?.py_str()?;
    let status = match item.get("status_text").filter(|text| text.truthy()) {
        Some(text) => text.py_str()?,
        None if timed_out => "timeout".to_owned(),
        None => format!("exit {}", required(item, "status")?.py_str()?),
    };
    Ok(Some(format!("`{command}` {status}")))
}

/// What the rerun on the host did, for the stop of flows that cannot run. `None`: it is off.
pub fn host_rerun_text(report: Option<&Value>) -> Result<String, WorkflowError> {
    let Some(report) = report else {
        return Ok(format!(
            " The host rerun did not run (`{SETTING_HOST_RERUN}` is false, or the step was called without it)."
        ));
    };
    let mut parts = Vec::new();
    if is_true(report, "unavailable") {
        parts.push(shown(report, "unavailable")?);
    }
    for flow in listed(report, "flows") {
        let flow_id = shown(flow, "flow_id")?;
        if !is_true(flow, "rerun") {
            parts.push(format!(
                "{flow_id} was not rerun ({})",
                shown(flow, "reason")?
            ));
        } else if !is_true(flow, "passed") {
            let failed = listed(flow, "commands").iter().map(failed_command);
            let failed: Vec<Option<String>> = failed.collect::<Result<_, _>>()?;
            let failed: Vec<String> = failed.into_iter().flatten().collect();
            let log = shown(flow, "log")?;
            parts.push(format!("{flow_id}: {} (log {log})", failed.join("; ")));
        }
    }
    if parts.is_empty() {
        return Ok(String::new());
    }
    let parts = parts.join("; ");
    Ok(format!(
        " The host rerun (`{SETTING_HOST_RERUN}`) did not pass: {parts}."
    ))
}

/// What to change when a flow was not rerun because a block is missing or not well formed.
pub fn no_block_remedy(report: Option<&Value>) -> String {
    let flows = report.map_or(&[][..], |report| listed(report, "flows"));
    let has = |reason: &str| {
        let is = |found: &Value| matches!(found, Value::Str(text) if text == reason);
        let mut not_rerun = flows.iter().filter(|flow| !is_true(flow, "rerun"));
        not_rerun.any(|flow| flow.get("reason").is_some_and(is))
    };
    let mut parts = Vec::new();
    if has(NO_BLOCK_REASON) {
        parts.push(
            "To let the Controller rerun a flow on the host, give it a `host-rerun` block, opened exactly as \
             ```host-rerun (backticks, lowercase, no other text, at most three spaces of indentation) and closed by \
             a fence; a tilde fence, a different case or extra text after the name, four spaces of indentation, or a \
             fence inside another fence is not a block",
        );
    }
    if has(NO_SETUP_REASON) {
        parts.push(
            "The checklist's `host-setup` block is not well formed: keep one ```host-setup block in the section, \
             opened exactly so, with plain command lines",
        );
    }
    if parts.is_empty() {
        return String::new();
    }
    format!(" {}.", parts.join(". "))
}

/// What the text of a stop names. Each stop uses some of them.
#[derive(Clone, Copy, Debug, Default)]
pub struct StopFacts<'a> {
    pub detail: &'a str,
    /// Some flows of the checklist were recognised.
    pub partial: bool,
    pub head: Option<&'a str>,
    pub job_id: Option<&'a str>,
    /// The sandbox, when it is kept.
    pub sandbox: Option<&'a str>,
    pub rounds: Option<u32>,
    pub recorded: &'a str,
    pub flows: &'a [&'a str],
    pub refused: &'a [RefusedPattern],
    pub host_rerun: Option<&'a Value>,
}

/// The text of the stop `code`. Another code is a `ValueError`.
pub fn gate_text(code: &str, facts: &StopFacts) -> Result<String, WorkflowError> {
    let detail = facts.detail;
    let named = |fact: Option<&str>| fact.unwrap_or("None").to_owned();
    let sandbox = facts.sandbox.filter(|sandbox| !sandbox.is_empty());
    let kept = sandbox.map_or(String::new(), |sandbox| {
        format!(
            " The sandbox is kept at {sandbox} for inspection and is removed when the next functional run starts."
        )
    });
    Ok(match code {
        GATE_CHECKLIST_UNRECOGNISED => {
            let lead = if facts.partial {
                "the functional review checklist is only partly recognised"
            } else {
                "the functional review checklist has no flow the Controller can recognise"
            };
            let detail = if detail.is_empty() { "no flow found" } else { detail };
            format!(
                "{lead} ({detail}): no tester was started and nothing was recorded. The section '{SECTION_TITLE}' of \
                 docs/ACTIVE_MILESTONE.md must carry its flows as table rows whose first cell is a flow label, as \
                 bold labelled paragraphs (`**A. ...`, `**Flow K: ...`), as headings that start with a label or \
                 `Flow`, or as a numbered list, and every item of the shape it uses must be a flow, and a flow that \
                 another shape recognised, or a bold `**Flow` line no shape reads, must lie inside a flow of the \
                 shape used (or, for a table, hold its rows); or set `{SETTING_AUTOMATED}` false to keep the stop for \
                 a person"
            )
        }
        GATE_TESTER_UNAVAILABLE => format!(
            "the functional tester cannot run here ({detail}): nothing was started and nothing was recorded. Install \
             what is missing, or {MANUAL_REMEDY}"
        ),
        GATE_RESULTS_INVALID => format!(
            "the tester's results cannot be used ({detail}): nothing was recorded.{kept} Run again, or {MANUAL_REMEDY}"
        ),
        GATE_ISOLATION_BREACH => format!(
            "the tester run {} reached beyond its sandbox ({detail}): nothing was recorded.{kept} A person must look \
             at what changed before anything is tested again",
            named(facts.job_id)
        ),
        GATE_TESTED_BYTES_UNBOUND => format!(
            "the tested clone no longer matches the candidate at {} ({detail}): nothing was recorded, because the \
             evidence would not be about the candidate.{kept} Run again, or {MANUAL_REMEDY}",
            named(facts.head)
        ),
        GATE_RECORDING_REFUSED => {
            let recorded = Some(facts.recorded).filter(|recorded| !recorded.is_empty());
            format!(
                "the Workflow refused a flow's result ({detail}); results accepted before it stand ({}). Run again, or \
                 {MANUAL_REMEDY}",
                recorded.unwrap_or("none")
            )
        }
        GATE_FLOWS_NOT_RUNNABLE => format!(
            "the flows {} cannot run in the sandbox (no network, no real GitHub, no real model, no PID-namespace \
             launcher (`unshare`), no tool outside the sandbox PATH): their results are recorded as failed with the \
             reason `environment`, no findings were written and the applier was not started ({detail}).{}{}{} Run those \
             flows by hand on the host and record one `functional_evidence` result per flow with the Workflow's \
             protocol script, or change the checklist so they run offline",
            facts.flows.join(", "),
            refused_text(facts.refused),
            host_rerun_text(facts.host_rerun)?,
            no_block_remedy(facts.host_rerun)
        ),
        GATE_ROUNDS_EXHAUSTED => {
            let rounds = facts.rounds.map(|rounds| rounds.to_string());
            format!(
                "the tester has failed {} times for this work item (the bound is {ROUND_BOUND}): no further tester run \
                 is started. To go on, {MANUAL_REMEDY}",
                named(rounds.as_deref())
            )
        }
        GATE_UNCHANGED => format!(
            "the tester already ran at this head and recorded every flow, yet the Workflow still needs functional \
             evidence ({detail}). That is a requirement the checklist cannot satisfy (for example required flows this \
             release does not read); no tester run is repeated"
        ),
        _ => {
            let message = format!("no stop is named {}", py_repr_str(code));
            return Err(WorkflowError::builtin("ValueError", message));
        }
    })
}
