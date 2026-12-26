//! Whether a job record can be believed.

use std::collections::HashSet;
use std::path::Path;

use workflow_core::pyfmt::os::{path_text, py_is_dir};

use super::files::{is_functional_record, is_review_record, unhashable_key, FUNCTIONAL_KIND};
use super::files::{REVIEW_KIND, REVIEW_SCHEMA_VERSION};
use super::{get, string, strings, usage_limit_valid, Fields, Result, SCHEMA_VERSION};
use super::{
    NON_TERMINAL_STATUSES, STATUS_COMPLETED, STATUS_DECLINED, STATUS_LAUNCHED, STATUS_PLANNED,
    TERMINAL_STATUSES,
};
use crate::decision::{in_set, NO_PHASE_WIRE};
use crate::pynum::Num;
use crate::review::STAGES;
use crate::runtime::{evidence, Raised};
use crate::target_state;
use crate::value::Value;
use crate::worker::{DRAINING, ENDED, ENDING, WORKER_STATES};

/// The outcomes that `worker::launch` gives, sorted.
const KNOWN_WORKER_OUTCOMES: [&str; 4] = ["AMBIGUOUS", "FAILURE", "INTERRUPTED", "SUCCESS"];
/// The worker states at which a record may hold an `ending_offset`, sorted.
const ENDED_SESSION_WORKER_STATES: [&str; 3] = [DRAINING, ENDED, ENDING];
/// What the supervisor writes together with `ENDING`.
const ENDING_FACTS: [&str; 3] = [
    "wakeup_overdue_declared_at",
    "command_lifecycle_overdue_declared_at",
    "settled_wakeups",
];

/// Why a record cannot be believed.
#[derive(Clone, Debug, PartialEq)]
pub struct Invalid {
    /// The record's own `status` is an ending. Such a record is shown with its fault; any other
    /// one is refused as a `StaleJobRecordError`.
    pub terminal: bool,
    /// Which of the four groups of checks failed: 1 the format, 2 the target, 3 the worker's
    /// facts, 4 the derived fields.
    pub case: u8,
    pub reason: &'static str,
    pub message: String,
    pub evidence: Fields,
}

/// One check of a record, with its messages.
struct Checked<'a>(&'a Value);

impl Checked<'_> {
    fn field(&self, key: &str) -> &Value {
        self.0.get(key).unwrap_or(&Value::None)
    }

    fn has(&self, key: &str) -> bool {
        self.0.get(key).is_some()
    }

    fn repr(&self, key: &str) -> Result<String> {
        repr(self.field(key))
    }

    /// The message starts with the job's name, and the evidence with its id.
    fn invalid(
        &self,
        case: u8,
        reason: &'static str,
        message: &str,
        found: Vec<(&str, Value)>,
    ) -> Result<Option<Invalid>> {
        let mut items = vec![("job_id", self.field("job_id").clone())];
        items.extend(found);
        Ok(Some(Invalid {
            message: format!("job {}{message}", self.repr("job_id")?),
            terminal: in_set(self.field("status"), &TERMINAL_STATUSES)?,
            case,
            reason,
            evidence: evidence(items),
        }))
    }
}

pub(super) fn repr(value: &Value) -> Result<String> {
    Ok(value.py_repr().map_err(Raised::Exception)?)
}

fn is_text(value: &Value, text: &str) -> bool {
    matches!(value, Value::Str(found) if found == text)
}

/// Checks a record that was read, for the target at `root` and the running Controller's
/// `generation`: the first fault, or `None` for a record that can be believed.
///
/// Any field may be missing or of any type. Where Python raises an exception over such a value,
/// so does this: a list or an object as `status`, for example.
///
/// Nothing here looks at the `protocol` block.
pub fn validate_record(
    record: &Value,
    root: &Path,
    generation: Option<&Value>,
) -> Result<Option<Invalid>> {
    let checked = Checked(record);
    let schema = checked.field("schema_version");
    let known_kind = is_review_record(record) || is_functional_record(record);
    if *schema != Value::int(SCHEMA_VERSION) && !known_kind {
        let message = format!(
            " declares schema_version={}, which this generation does not recognise (expected \
             {SCHEMA_VERSION})",
            repr(schema)?
        );
        let found = vec![("schema_version", schema.clone())];
        return checked.invalid(1, "unknown_schema_version", &message, found);
    }
    let recorded = checked.field("controller_generation");
    if let Some(running) = generation.filter(|running| is_newer(recorded, running)) {
        let message = format!(
            " was written by controller_generation={}, which is newer than this generation's own \
             {} -- possibly-live work belonging to a generation that supersedes this one",
            repr(recorded)?,
            repr(running)?
        );
        let found = vec![
            ("record_generation", recorded.clone()),
            ("running_generation", running.clone()),
        ];
        return checked.invalid(1, "newer_controller_generation", &message, found);
    }
    if let Some(fault) = check_target(&checked, root)? {
        return Ok(Some(fault));
    }
    for check in [check_worker, check_review, check_tester, check_declined] {
        if let Some(fault) = check(&checked)? {
            return Ok(Some(fault));
        }
    }
    Ok(None)
}

/// Whether `recorded` is an integer above `running`. Python counts a bool as an integer.
pub(super) fn is_newer(recorded: &Value, running: &Value) -> bool {
    let whole = |value: &Value| match value {
        Value::Int(_) | Value::Bool(_) => Num::from_value(value),
        _ => None,
    };
    match (whole(recorded), whole(running)) {
        (Some(recorded), Some(running)) => {
            recorded.compare(&running) == Some(std::cmp::Ordering::Greater)
        }
        _ => false,
    }
}

/// Whether the target and the record's work item are still there. The work item of a step that
/// creates one is `null`, and then `expected_transition` must start from no phase.
fn check_target(checked: &Checked, root: &Path) -> Result<Option<Invalid>> {
    let target = || ("target_repo", checked.field("target_repo").clone());
    if !py_is_dir(root) {
        let message = format!(
            " names target_repo {}, which no longer resolves to a directory",
            checked.repr("target_repo")?
        );
        return checked.invalid(2, "target_repo_unresolvable", &message, vec![target()]);
    }
    let shown_root = path_text(root);
    let snapshot = match target_state::read(root) {
        Ok(snapshot) => snapshot,
        Err(Raised::Refusal(error)) => {
            let message = format!("'s target state at {shown_root} could not be read: {error}");
            let found = vec![target(), ("error", string(error.to_string()))];
            return checked.invalid(2, "target_state_unreadable", &message, found);
        }
        Err(error) => return Err(error.into()),
    };
    let id = checked.field("work_item_id");
    let transition = checked.field("expected_transition");
    let from = transition.get("from").unwrap_or(&Value::None);
    let has_transition = !matches!(transition, Value::None);
    let from_no_phase = is_text(from, NO_PHASE_WIRE);
    let both = || {
        vec![
            ("work_item_id", id.clone()),
            ("expected_transition_from", from.clone()),
        ]
    };
    if matches!(id, Value::None) {
        if !has_transition || from_no_phase {
            return Ok(None);
        }
        let message = format!(
            " carries work_item_id=null but its expected_transition.from is {}, not the NO_PHASE \
             wire literal '{NO_PHASE_WIRE}' -- a null work_item_id is only valid for a row-7 \
             bootstrap record",
            repr(from)?
        );
        let reason = "null_work_item_id_disagrees_with_expected_transition";
        return checked.invalid(2, reason, &message, both());
    }
    if from_no_phase {
        let message = format!(
            " carries expected_transition.from='{NO_PHASE_WIRE}' but a non-null work_item_id {} \
             -- the NO_PHASE wire literal is only valid for a null-work_item_id bootstrap record",
            repr(id)?
        );
        let reason = "expected_transition_no_phase_disagrees_with_work_item_id";
        return checked.invalid(2, reason, &message, both());
    }
    unhashable_key(id)?;
    if matches!(id, Value::Str(id) if snapshot.work_item(id).is_some()) {
        return Ok(None);
    }
    let message = format!(
        " names work_item_id {}, which is absent from {shown_root}'s current Workflow state",
        repr(id)?
    );
    let found = vec![("work_item_id", id.clone())];
    checked.invalid(2, "work_item_absent", &message, found)
}

/// Whether the facts about the worker fit a status that is no ending.
fn check_worker(checked: &Checked) -> Result<Option<Invalid>> {
    let status = checked.field("status");
    let is = |wanted: &str| is_text(status, wanted);
    let outcome = checked.field("worker_outcome");
    let with_status = |key, value: &Value| vec![("status", status.clone()), (key, value.clone())];
    let shown = repr(status)?;
    if is(STATUS_PLANNED) || is(STATUS_LAUNCHED) {
        if checked.has("worker_outcome") {
            let message = format!(
                " is {shown} but carries a worker_outcome ({}) -- {} is written before the worker \
                 exists and never carries one",
                repr(outcome)?,
                status.py_str().map_err(Raised::Exception)?
            );
            let found = with_status("worker_outcome", outcome);
            return checked.invalid(3, "worker_outcome_present", &message, found);
        }
    } else if is(STATUS_COMPLETED) && !in_set(outcome, &KNOWN_WORKER_OUTCOMES)? {
        let message = format!(
            " is COMPLETED but its worker_outcome {} is absent or outside {}",
            repr(outcome)?,
            repr(&strings(KNOWN_WORKER_OUTCOMES))?
        );
        let found = with_status("worker_outcome", outcome);
        return checked.invalid(3, "worker_outcome_invalid", &message, found);
    }
    if is(STATUS_LAUNCHED) || is(STATUS_COMPLETED) {
        if let Some((reason, message, found)) = worker_state_breach(checked)? {
            let mut items = vec![("status", status.clone())];
            items.extend(found);
            return checked.invalid(3, reason, &format!(" is {shown} but {message}"), items);
        }
    }
    let limit = checked.field("usage_limit");
    let pending = in_set(status, &NON_TERMINAL_STATUSES)?;
    if pending && checked.has("usage_limit") && !usage_limit_valid(limit) {
        let message = format!(" is {shown} and carries a malformed usage_limit block");
        let found = with_status("usage_limit", limit);
        return checked.invalid(3, "usage_limit_malformed", &message, found);
    }
    Ok(None)
}

type Breach = (&'static str, String, Vec<(&'static str, Value)>);

/// What is wrong with `worker_state` and the supervisor's facts of a `LAUNCHED` or `COMPLETED`
/// record. A record without them is an old one, and fine.
fn worker_state_breach(checked: &Checked) -> Result<Option<Breach>> {
    let state = checked.field("worker_state").get("state");
    let state = state.unwrap_or(&Value::None);
    let shown = repr(state)?;
    let is_one_of = |known: &[&str]| known.iter().any(|known| is_text(state, known));
    let breach = |reason, message, found| Ok(Some((reason, message, found)));
    let at_state = || ("worker_state", state.clone());
    if checked.has("worker_state") {
        if !is_one_of(&WORKER_STATES) {
            let known = repr(&strings(WORKER_STATES))?;
            let message = format!("its worker_state {shown} is not one of {known}");
            return breach("worker_state_invalid", message, vec![at_state()]);
        }
        if is_text(checked.field("status"), STATUS_COMPLETED) && !is_text(state, ENDED) {
            let message = format!(
                "its worker_state is {shown} -- COMPLETED is written only after the worker ENDED"
            );
            return breach("worker_state_not_ended", message, vec![at_state()]);
        }
    }
    let offset = checked.field("ending_offset");
    let has_offset = !matches!(offset, Value::None);
    if has_offset && !is_one_of(&ENDED_SESSION_WORKER_STATES) {
        let message = format!(
            "it carries ending_offset with worker_state {shown}, not one of {}",
            repr(&strings(ENDED_SESSION_WORKER_STATES))?
        );
        let found = vec![at_state(), ("ending_offset", offset.clone())];
        return breach("ending_offset_before_ending", message, found);
    }
    let settled = checked.field("settled_wakeups");
    let is_there = |key: &&str| match checked.field(key) {
        Value::None => false,
        Value::List(items) => *key != "settled_wakeups" || !items.is_empty(),
        _ => true,
    };
    let present: Vec<&str> = ENDING_FACTS.into_iter().filter(is_there).collect();
    if !present.is_empty() && !has_offset {
        let message = format!(
            "it carries {} without ending_offset -- they are flushed with ENDING",
            present.join(", ")
        );
        let found = vec![("facts", strings(present))];
        return breach("ending_fact_without_ending_offset", message, found);
    }
    if is_there(&"command_lifecycle_overdue_declared_at") {
        let key = "command_lifecycle_overdue_command_uuid";
        let uuid = checked.field(key);
        if !is_filled_text(uuid) {
            let message = format!(
                "its command_lifecycle_overdue_declared_at names no command_uuid ({})",
                repr(uuid)?
            );
            let reason = "command_lifecycle_overdue_without_command_uuid";
            return breach(reason, message, vec![(key, uuid.clone())]);
        }
    }
    if checked.has("settled_wakeups") && !are_distinct_texts(settled) {
        let message = format!(
            "its settled_wakeups {} is not a list of distinct non-empty strings",
            repr(settled)?
        );
        let found = vec![("settled_wakeups", settled.clone())];
        return breach("settled_wakeups_invalid", message, found);
    }
    Ok(None)
}

fn is_filled_text(value: &Value) -> bool {
    matches!(value, Value::Str(text) if !text.is_empty())
}

fn are_distinct_texts(value: &Value) -> bool {
    let Value::List(items) = value else {
        return false;
    };
    let mut seen = HashSet::new();
    let is_new = |item: &Value| matches!(item, Value::Str(text) if seen.insert(text.clone()));
    items.iter().all(is_filled_text) && items.iter().all(is_new)
}

/// The record of a review: it names its stage and its harness, and no worker session.
fn check_review(checked: &Checked) -> Result<Option<Invalid>> {
    if !is_text(checked.field("kind"), REVIEW_KIND) {
        return Ok(None);
    }
    let names_stage = || match checked.field("review") {
        block @ Value::Dict(_) => {
            let stage = block.get("stage").unwrap_or(&Value::None);
            unhashable_key(stage)?;
            Ok(STAGES.iter().any(|known| is_text(stage, known.name)))
        }
        _ => Ok(false),
    };
    let fault = "its review block is absent or names no known stage";
    check_kind(
        checked,
        "review",
        "review_record_malformed",
        names_stage,
        fault,
    )
}

/// The record of a functional test: it says whether the tester was started, and as for a review.
fn check_tester(checked: &Checked) -> Result<Option<Invalid>> {
    if !is_text(checked.field("kind"), FUNCTIONAL_KIND) {
        return Ok(None);
    }
    let says_launched = || {
        let launched = checked.field("functional").get("launched");
        Ok(matches!(launched, Some(Value::Bool(_))))
    };
    let fault = "its functional block is absent or says nothing about a launch";
    let reason = "functional_record_malformed";
    check_kind(checked, "tester", reason, says_launched, fault)
}

/// What the records of both kinds share. `block_holds` looks at the block of the kind.
fn check_kind(
    checked: &Checked,
    kind: &str,
    reason: &'static str,
    block_holds: impl FnOnce() -> Result<bool>,
    block_fault: &str,
) -> Result<Option<Invalid>> {
    let schema = checked.field("schema_version");
    let harness = checked.field("worker_route").get("harness");
    let problem = if *schema != Value::int(REVIEW_SCHEMA_VERSION) {
        let shown = repr(schema)?;
        format!("a {kind} record carries schema_version {shown}, not {REVIEW_SCHEMA_VERSION}")
    } else if !block_holds()? {
        block_fault.to_owned()
    } else if !matches!(harness, Some(Value::Str(_))) {
        "its worker_route names no harness".to_owned()
    } else if checked.has("worker_state") {
        format!("it carries worker_state, which a {kind} job never has")
    } else {
        return Ok(None);
    };
    let message = format!(" is a {kind} record but {problem}");
    let found = vec![("status", checked.field("status").clone())];
    checked.invalid(3, reason, &message, found)
}

/// Whether the status `DECLINED` and the flag of the selected action agree.
fn check_declined(checked: &Checked) -> Result<Option<Invalid>> {
    let action = checked.field("selected_action");
    let declined = match action.truthy() {
        true => get(action, "declined")?,
        false => &Value::None,
    };
    let is_flagged = matches!(declined, Value::Bool(true));
    let status = checked.field("status");
    let found = || vec![("status", status.clone()), ("declined", declined.clone())];
    if is_text(status, STATUS_DECLINED) {
        if is_flagged {
            return Ok(None);
        }
        let message = format!(
            " is DECLINED but selected_action.declined is {}, not True",
            repr(declined)?
        );
        return checked.invalid(4, "declined_status_without_flag", &message, found());
    }
    let is_known = in_set(status, &TERMINAL_STATUSES)? || in_set(status, &NON_TERMINAL_STATUSES)?;
    if !is_known || !is_flagged {
        return Ok(None);
    }
    let message = format!(
        " carries selected_action.declined=True but its status is {}, not DECLINED",
        repr(status)?
    );
    checked.invalid(4, "declined_flag_without_status", &message, found())
}
