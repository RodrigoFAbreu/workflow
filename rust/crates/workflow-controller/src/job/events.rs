//! What a job record, a gate of the milestone branch and a binding record mean to the user: the
//! events of the notifications. Nothing here writes or sends.
//!
//! An event is a function of the records alone. When it is derived again after a crash it has the
//! same key and the same text, so the server can tell that it is the same one.
//!
//! An `Err` is what Python raises for a damaged record; `notices` then sends nothing for it.

use std::path::Path;

use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os::{py_join, read_text_replace};
use workflow_core::pyfmt::{py_split_ws, splitlines};

use super::files::{review_display, unhashable_key, REVIEW_KIND};
use super::{get, python_error, string, JobError, Result};
use super::{STATUS_FAILED, STATUS_FINISHED, STATUS_GATE_BLOCKED, STATUS_INCOMPLETE};
use crate::decision::{in_set, BRANCH_GATE_PHASE, NO_PHASE_WIRE};
use crate::functional_review;
use crate::milestone_branch::{self, BranchError, Gate};
use crate::notify;
use crate::pr_report;
use crate::protocol_decision;
use crate::pynum::{self, Num};
use crate::review::snapshot::raised;
use crate::telemetry::parse_time;
use crate::value::{loads, Value};

/// The code of a review that the Workflow refused because plan and review had the same model.
pub const REVIEW_DISTINCT_MODEL_CODE: &str = "DistinctReviewerModelsRequired";

/// Checks that are pending for longer than this many seconds are a blocker.
pub const CHECKS_PENDING_LONG_SECONDS: i64 = 4 * 60 * 60;

/// The command that records a review by hand, for each stage.
const REVIEW_MANUAL_COMMANDS: [(&str, &str); 2] = [
    ("plan", "/record-manual-plan-review"),
    ("implementation", "/record-manual-implementation-review"),
];

/// The phases in which an external reviewer has the work item.
const REVIEW_WAIT_PHASES: &[&str] = &[
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
];
const REVIEW_WAIT_ACTIONS: &[&str] = &["plan.review.external", "implementation.review.external"];

/// The Workflow's reasons for a stop that an orchestrator session clears.
const ORCHESTRATOR_HANDLED_REASONS: &[&str] = &["pr_evidence_needed", "functional_evidence_needed"];

/// The stops of a functional test that no waiting clears.
const FUNCTIONAL_BLOCKER_GATES: &[&str] = &[
    functional_review::GATE_UNCHANGED,
    functional_review::GATE_FLOWS_NOT_RUNNABLE,
    functional_review::GATE_ROUNDS_EXHAUSTED,
];

static EMPTY: Value = Value::Dict(Vec::new());

/// One event, before it has the settings of the notifier.
#[derive(Clone, Debug, PartialEq)]
pub struct DerivedEvent {
    pub event_type: &'static str,
    /// Tells this occurrence from every other one of its type. Never an id of one invocation.
    pub ident: String,
    pub title: String,
    /// As the record has it; a text in every record that is not damaged.
    pub work_item: Value,
    pub message: String,
    /// As the record has it.
    pub link: Value,
    /// The type that an older Controller gave the same stop. When the user already has that notice,
    /// this one is not sent.
    pub supersedes: Option<&'static str>,
}

impl DerivedEvent {
    fn new(
        event_type: &'static str,
        ident: String,
        title: String,
        work_item: &Value,
        message: String,
    ) -> Self {
        DerivedEvent {
            event_type,
            ident,
            title,
            work_item: work_item.clone(),
            message,
            link: Value::None,
            supersedes: None,
        }
    }

    fn superseding(self, event_type: &'static str) -> Self {
        DerivedEvent {
            supersedes: Some(event_type),
            ..self
        }
    }

    /// The idempotency key in `repository`.
    pub fn key(&self, repository: &str) -> String {
        notify::idempotency_key(self.event_type, repository, &self.ident)
    }
}

/// The same error of a function that reads the repository or the bindings.
pub(super) fn of_branch(error: BranchError) -> JobError {
    match error {
        BranchError::Refused(error) => JobError::Refused(error),
        BranchError::Raised(error) => JobError::from(raised(error)),
    }
}

/// `str(value)`.
pub(super) fn shown(value: &Value) -> Result<String> {
    value.py_str().map_err(JobError::Raised)
}

/// ` (value)`, or nothing for a value that is false.
fn in_brackets(value: &Value) -> Result<String> {
    Ok(if value.truthy() {
        format!(" ({})", shown(value)?)
    } else {
        String::new()
    })
}

fn is(value: &Value, text: &str) -> bool {
    matches!(value, Value::Str(found) if found == text)
}

fn one_of(value: &Value, texts: &[&str]) -> bool {
    texts.iter().any(|text| is(value, text))
}

/// The dict at `key`, or `None` when something else is there.
fn block<'a>(value: &'a Value, key: &str) -> Result<Option<&'a Value>> {
    Ok(Some(get(value, key)?).filter(|found| matches!(found, Value::Dict(_))))
}

/// `value.get(key) or {}`.
fn or_empty<'a>(value: &'a Value, key: &str) -> Result<&'a Value> {
    let found = get(value, key)?;
    Ok(if found.truthy() { found } else { &EMPTY })
}

/// The first word of the command that the job ran, without its arguments.
pub(super) fn record_command(record: &Value) -> Result<&str> {
    let command = match block(record, "selected_action")? {
        Some(action) => get(action, "command")?,
        None => &Value::None,
    };
    Ok(match command {
        Value::Str(command) => py_split_ws(command).first().copied().unwrap_or(""),
        _ => "",
    })
}

/// The events of a finished job record.
///
/// - `FINISHED`: `step_done`, and what the step meant to the milestone: `milestone_started`,
///   `milestone_planned`, `approval_recorded` or `milestone_accepted`;
/// - `FAILED` and `INCOMPLETE`: `lane_blocked`;
/// - `GATE_BLOCKED`: one event of the gate, by who has to act. The gate of a milestone branch gives
///   none, because its record cannot give the key again: [`derive_branch_gate_event`] does.
///
/// Every other record gives none. `new_work_item_id` is the work item that a first plan created,
/// which its record cannot name.
pub fn derive_job_event(
    record: &Value,
    new_work_item_id: Option<&str>,
) -> Result<Vec<DerivedEvent>> {
    let status = get(record, "status")?;
    let named = get(record, "work_item_id")?;
    let work_item = &if named.truthy() {
        named.clone()
    } else {
        new_work_item_id.map_or(Value::None, string)
    };
    if is(status, STATUS_GATE_BLOCKED) {
        return Ok(gate_event(record, work_item)?.into_iter().collect());
    }
    let job_id = get(record, "job_id")?;
    if !job_id.truthy() {
        return Ok(Vec::new());
    }
    let job_id = shown(job_id)?;
    let is_review = is(get(record, "kind")?, REVIEW_KIND);
    if is(status, STATUS_FINISHED) {
        return finished_events(record, work_item, &job_id, is_review);
    }
    if !one_of(status, &[STATUS_FAILED, STATUS_INCOMPLETE]) {
        return Ok(Vec::new());
    }
    let failed = is(status, STATUS_FAILED);
    let suffix = in_brackets(work_item)?;
    let (title, message) = if is_review {
        let word = if failed { "failed" } else { "stopped" };
        let title = format!("Blocked: the {} review {word}", review_display(record)?);
        (title, review_message(record)?)
    } else {
        let command = record_command(record)?;
        let reason = match block(record, "reconciliation_evidence")? {
            Some(evidence) => in_brackets(get(evidence, "code")?)?,
            None => String::new(),
        };
        let word = ending(failed);
        let title = format!("Blocked: {} {word}", or_job(command));
        (title, format!("{command} {word}{reason}."))
    };
    let title = title + &suffix;
    let event = DerivedEvent::new("lane_blocked", job_id, title, work_item, message);
    Ok(vec![event])
}

fn ending(failed: bool) -> &'static str {
    if failed {
        "failed"
    } else {
        "stopped without completing"
    }
}

fn or_job(command: &str) -> &str {
    if command.is_empty() {
        "job"
    } else {
        command
    }
}

fn finished_events(
    record: &Value,
    work_item: &Value,
    job_id: &str,
    is_review: bool,
) -> Result<Vec<DerivedEvent>> {
    let command = record_command(record)?;
    let before = get(record, "observed_phase_before")?;
    let after = get(record, "observed_phase_after")?;
    let phase = shown(after)?;
    let note = if is_review {
        review_subagent_note(get(record, "review")?)?
    } else {
        String::new()
    };
    let title = format!("Step done: {}{}", or_job(command), in_brackets(work_item)?);
    let message = format!("{command} finished; the work item is now at {phase}.{note}");
    let mut out = vec![DerivedEvent::new(
        "step_done",
        job_id.to_owned(),
        title,
        work_item,
        message,
    )];
    if !work_item.truthy() {
        return Ok(out);
    }
    let item = shown(work_item)?;
    let mut add = |event_type, ident: &str, what: &str, message: String| {
        let title = format!("{what}: {item}");
        let event = DerivedEvent::new(event_type, ident.to_owned(), title, work_item, message);
        out.push(event);
    };
    if command == "/milestone-plan" && is(before, NO_PHASE_WIRE) {
        let message = "The first plan was requested for a new work item.".to_owned();
        add("milestone_started", &item, "Milestone started", message);
    }
    if is(after, "AWAITING_LOCAL_PLAN_REVIEW") {
        let message = format!("{command} produced a plan awaiting review.");
        add(
            "milestone_planned",
            job_id,
            "Plan ready for review",
            message,
        );
    }
    // An approval that the Workflow refused leaves the phase as it was.
    if command == "/satisfy-gate" && before != after {
        let message = format!("{command} recorded the approval; the work item is now at {phase}.");
        add("approval_recorded", job_id, "Approval recorded", message);
    }
    if is(after, "MILESTONE_COMPLETE") {
        let message = "The milestone is complete.".to_owned();
        add("milestone_accepted", &item, "Milestone accepted", message);
    }
    Ok(out)
}

/// The event of a step that a lifecycle gate stopped. Every type has the identity of the gate.
fn gate_event(record: &Value, work_item: &Value) -> Result<Option<DerivedEvent>> {
    let Some(gate) = block(record, "human_gate_pending")? else {
        return Ok(None);
    };
    let phase = get(gate, "phase")?;
    if is(phase, BRANCH_GATE_PHASE) || !work_item.truthy() {
        return Ok(None);
    }
    let required = get(gate, "what_is_required")?;
    let resume = get(gate, "safe_resume_command")?;
    let code = notify::identity(&[required, resume]).map_err(JobError::Raised)?;
    let revision = match block(record, "pre_state")? {
        Some(pre_state) => get(pre_state, "state_revision")?,
        None => &Value::None,
    };
    let item = shown(work_item)?;
    let ident = notify::lifecycle_gate_identity(&item, &shown(phase)?, revision, &code[..16])
        .map_err(JobError::Raised)?;
    let body = format!("{} Next: {}", shown(required)?, shown(resume)?);
    let event = |event_type, title| DerivedEvent::new(event_type, ident, title, work_item, body);
    let blocked = || format!("Blocked: {item}");
    Ok(match pending_checks_wait(record)? {
        // A step that did not wait for the checks ended as it should: nobody has to act.
        Some(false) => None,
        Some(true) if pending_checks_long(record_pending_seconds(record)?) => {
            Some(event("lane_blocked", blocked()))
        }
        Some(true) => {
            let title = checks_wait_title(work_item)?;
            Some(event("checks_wait", title).superseding("lane_blocked"))
        }
        None if disposed_blocked(record)? || functional_blocker(record)? => {
            Some(event("lane_blocked", blocked()))
        }
        None => Some(match review_wait_title(record, &item)? {
            Some(title) => event("review_wait", title).superseding("user_gate"),
            None => match orchestrator_stop(record)? {
                Some(Stop::Wait) => {
                    let title = format!("Waiting: {} ({item})", stop_name(record)?);
                    event("orchestrator_wait", title).superseding("user_gate")
                }
                Some(Stop::Blocked) => event("lane_blocked", blocked()).superseding("user_gate"),
                None => event("user_gate", format!("Your decision is needed: {item}")),
            },
        }),
    })
}

/// A stop that no person has to decide.
enum Stop {
    /// An orchestrator session clears it.
    Wait,
    Blocked,
}

/// Who handles the stop of a protocol gate; `None` when a person decides. A code of the Controller
/// decides alone. Without one, the Workflow's disposition and reason do. A record of an older
/// Controller has not both keys, and gives `None`.
fn orchestrator_stop(record: &Value) -> Result<Option<Stop>> {
    let Some(gate) = block(record, "protocol_gate")? else {
        return Ok(None);
    };
    let (Some(code), Some(reason)) = (gate.get("code"), gate.get("reason_code")) else {
        return Ok(None);
    };
    if !matches!(code, Value::None) {
        if in_set(code, &[protocol_decision::WORKFLOW_UNHEALTHY])? {
            return Ok(Some(Stop::Blocked));
        }
        let handled = is(code, protocol_decision::NO_PROGRESS_REPEATED)
            || (is(code, pr_report::GATE_UNCHANGED)
                && is(get(gate, "row")?, pr_report::ROW_EVIDENCE_NEEDED));
        return Ok(handled.then_some(Stop::Wait));
    }
    let disposition = get(gate, "disposition")?;
    if is(disposition, "blocked") {
        return Ok(Some(Stop::Blocked));
    }
    let waits = is(disposition, "external_gate") && in_set(reason, ORCHESTRATOR_HANDLED_REASONS)?;
    Ok(waits.then_some(Stop::Wait))
}

fn stop_name(record: &Value) -> Result<String> {
    let gate = or_empty(record, "protocol_gate")?;
    for key in ["code", "reason_code"] {
        let name = get(gate, key)?;
        if name.truthy() {
            return shown(name);
        }
    }
    Ok("stop".to_owned())
}

/// The title for a gate that only waits for a reviewer or a tester; `None` when it asks a person.
/// The phase alone never tells.
fn review_wait_title(record: &Value, work_item: &str) -> Result<Option<String>> {
    if let Some(functional) = block(record, "functional")? {
        let code = get(functional, "gate")?;
        let waits = one_of(code, functional_review::FAULT_GATES)
            && !is(code, functional_review::GATE_ISOLATION_BREACH);
        return Ok(if waits {
            Some(format!("Waiting: {} ({work_item})", shown(code)?))
        } else {
            None
        });
    }
    let (Some(protocol), Some(gate)) = (
        block(record, "protocol_gate")?,
        block(record, "human_gate_pending")?,
    ) else {
        return Ok(None);
    };
    let waits = in_set(get(gate, "phase")?, REVIEW_WAIT_PHASES)?
        && matches!(get(protocol, "code")?, Value::None)
        && is(get(protocol, "disposition")?, "external_gate")
        && in_set(get(protocol, "action_id")?, REVIEW_WAIT_ACTIONS)?;
    Ok(waits.then(|| format!("Waiting for the external review: {work_item}")))
}

/// Whether this many pending seconds are too many. An age that is missing or no number is not.
fn pending_checks_long(pending_seconds: &Value) -> bool {
    !matches!(pending_seconds, Value::Bool(_))
        && Num::from_value(pending_seconds)
            .and_then(|age| age.compare(&Num::from(CHECKS_PENDING_LONG_SECONDS)))
            .is_some_and(|order| order.is_gt())
}

/// The seconds from the newest binding event to `now`; `None` without an event or a readable time.
pub fn pending_seconds(events: &[Value], now: Option<&str>) -> Option<i64> {
    let began = parse_time(events.last()?.get("at")?)?;
    let ended = parse_time(&string(now?))?;
    Some((ended.unix_seconds() - began.unix_seconds()).max(0))
}

fn record_pending_seconds(record: &Value) -> Result<&Value> {
    let Some(report) = block(record, "pr_report")? else {
        return Ok(&Value::None);
    };
    match block(report, "wait")? {
        Some(wait) => get(wait, "pending_seconds"),
        None => Ok(&Value::None),
    }
}

fn checks_wait_title(work_item: &Value) -> Result<String> {
    let suffix = in_brackets(work_item)?;
    Ok(format!("Waiting for the pull request's checks{suffix}"))
}

/// Whether the step waited, for a pull request report that stopped on pending checks; `None` for
/// every other record.
fn pending_checks_wait(record: &Value) -> Result<Option<bool>> {
    let Some(report) = block(record, "pr_report")? else {
        return Ok(None);
    };
    if !is(get(record, "kind")?, pr_report::JOB_KIND)
        || !is(get(report, "outcome")?, pr_report::PENDING)
    {
        return Ok(None);
    }
    Ok(Some(match block(report, "wait")? {
        Some(wait) => get(wait, "waited")?.truthy(),
        None => false,
    }))
}

/// Whether the Workflow itself called the job's decision blocked.
fn disposed_blocked(record: &Value) -> Result<bool> {
    let Some(protocol) = block(record, "protocol")? else {
        return Ok(false);
    };
    match block(protocol, "decision")? {
        Some(decision) => Ok(is(get(decision, "disposition")?, "blocked")),
        None => Ok(false),
    }
}

/// Whether a functional test stopped where neither a decision nor waiting helps.
fn functional_blocker(record: &Value) -> Result<bool> {
    match block(record, "functional")? {
        Some(functional) => Ok(one_of(get(functional, "gate")?, FUNCTIONAL_BLOCKER_GATES)),
        None => Ok(false),
    }
}

/// The message of a review that failed or stopped: the gate that stays open, and the way by hand.
fn review_message(record: &Value) -> Result<String> {
    let review = block(record, "review")?.unwrap_or(&EMPTY);
    let stage = get(review, "stage")?;
    unhashable_key(stage)?;
    let (stage, manual) = REVIEW_MANUAL_COMMANDS
        .into_iter()
        .find(|(known, _)| is(stage, known))
        .unwrap_or(REVIEW_MANUAL_COMMANDS[0]);
    let display = review_display(record)?;
    let word = ending(is(get(record, "status")?, STATUS_FAILED));
    let evidence = block(record, "reconciliation_evidence")?.unwrap_or(&EMPTY);
    let code = get(evidence, "code")?;
    let reason = in_brackets(code)?;
    let head = format!("The {display} {stage} review {word}{reason}");
    if is(code, REVIEW_DISTINCT_MODEL_CODE) {
        return Ok(format!("{head}: {}", shown(get(evidence, "message")?)?));
    }
    let named = get(record, "work_item_id")?;
    let item = if named.truthy() {
        shown(named)?
    } else {
        "<work item>".to_owned()
    };
    let note = review_subagent_note(review)?;
    Ok(format!(
        "{head}; the {stage} review gate of {item} stays open.{note} Run again to re-run the \
         review, or record a verdict by hand with {manual} {item}."
    ))
}

/// A sentence, after a blank, about the sub-agents that a review started and their tokens; empty
/// without any. `review` is the `review` block of a record.
pub fn review_subagent_note(review: &Value) -> Result<String> {
    let spawned = review.get("subagents").unwrap_or(&Value::None);
    if !spawned.truthy() {
        return Ok(String::new());
    }
    let (count, entries) = match spawned {
        Value::List(entries) => (entries.len(), entries.as_slice()),
        Value::Str(text) => (text.chars().count(), [].as_slice()),
        Value::Dict(items) => (items.len(), [].as_slice()),
        other => {
            let message = format!("'{}' object is not iterable", other.type_name());
            return Err(python_error("TypeError", message));
        }
    };
    let mut spent = Vec::new();
    for entry in entries.iter().filter(|e| matches!(e, Value::Dict(_))) {
        let tokens = get(entry, "total_tokens")?;
        if !tokens.truthy() {
            continue;
        }
        spent.push(Num::from_value(tokens).ok_or_else(|| {
            let other = tokens.type_name();
            let message = format!("unsupported operand type(s) for +: 'int' and '{other}'");
            python_error("TypeError", message)
        })?);
    }
    let tokens = pynum::sum(&spent)
        .and_then(|total| total.format_grouped())
        .map_err(JobError::Raised)?;
    let plural = if count == 1 { "" } else { "s" };
    Ok(format!(
        " The reviewer spawned {count} sub-agent{plural} ({tokens} tokens), which is why it cost \
         more than expected."
    ))
}

/// The dicts in the lines of a log. A line that is torn or no JSON is passed over.
pub(super) fn log_lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    splitlines(text, false)
        .into_iter()
        .filter_map(|line| loads(line).ok())
        .filter(|line| matches!(line, Value::Dict(_)))
}

/// The text of a log; `None` when it cannot be read. An `Err` for a path with a NUL.
pub(super) fn log_text(path: &Path) -> Result<Option<String>> {
    refuse_nul_path(path, None).map_err(JobError::Raised)?;
    Ok(read_text_replace(path).ok())
}

/// The events in the log of a binding that are of the generation of `record`, oldest first.
pub fn binding_events(runtime_root: &Path, key: &str, record: &Value) -> Result<Vec<Value>> {
    let Some(Value::Str(work_item)) = record.get("work_item_id") else {
        return Err(python_error("TypeError", "the work item is not a text"));
    };
    let generation = get(record, "binding_generation")?;
    let log = py_join(runtime_root, &milestone_branch::events_rel(key, work_item));
    let mut events = Vec::new();
    for event in log_lines(&log_text(&log)?.unwrap_or_default()) {
        if get(&event, "binding_generation")? == generation {
            events.push(event);
        }
    }
    Ok(events)
}

/// What the caller knows about a gate of the milestone branch beside its binding record.
#[derive(Clone, Copy, Debug)]
pub struct BranchGateFacts<'a> {
    /// Whether the run waited at the gate, and its time is over.
    pub wait_spent: bool,
    /// [`binding_events`] of the record.
    pub events: &'a [Value],
    pub state_revision: &'a Value,
    /// [`pending_seconds`] of the events.
    pub pending_seconds: Option<i64>,
}

/// The event of a gate at which the preflight stopped: `user_gate` for a decision, `lane_blocked`
/// for a repair. A gate that only waits gives one when the run waited for it in vain. For pending
/// checks that is `checks_wait`, until they are pending for too long.
pub fn derive_branch_gate_event(
    gate: &Gate,
    record: Option<&Value>,
    facts: &BranchGateFacts<'_>,
) -> Result<Option<DerivedEvent>> {
    let user = match milestone_branch::classify(gate) {
        None => return Ok(None),
        Some(milestone_branch::GATE_WAIT) if !facts.wait_spent => return Ok(None),
        Some(kind) => kind == milestone_branch::GATE_USER,
    };
    let checks_wait = gate.code == milestone_branch::GATE_CHECKS_PENDING
        && facts.pending_seconds.unwrap_or(0) <= CHECKS_PENDING_LONG_SECONDS;
    let record = record.unwrap_or(&EMPTY);
    let stored = or_empty(or_empty(record, "last_observation")?, "gate")?;
    let streak = if is(get(stored, "code")?, gate.code) {
        stored.get("streak").cloned()
    } else {
        None
    };
    let streak = streak.unwrap_or_else(|| Value::int(0));
    let pr = or_empty(record, "pr")?;
    let occurrence = match milestone_branch::gate_occurrence(gate.code) {
        Some(milestone_branch::OCCURRENCE_RELEASE_EVENT) => {
            let failed = |event: &&Value| {
                let name = event.get("event");
                name.is_some_and(|name| is(name, "release_failed"))
            };
            let newest = facts.events.iter().rev().find(failed);
            let at = newest.and_then(|event| event.get("at"));
            at.unwrap_or(&Value::None).clone()
        }
        Some(milestone_branch::OCCURRENCE_STREAK) => streak,
        _ => {
            let streak = shown(&streak)?;
            let head = get(pr, "head_oid")?;
            let at = facts.events.last().and_then(|event| event.get("at"));
            let at = at.unwrap_or(&Value::None);
            string(if head.truthy() || at.truthy() {
                format!("{}|{}|{streak}", shown(head)?, shown(at)?)
            } else {
                format!("rev{}|{streak}", shown(facts.state_revision)?)
            })
        }
    };
    let work_item = &match &gate.work_item_id {
        Some(item) if !item.is_empty() => string(item),
        _ => get(record, "work_item_id")?.clone(),
    };
    let generation = get(record, "binding_generation")?;
    let ident =
        notify::branch_gate_identity(&shown(work_item)?, generation, gate.code, &occurrence)
            .map_err(JobError::Raised)?;
    let next = match gate.exits.first() {
        Some(exit) => format!(" Next: {exit}"),
        None => String::new(),
    };
    let message = format!("{}{next}", gate.message);
    let mut event = if checks_wait {
        let title = checks_wait_title(work_item)?;
        DerivedEvent::new("checks_wait", ident, title, work_item, message)
            .superseding("lane_blocked")
    } else {
        let (event_type, what) = if user {
            ("user_gate", "Your decision is needed")
        } else {
            ("lane_blocked", "Blocked")
        };
        let title = format!("{what}: {}{}", gate.code, in_brackets(work_item)?);
        DerivedEvent::new(event_type, ident, title, work_item, message)
    };
    event.link = get(pr, "url")?.clone();
    Ok(Some(event))
}

/// The `pr_merged` event of a binding record that observed the merge. A branch that was merged
/// without a pull request has its binding generation as the identity.
pub fn derive_pr_merged(record: &Value) -> Result<Option<DerivedEvent>> {
    let work_item = get(record, "work_item_id")?;
    if !work_item.truthy() {
        return Ok(None);
    }
    let item = shown(work_item)?;
    let pr = block(record, "pr")?.unwrap_or(&EMPTY);
    let number = get(pr, "number")?;
    let (what, which) = if matches!(number, Value::None) {
        ("pr-less", get(record, "binding_generation")?)
    } else {
        ("pr", number)
    };
    let ident = notify::identity(&[&string(what), work_item, which]).map_err(JobError::Raised)?;
    let event = |title, message| DerivedEvent::new("pr_merged", ident, title, work_item, message);
    if matches!(number, Value::None) {
        return Ok(Some(event(
            format!("Milestone branch merged: {item}"),
            format!("The milestone branch of {item} was merged."),
        )));
    }
    let number = shown(number)?;
    let mut merged = event(
        format!("Pull request #{number} merged: {item}"),
        format!("Pull request #{number} of {item} was merged."),
    );
    merged.link = get(pr, "url")?.clone();
    Ok(Some(merged))
}

/// The `release_published` event of a binding whose release is settled. A release without a tag has
/// the binding generation as the identity.
pub fn derive_release_published(binding: &Value) -> Result<DerivedEvent> {
    let release = or_empty(binding, "release")?;
    let work_item = get(binding, "work_item_id")?;
    let tag = get(release, "tag")?;
    let kind = string("release");
    let (ident, title) = if tag.truthy() {
        let title = format!("Release published: {}", shown(tag)?);
        (notify::identity(&[&kind, tag]), title)
    } else {
        let generation = get(binding, "binding_generation")?;
        let title = format!("Release settled: {}", shown(work_item)?);
        (notify::identity(&[&kind, work_item, generation]), title)
    };
    let ident = ident.map_err(JobError::Raised)?;
    let text = milestone_branch::release_text(release).map_err(of_branch)?;
    let mut event = DerivedEvent::new("release_published", ident, title, work_item, text);
    event.link = get(release, "url")?.clone();
    Ok(event)
}
