//! Port of `controller/pr_report.py`: what the reporter sends about a pull request, and when it waits.
use workflow_core::pyfmt::py_upper;

use crate::pynum::Num;
use crate::value::{loads, LoadsError, Value};
use workflow_core::errors::WorkflowError;

/// Action requesting a pull-request report.
pub const REPORT_ACTION_ID: &str = "pr.review.external";

/// Fact kind accepted at the report gate.
pub const REPORT_SATISFIED_BY: &str = "pr_review_result";

/// Gate row waiting for evidence.
pub const ROW_EVIDENCE_NEEDED: &str = "38f";

/// Gate row waiting for approval.
pub const ROW_APPROVAL_NEEDED: &str = "38g";

/// Gate rows where the reporter acts.
pub const REPORT_ROWS: &[&str] = &[ROW_EVIDENCE_NEEDED, ROW_APPROVAL_NEEDED];

/// Requirement naming successful continuous integration.
pub const CI_GREEN_REQUIREMENT: &str = "ci_green";

/// Kind used for reporter jobs.
pub const JOB_KIND: &str = "pr_report";

/// Forge provider recorded in evidence.
pub const FORGE_SOURCE: &str = "github";

/// Fixed query used to collect pull requests.
pub const FORGE_QUERY_NAME: &str = "pr-list-v1";

/// Program fetching evidence.
pub const FETCHED_BY_NAME: &str = "workflow-controller";

/// A full page makes selection undecidable.
pub const PAGE_LIMIT: usize = 200;

/// Successful report outcome.
pub const REPORTED: &str = "reported";

/// Duplicate report outcome.
pub const UNCHANGED: &str = "unchanged";

/// Waiting for checks outcome.
pub const PENDING: &str = "pending";

/// Unavailable forge outcome.
pub const FORGE_UNAVAILABLE: &str = "forge_unavailable";

/// Missing pull request outcome.
pub const NO_PULL_REQUEST: &str = "no_pull_request";

/// Refused report outcome.
pub const REFUSED: &str = "refused";

/// Stale report outcome.
pub const STALE: &str = "stale";

/// All possible reporter outcomes.
pub const OUTCOMES: &[&str] = &[
    REPORTED,
    UNCHANGED,
    PENDING,
    FORGE_UNAVAILABLE,
    NO_PULL_REQUEST,
    REFUSED,
    STALE,
];

/// Gate code for duplicate evidence.
pub const GATE_UNCHANGED: &str = "pr_report_unchanged";

/// Gate code for unfinished checks.
pub const GATE_CHECKS_PENDING: &str = "pr_checks_pending";

/// Gate code for a missing pull request.
pub const GATE_NO_PULL_REQUEST: &str = "pr_report_no_pull_request";

/// Gate code for an unavailable forge.
pub const GATE_FORGE_UNAVAILABLE: &str = "pr_report_forge_unavailable";

/// Gate code for refused evidence.
pub const GATE_REFUSED: &str = "pr_report_refused";

/// Gate code for stale evidence.
pub const GATE_STALE: &str = "pr_report_stale";

/// A conclusion in this set establishes a standing objection.
const _FAILED_CONCLUSIONS: &[&str] = &[
    "ACTION_REQUIRED",
    "CANCELLED",
    "ERROR",
    "FAILURE",
    "STALE",
    "STARTUP_FAILURE",
    "TIMED_OUT",
];

/// These statuses leave a check unfinished.
const _PENDING_STATUSES: &[&str] = &["IN_PROGRESS", "PENDING", "QUEUED", "REQUESTED", "WAITING"];

/// The gate's stop text starts its first requirement after this phrase.
const _ENTRY_PREAMBLE: &str = "pull-request fact: ";

fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&Value::None)
}

fn truth(v: &Value) -> bool {
    match v {
        Value::None => false,
        Value::Bool(b) => *b,
        Value::Int(n) => n != "0",
        Value::Float(x) => *x != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::List(x) => !x.is_empty(),
        Value::Dict(x) => !x.is_empty(),
        Value::Temporal(_) => true,
    }
}

fn text(v: &Value) -> Result<String, WorkflowError> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        _ => v.py_repr(),
    }
}

fn is(v: &Value, s: &str) -> bool {
    matches!(v, Value::Str(x) if x == s)
}

fn strv(s: &str) -> Value {
    Value::Str(s.to_owned())
}

/// Choose the approved commit or the implementation head.
pub fn anchor_commit(
    approval: Option<&Value>,
    head: Option<&Value>,
) -> Result<Option<String>, WorkflowError> {
    if let Some(a @ Value::Dict(_)) = approval {
        let commit = get(a, "reviewed_content_commit");
        if truth(commit) && truth(get(a, "approved_review_content_id")) {
            return text(commit).map(Some);
        }
    }
    match head {
        Some(v) if truth(v) => text(v).map(Some),
        _ => Ok(None),
    }
}

/// Hash the exact UTF-8 output supplied by the forge.
pub fn raw_sha256(raw: &str) -> String {
    workflow_core::pyfmt::digest::sha256_hex(raw.as_bytes())
}

/// Build evidence with its provenance and digest.
pub fn forge_block(
    repository: &str,
    queried_commit: &str,
    raw: &str,
    fetched_at: &str,
    version: &str,
) -> Value {
    Value::Dict(vec![
        ("source".into(), strv(FORGE_SOURCE)),
        ("query".into(), strv(FORGE_QUERY_NAME)),
        ("repository".into(), strv(repository)),
        ("queried_commit".into(), strv(queried_commit)),
        ("fetched_at".into(), strv(fetched_at)),
        (
            "fetched_by".into(),
            Value::Dict(vec![
                ("name".into(), strv(FETCHED_BY_NAME)),
                ("version".into(), strv(version)),
            ]),
        ),
        ("raw".into(), strv(raw)),
        ("raw_sha256".into(), Value::Str(raw_sha256(raw))),
    ])
}

/// Wrap forge evidence with the reporting job reference.
pub fn input_document(block: &Value, run_ref: &str) -> Value {
    Value::Dict(vec![
        ("forge".into(), block.clone()),
        ("run_ref".into(), strv(run_ref)),
    ])
}

/// Decode a list of objects, preserving reader limitations as errors.
pub fn records_of(raw: &str) -> Result<Option<Vec<Value>>, LoadsError> {
    match loads(raw) {
        Ok(Value::List(records)) if records.iter().all(|r| matches!(r, Value::Dict(_))) => {
            Ok(Some(records))
        }
        Ok(_) | Err(LoadsError::Decode(_) | LoadsError::Value(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Select the only open pull request or the newest numbered closed one.
pub fn selected_record(records: &[Value]) -> Option<&Value> {
    if records.is_empty() || records.len() >= PAGE_LIMIT {
        return None;
    }
    let mut open = records.iter().filter(|r| is(get(r, "state"), "OPEN"));
    if let Some(first) = open.next() {
        return if open.next().is_none() {
            Some(first)
        } else {
            None
        };
    }
    let mut best: Option<(&Value, Num)> = None;
    for r in records {
        let Value::Int(n) = get(r, "number") else {
            return None;
        };
        let n = Num::Int(n.clone());
        if best
            .as_ref()
            .is_none_or(|(_, b)| n.compare(b) == Some(std::cmp::Ordering::Greater))
        {
            best = Some((r, n));
        }
    }
    best.map(|(r, _)| r)
}

/// Classify check rollup entries using the Workflow's fail-closed rule.
pub fn checks_state(rollup: &Value) -> Result<Option<&'static str>, WorkflowError> {
    let entries = match rollup {
        Value::List(items) => items.as_slice(),
        _ => &[],
    };
    let mut failing = false;
    let mut pending = false;
    for entry in entries {
        if !matches!(entry, Value::Dict(_)) {
            return Ok(None);
        }
        let c = get(entry, "conclusion");
        let s = get(entry, "state");
        let conclusion = if truth(c) {
            text(c)?
        } else if truth(s) {
            text(s)?
        } else {
            String::new()
        };
        let status_value = get(entry, "status");
        let status = if truth(status_value) {
            text(status_value)?
        } else {
            String::new()
        };
        let conclusion = py_upper(&conclusion);
        let status = py_upper(&status);
        if _FAILED_CONCLUSIONS.contains(&conclusion.as_str()) {
            failing = true;
        } else if _PENDING_STATUSES.contains(&status.as_str())
            || _PENDING_STATUSES.contains(&conclusion.as_str())
            || conclusion == "EXPECTED"
            || conclusion.is_empty()
            || !["", "COMPLETED"].contains(&status.as_str())
        {
            pending = true;
        }
    }
    Ok(Some(if failing {
        "failure"
    } else if pending || entries.is_empty() {
        "pending"
    } else {
        "success"
    }))
}

/// Wait decision and whether the selected pull request has no checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Wait {
    pub applies: bool,
    pub empty: bool,
}

/// Decision to report immediately.
pub const NO_WAIT: Wait = Wait {
    applies: false,
    empty: false,
};

/// Find a CI requirement at the beginning of a stop-text entry.
pub fn names_ci_green(reason_text: Option<&str>) -> bool {
    let text = reason_text.unwrap_or("");
    text.match_indices("ci_green: ")
        .any(|(i, _)| i == 0 || text[..i].ends_with(_ENTRY_PREAMBLE) || text[..i].ends_with("; "))
}

/// Decide whether unfinished checks should delay a report.
pub fn pending_checks(raw: &str, row: Option<&str>, reason_text: &str) -> Result<Wait, String> {
    if row != Some(ROW_EVIDENCE_NEEDED) || !names_ci_green(Some(reason_text)) {
        return Ok(NO_WAIT);
    }
    let Some(records) = records_of(raw).map_err(|e| e.to_string())? else {
        return Ok(NO_WAIT);
    };
    let Some(record) = selected_record(&records) else {
        return Ok(NO_WAIT);
    };
    let rollup = get(record, "statusCheckRollup");
    if checks_state(rollup).map_err(|e| e.to_string())? != Some("pending")
        || is(get(record, "reviewDecision"), "CHANGES_REQUESTED")
    {
        return Ok(NO_WAIT);
    }
    Ok(Wait {
        applies: true,
        empty: !matches!(rollup, Value::List(items) if !items.is_empty()),
    })
}

/// Compare fresh output against the previous report digest.
pub fn is_unchanged(raw: &str, last_reported_sha: Option<&str>) -> bool {
    last_reported_sha.is_some_and(|s| raw_sha256(raw) == s)
}

/// Explain why a report is waiting for checks.
pub fn pending_text(wait: Wait, deadline_note: &str) -> String {
    let what = if wait.empty {
        "no checks reported"
    } else {
        "checks pending"
    };
    format!("the pull request has {what} and the Workflow's gate awaits {CI_GREEN_REQUIREMENT}; nothing is reported until they finish{deadline_note}")
}
