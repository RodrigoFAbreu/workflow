//! What a job record holds, and how it is written.
//!
//! A record is a dict, one file `jobs/<job_id>.json`. A changed record keeps every field that this
//! Controller does not know, in its place.

use std::path::Path;

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::path_text;

use super::{dict, string, strings, Result, SCHEMA_VERSION};
use crate::decision::{phase_to_wire, Action, Decision, HumanGate, Phase, ProtocolInfo};
use crate::identity::{runtime_record, ControllerIdentity};
use crate::managed_repo::ManagedRepository;
use crate::pynum::Num;
use crate::runtime::{self, random_hex, Raised};
use crate::value::{dumps_with, DumpOptions, Value};
use crate::worker::WorkerResult;
use crate::workflow_contract;

/// The `v` of every line of an event log.
pub(super) const EVENT_LOG_VERSION: i64 = 1;
/// How many characters of the worker's answer a record keeps.
const RESULT_EXCERPT_CHARS: usize = 4000;
/// The fields that a change of the worker's state gives to `worker_state`.
const WORKER_STATE_DETAIL_FIELDS: [&str; 6] = [
    "turns",
    "waiting_on",
    "owned_processes",
    "owned_processes_seen_count",
    "excluded_processes",
    "scan",
];

/// A new id of a job or a run: the time and eight random hexadecimal digits.
pub fn new_job_id(clock: &dyn Clock) -> Result<String, WorkflowError> {
    let time = clock.utc_now_stamp().replace(['-', ':'], "");
    Ok(format!("{time}-{}", random_hex(4)?))
}

pub(super) fn now(clock: &dyn Clock) -> Value {
    string(clock.utc_now_stamp())
}

pub(super) fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

/// `record[key] = value`: a known key keeps its place.
pub(super) fn set(record: &mut Value, key: &str, value: Value) {
    if let Value::Dict(items) = record {
        workflow_contract::set(items, key, value);
    }
}

/// `selected_action`: what the decision wants to run, or why nothing runs.
pub fn selected_action_dict(decision: &Decision) -> Value {
    let action = decision.action.as_ref();
    let addendum = action.and_then(|action| action.task_addendum.as_deref());
    dict(vec![
        ("kind", string("slash_command")),
        (
            "command",
            optional(action.map(|action| action.command.as_str())),
        ),
        ("task_addendum", optional(addendum)),
        ("automatic", Value::Bool(decision.automatic)),
        ("declined", Value::Bool(decision.declined)),
        ("reason", string(&decision.reason)),
        (
            "evidence",
            strings(decision.evidence.iter().map(String::as_str)),
        ),
    ])
}

/// The task that a worker gets: the command, and the addendum below it.
pub fn worker_task(action: &Action) -> String {
    match &action.task_addendum {
        None => action.command.clone(),
        Some(addendum) => format!("{}\n\n{addendum}", action.command),
    }
}

pub fn human_gate_dict(gate: &HumanGate) -> Value {
    dict(vec![
        ("repository", string(&gate.repository)),
        ("work_item_id", gate.work_item_id.clone()),
        ("phase", string(&gate.phase)),
        ("what_is_required", string(&gate.what_is_required)),
        ("artifact_path", optional(gate.artifact_path.as_deref())),
        ("safe_resume_command", string(&gate.safe_resume_command)),
    ])
}

/// The first fields of every record: the job, the Controller that writes it and the target.
/// `work_item_id` is `None` for the step that creates the work item.
pub fn identity_block(
    repo: &ManagedRepository,
    identity: &ControllerIdentity,
    work_item_id: Option<&str>,
    observed_phase: &Phase,
    job_id: &str,
) -> Value {
    dict(vec![
        ("schema_version", Value::int(SCHEMA_VERSION)),
        ("job_id", string(job_id)),
        (
            "controller_generation",
            identity.generation.clone().unwrap_or(Value::None),
        ),
        (
            "controller_source_commit",
            optional(identity.source_commit.as_deref()),
        ),
        (
            "controller_source_tree_digest",
            optional(identity.tree_digest.as_deref()),
        ),
        ("controller_runtime", runtime_record(identity)),
        ("target_repo", string(path_text(&repo.root))),
        ("target_workflow_version", string(&repo.workflow_version)),
        ("work_item_id", optional(work_item_id)),
        (
            "observed_phase_before",
            string(phase_to_wire(observed_phase)),
        ),
    ])
}

/// The `worker` block: how the worker ended, and where its streams are.
pub fn worker_dict(result: &WorkerResult, stdout_path: &str, stderr_path: &str) -> Value {
    let excerpt = match result.field("result") {
        Value::Str(text) => string(text.chars().take(RESULT_EXCERPT_CHARS).collect::<String>()),
        other => other.clone(),
    };
    let field = |name: &'static str| (name, result.field(name).clone());
    let code = result
        .returncode
        .map_or(Value::None, |code| Value::int(code.into()));
    dict(vec![
        field("session_id"),
        ("exit_code", code),
        field("is_error"),
        field("subtype"),
        field("num_turns"),
        field("duration_ms"),
        field("total_cost_usd"),
        field("permission_denials"),
        field("terminal_reason"),
        field("stop_reason"),
        ("result_excerpt", excerpt),
        ("stdout_path", string(stdout_path)),
        ("stderr_path", string(stderr_path)),
        (
            "stream_diagnosis",
            result.stream_diagnosis.clone().unwrap_or(Value::None),
        ),
        (
            "owned_processes_seen",
            result.owned_processes_seen.clone().unwrap_or(Value::None),
        ),
    ])
}

/// Puts a new state of the worker into the record. `since` stays while the state does. The facts
/// of the supervisor, once it ended the session, go to the top level, where [`validate_record`]
/// and a later `resume` read them.
///
/// [`validate_record`]: super::validate_record
pub fn set_worker_state(record: &mut Value, state: &str, details: &Value, clock: &dyn Clock) {
    let previous = record.get("worker_state").cloned().unwrap_or(Value::None);
    let is_same = previous.get("state") == Some(&string(state));
    let since = previous
        .get("since")
        .filter(|since| is_same && since.truthy());
    let mut worker_state = dict(vec![
        ("state", string(state)),
        ("since", since.cloned().unwrap_or_else(|| now(clock))),
    ]);
    for source in [&previous, details] {
        for key in WORKER_STATE_DETAIL_FIELDS {
            if let Some(value) = source.get(key) {
                set(&mut worker_state, key, value.clone());
            }
        }
    }
    set(record, "worker_state", worker_state);
    set(record, "updated_at", now(clock));
    let facts = details.get("supervisor_facts").unwrap_or(&Value::None);
    let offset = details
        .get("ending_offset")
        .or_else(|| facts.get("ending_offset"));
    if let Some(offset) = offset.filter(|offset| !matches!(offset, Value::None)) {
        set(record, "ending_offset", offset.clone());
    }
    for key in [
        "wakeup_overdue_declared_at",
        "command_lifecycle_overdue_declared_at",
        "command_lifecycle_overdue_command_uuid",
    ] {
        if let Some(fact) = facts.get(key).filter(|fact| !matches!(fact, Value::None)) {
            set(record, key, fact.clone());
        }
    }
    if let Some(settled) = facts.get("settled_wakeups").filter(|ids| ids.truthy()) {
        set(record, "settled_wakeups", settled.clone());
    }
}

/// The name of the event for a state of the worker.
pub fn worker_state_event(state: &str) -> String {
    format!("worker_{}", state.to_lowercase())
}

/// The short details of that event. `record` is the changed one; `state_changed` is false when only
/// what the worker owns or waits for changed.
pub fn worker_state_event_details(record: &Value, details: &Value, state_changed: bool) -> Value {
    let waiting_on = details.get("waiting_on").unwrap_or(&Value::None);
    let items = |value: Option<&Value>| match value {
        Some(Value::List(items)) => items.clone(),
        _ => Vec::new(),
    };
    let field = |item: &Value, key: &str| item.get(key).cloned().unwrap_or(Value::None);
    let fields = |list: &str, key: &str| {
        let items = items(waiting_on.get(list));
        Value::List(items.iter().map(|item| field(item, key)).collect())
    };
    let wakeups = items(waiting_on.get("wakeups"));
    let wakeup = |item: &Value| {
        dict(vec![
            ("tool_use_id", field(item, "tool_use_id")),
            ("state", field(item, "state")),
        ])
    };
    let owned = items(details.get("owned_processes")).len();
    let mut compact = dict(vec![
        ("state_changed", Value::Bool(state_changed)),
        ("turns", field(details, "turns")),
        ("tasks", fields("tasks", "task_id")),
        ("wakeups", Value::List(wakeups.iter().map(wakeup).collect())),
        (
            "command_lifecycles",
            fields("command_lifecycles", "command_uuid"),
        ),
        ("owned_processes", Value::Int(owned.to_string())),
    ]);
    if let Some(offset) = record.get("ending_offset") {
        if !matches!(offset, Value::None) {
            set(&mut compact, "ending_offset", offset.clone());
        }
    }
    compact
}

/// Writes the record to `jobs/<job_id>.json` and then `event`, with `details`, as a line to
/// `jobs/<job_id>/events.jsonl`.
///
/// `event_seq` goes up by one, from the record alone. An error is one of the record's write: then
/// the file, the log and `record` are as before. The line is best-effort: a lost one is a gap in
/// the numbers.
///
/// A Ctrl-C is not looked at in here, so it never comes between the record and its event.
pub fn persist(
    runtime_root: &Path,
    job_id: &str,
    record: &mut Value,
    event: &str,
    details: &Value,
    clock: &dyn Clock,
) -> Result<()> {
    let last = event_seq(record).unwrap_or_else(|| Num::from(0));
    let seq = Value::from(last.add(&Num::from(1)).map_err(Raised::Exception)?);
    let mut next = record.clone();
    set(&mut next, "event_seq", seq.clone());
    runtime::write_json(runtime_root, format!("jobs/{job_id}.json"), &next)?;
    *record = next;
    let line = event_line(seq, ("job_id", job_id), event, details, clock);
    let log = format!("jobs/{job_id}/events.jsonl");
    runtime::append_jsonl_best_effort(runtime_root, log, &line);
    Ok(())
}

/// A line of the event log of a job or a run.
pub(super) fn event_line(
    seq: Value,
    (key, id): (&str, &str),
    event: &str,
    details: &Value,
    clock: &dyn Clock,
) -> Value {
    let mut line = dict(vec![
        ("v", Value::int(EVENT_LOG_VERSION)),
        ("seq", seq),
        ("at", now(clock)),
        (key, string(id)),
        ("event", string(event)),
    ]);
    if let Value::Dict(details) = details {
        for (key, value) in details {
            set(&mut line, key, value.clone());
        }
    }
    line
}

/// The number of the record's last event: a positive integer. Anything else counts as none, so the
/// numbers start again.
pub fn event_seq(record: &Value) -> Option<Num> {
    match record.get("event_seq") {
        Some(Value::Int(seq)) if seq != "0" && !seq.starts_with('-') => Some(Num::Int(seq.clone())),
        _ => None,
    }
}

/// The event under which a job's end is written.
pub fn final_event(status: &str) -> String {
    status.to_lowercase()
}

/// The details of the event `reconciled`.
pub fn reconciled_details(record: &Value) -> Value {
    let code = record
        .get("reconciliation_evidence")
        .and_then(|evidence| evidence.get("code"));
    dict(vec![
        (
            "status",
            record.get("status").cloned().unwrap_or(Value::None),
        ),
        ("code", code.cloned().unwrap_or(Value::None)),
    ])
}

/// The `protocol_gate` block of a gate: the Workflow's answer, and the Controller's own code when
/// it made the gate itself. `None` for a decision with neither.
pub fn protocol_gate_block(decision: &Decision) -> Option<Value> {
    let info = decision.protocol.as_ref();
    if info.is_none() && decision.gate_code.is_none() {
        return None;
    }
    let of = |read: fn(&ProtocolInfo) -> Option<&str>| optional(info.and_then(read));
    let reason = info
        .and_then(|info| info.document.get("reason"))
        .and_then(|reason| reason.get("code"));
    let reason_code = match reason {
        Some(Value::Str(code)) => string(code),
        _ => Value::None,
    };
    Some(dict(vec![
        ("row", of(|info| Some(&info.row))),
        ("disposition", of(|info| Some(&info.disposition))),
        ("action_id", of(|info| info.action_id.as_deref())),
        ("reason_code", reason_code),
        ("code", optional(decision.gate_code.as_deref())),
    ]))
}

/// The `protocol` block: the answer that the job was started from, and the release and the scripts
/// that gave it. `decided_ns` is the time in nanoseconds; `reconcile` is filled at the job's end.
pub fn protocol_block(info: &ProtocolInfo, decided_ns: u64) -> Result<Value> {
    let document = dumps_with(&info.document, &DumpOptions::COMPACT_SORTED);
    let document = document.map_err(Raised::Exception)?;
    let digests = info.script_digests.iter().flatten();
    let digests = digests
        .map(|(path, digest)| (path.clone(), string(digest)))
        .collect();
    Ok(dict(vec![
        ("decision", info.document.clone()),
        ("envelope_digest", string(sha256_hex(document.as_bytes()))),
        ("action_id", optional(info.action_id.as_deref())),
        ("state_identity", optional(info.state_identity.as_deref())),
        ("workflow_release", optional(info.release.as_deref())),
        (
            "protocol_version",
            optional(info.protocol_version.as_deref()),
        ),
        ("script_sha256", Value::Dict(digests)),
        ("decided_ns", Value::Int(decided_ns.to_string())),
        ("reconcile", Value::None),
    ]))
}

/// The `branch_binding` block: the branch of a bound job and its tip before the step.
pub fn branch_binding_block(binding: &Value, pre_step_tip: Option<&str>) -> Value {
    let field = |key| binding.get(key).cloned().unwrap_or(Value::None);
    dict(vec![
        ("work_item_id", field("work_item_id")),
        ("branch", field("branch")),
        ("pre_step_tip", optional(pre_step_tip)),
    ])
}
