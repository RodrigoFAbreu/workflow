//! Check a decision against current state and earlier jobs before starting work.

use std::cmp::Ordering;
use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_core::pyfmt::{is_space, py_lower};
use workflow_platform::process::Interrupts;

use super::{
    job_file_paths, python_error, read_job_record, string, JobError, PreState, Result,
    STATUS_FINISHED,
};
use crate::decision::{unhashable, Decision};
use crate::protocol_decision::{self, Item, Repo};
use crate::pynum::Num;
use crate::review_rounds::{self as rounds, RoundCaps};
use crate::target_state::{self, WorkItemView};
use crate::value::Value;

pub(crate) enum SeenState {
    Identity(String),
    WorkItemIds(Vec<Value>),
}

pub(crate) fn unstable_gate(
    repo: &Repo,
    item: Option<Item>,
    decision: &Decision,
    seen: &[SeenState],
    advisories: &[String],
) -> Result<Decision> {
    let last = seen[seen.len().saturating_sub(2)..]
        .iter()
        .map(|state| match state {
            SeenState::Identity(identity) => Ok(identity.clone()),
            SeenState::WorkItemIds(ids) => {
                let entries = ids
                    .iter()
                    .map(Value::py_repr)
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let trailing = if entries.len() == 1 { "," } else { "" };
                Ok(format!("({}{trailing})", entries.join(", ")))
            }
        })
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(JobError::Raised)?;
    let what = if decision
        .protocol
        .as_ref()
        .is_some_and(|info| info.state_identity.is_some())
    {
        "state identities"
    } else {
        "work item ids"
    };
    protocol_decision::gate_for(repo, item, decision, protocol_decision::DECISION_UNSTABLE,
        &format!("the Workflow's state changed under {} consecutive decisions, so none was launched; the last \
          {what} were {}. Something else is writing the target repository's state; stop it, then re-run",
          seen.len(), last.join(" and ")), advisories)
}

/// The selected item and the facts captured from its repository.
pub struct CurrentState {
    pub item: Option<WorkItemView>,
    pub pre_state: PreState,
}

/// Settings for deciding and checking a step.
pub struct DecisionOptions<'a> {
    pub runtime_root: &'a Path,
    pub work_item_id: Option<&'a str>,
    pub base: Option<&'a str>,
    pub caps: &'a RoundCaps,
    pub interrupts: &'a Interrupts,
}

/// Preflight once, retry stale decisions, and apply the loop guard before the round cap.
pub fn decide_protocol_current(
    repo: &Repo,
    mut state: CurrentState,
    options: DecisionOptions<'_>,
) -> Result<(Decision, CurrentState)> {
    let DecisionOptions {
        runtime_root,
        work_item_id,
        base,
        caps,
        interrupts,
    } = options;
    let (mut decision, advisories) = protocol_decision::decide_after_preflight(
        repo,
        state.item.as_ref().map(Item::from),
        base,
        interrupts,
    )?;
    let mut seen = Vec::new();
    for attempt in 0..protocol_decision::MAX_DECISIONS_PER_STEP {
        let item = state.item.as_ref().map(Item::from);
        if attempt != 0 {
            decision = protocol_decision::decide(repo, item, base, None, &advisories, interrupts)?;
        }
        let Some(info) = decision.protocol.as_ref().filter(|_| decision.automatic) else {
            return Ok((decision, state));
        };
        seen.push(match &info.state_identity {
            Some(identity) => SeenState::Identity(identity.clone()),
            None => {
                let empty = Value::Dict(Vec::new());
                let snapshot = info.document.get("snapshot").filter(|value| value.truthy());
                SeenState::WorkItemIds(protocol_decision::snapshot_ids(snapshot.unwrap_or(&empty))?)
            }
        });
        if protocol_decision::check_currency(repo, &decision, None, interrupts)?.current {
            if let Some(gate) = no_progress_gate(runtime_root, repo, item, &decision, &advisories)?
            {
                return Ok((gate, state));
            }
            let gate = review_cap_gate(runtime_root, repo, item, &decision, caps, &advisories)?;
            return Ok((gate.unwrap_or(decision), state));
        }
        let snapshot = target_state::read(repo.root)?;
        let item = target_state::select_work_item(&snapshot, work_item_id)?;
        state = CurrentState {
            pre_state: PreState::capture(repo.root, &snapshot, item, interrupts)?,
            item: item.cloned(),
        };
    }
    let item = state.item.as_ref().map(Item::from);
    let gate = unstable_gate(repo, item, &decision, &seen, &advisories)?;
    Ok((gate, state))
}

/// Read the job objects in file order.
pub fn stored_job_records(runtime_root: &Path) -> Vec<Value> {
    job_file_paths(runtime_root)
        .iter()
        .filter_map(|path| read_job_record(path))
        .collect()
}

type RecordKey = (String, Value, String);

fn record_key(record: &Value) -> Result<RecordKey> {
    let (created, decided, id) = rounds::record_key(record).map_err(JobError::Raised)?;
    Ok((created, Value::from(decided), id))
}

#[derive(Debug)]
pub(crate) struct Classified<'a> {
    pub key: RecordKey,
    pub class: Option<&'a str>,
    pub end_identity: &'a Value,
    pub start_identity: &'a Value,
    pub report: String,
}

fn compare_keys(first: &RecordKey, second: &RecordKey) -> Ordering {
    first
        .0
        .cmp(&second.0)
        .then_with(|| {
            Num::from_value(&first.1)
                .zip(Num::from_value(&second.1))
                .and_then(|(first, second)| first.compare(&second))
                .unwrap_or(Ordering::Equal)
        })
        .then_with(|| first.2.cmp(&second.2))
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn optional_text(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

pub(crate) fn protocol_job_class<'a>(
    record: &'a Value,
    target_repo: &Value,
    work_item_id: &Value,
    action_id: &Value,
) -> Result<Option<Classified<'a>>> {
    if !matches!(record, Value::Dict(_)) || field(record, "target_repo") != target_repo {
        return Ok(None);
    }
    let block = field(record, "protocol");
    if !matches!(block, Value::Dict(_))
        || field(block, "action_id") != action_id
        || field(record, "work_item_id") != work_item_id
    {
        return Ok(None);
    }
    let mut key = record_key(record)?;
    // The loop guard uses isinstance(int), which includes bool. The round counter does not.
    if let Value::Bool(flag) = field(block, "decided_ns") {
        key.1 = Value::Bool(*flag);
    }
    let reconcile = field(block, "reconcile");
    let mut found = Classified {
        key,
        class: None,
        end_identity: &Value::None,
        start_identity: &Value::None,
        report: String::new(),
    };
    if let Value::Str(class) = field(reconcile, "class") {
        if matches!(field(record, "status"), Value::Str(status) if status == STATUS_FINISHED) {
            found.class = Some(class);
            found.end_identity = field(field(reconcile, "to"), "state_identity");
            found.start_identity = field(block, "state_identity");
            found.report = worker_report(record);
        }
    }
    Ok(Some(found))
}

const REPORT_LIMIT: usize = 400;
const REQUIREMENT: &str = "distinct_reviewer_models";
const UNMET: &str = "unmet:";

pub(crate) fn names_requirement(after_unmet: &str) -> bool {
    let rest = after_unmet.trim_start_matches(is_space);
    rest.starts_with('[') || rest.starts_with(REQUIREMENT)
}

pub(crate) fn worker_report(record: &Value) -> String {
    let Value::Str(excerpt) = field(field(record, "worker"), "result_excerpt") else {
        return String::new();
    };
    let line = excerpt
        .split(is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() <= REPORT_LIMIT {
        return line;
    }
    let lowered = py_lower(&line);
    let marker = lowered
        .rmatch_indices(UNMET)
        .find(|(at, _)| names_requirement(&lowered[*at + UNMET.len()..]))
        .map(|(at, _)| at)
        .or_else(|| lowered.find(REQUIREMENT))
        .or_else(|| lowered.rfind(UNMET))
        .or_else(|| lowered.find("unmet"));
    // Python uses the character offset in the lowercased string to slice the original.
    let skip = marker.map_or(0, |at| lowered[..at].chars().count());
    let mut tail = line.chars().skip(skip);
    let mut report: String = tail.by_ref().take(REPORT_LIMIT - 1).collect();
    if let Some(last) = tail.next() {
        report.push(if tail.next().is_some() { '…' } else { last });
    }
    report
}

pub(crate) fn protocol_job_classes<'a>(
    records: &'a [Value],
    repo: &Repo,
    work_item_id: Option<&str>,
    action: &str,
) -> Result<Vec<Classified<'a>>> {
    let target_repo = string(path_text(repo.root));
    let work_item_id = optional_text(work_item_id);
    let action_id = string(action);
    let mut found = Vec::new();
    for record in records {
        if let Some(entry) = protocol_job_class(record, &target_repo, &work_item_id, &action_id)? {
            if entry.class.is_some() {
                found.push(entry);
            }
        }
    }
    Ok(found)
}

fn counted_item_id<'a>(item: Option<Item<'a>>, action: &str) -> Option<&'a str> {
    item.filter(|_| action != protocol_decision::PLAN_START)
        .map(|item| item.work_item_id)
}

fn moved(end: &Value, next: &Value) -> bool {
    !matches!(end, Value::None) && !matches!(next, Value::None) && end != next
}

/// Report the latest refusal when the item still has the same state.
pub fn last_refusal_report(
    runtime_root: &Path,
    repo: &Repo,
    item: Option<Item>,
    decision: &Decision,
) -> Result<String> {
    let Some(info) = &decision.protocol else {
        return Ok(String::new());
    };
    let Some(action) = info.action_id.as_deref() else {
        return Ok(String::new());
    };
    let records = stored_job_records(runtime_root);
    let found = protocol_job_classes(&records, repo, counted_item_id(item, action), action)?;
    // Python max keeps the first file for equal keys.
    let last = found
        .into_iter()
        .rev()
        .max_by(|first, second| compare_keys(&first.key, &second.key));
    Ok(last
        .filter(|entry| {
            entry.class == Some("no_progress")
                && !moved(
                    entry.end_identity,
                    &optional_text(info.state_identity.as_deref()),
                )
        })
        .map_or_else(String::new, |entry| entry.report))
}

/// Stop a third job in a contiguous streak of jobs that made no progress.
pub fn no_progress_gate(
    runtime_root: &Path,
    repo: &Repo,
    item: Option<Item>,
    decision: &Decision,
    advisories: &[String],
) -> Result<Option<Decision>> {
    let info = decision.protocol.as_ref().ok_or_else(|| {
        python_error(
            "AttributeError",
            "'NoneType' object has no attribute 'action_id'",
        )
    })?;
    let Some(action) = info.action_id.as_deref() else {
        return Ok(None);
    };
    let work_item_id = counted_item_id(item, action);
    let records = stored_job_records(runtime_root);
    let mut recent = protocol_job_classes(&records, repo, work_item_id, action)?;
    recent.sort_by(|first, second| compare_keys(&second.key, &first.key));
    let [newer, older, ..] = recent.as_slice() else {
        return Ok(None);
    };
    if newer.class != Some("no_progress")
        || older.class != Some("no_progress")
        || moved(
            newer.end_identity,
            &optional_text(info.state_identity.as_deref()),
        )
        || moved(older.end_identity, newer.start_identity)
    {
        return Ok(None);
    }
    let subject = work_item_id.map_or_else(String::new, |id| format!(" on {id}"));
    let report = if newer.report.is_empty() {
        String::new()
    } else {
        format!("; the last worker reported: {}", newer.report)
    };
    let jobs = format!("{} and {}", newer.key.2, older.key.2);
    protocol_decision::gate_for(repo, item, decision, protocol_decision::NO_PROGRESS_REPEATED,
        &format!("the last two jobs for {action}{subject} ({jobs}) both ended without progress, so a third is not \
        launched; read their records, then change the work item (take the action by hand, or fix what stops it) \
        and the count restarts{report}"), advisories).map(Some)
}

/// Apply the split or legacy round cap before a local review or apply.
pub fn review_cap_gate(
    runtime_root: &Path,
    repo: &Repo,
    item: Option<Item>,
    decision: &Decision,
    caps: &RoundCaps,
    advisories: &[String],
) -> Result<Option<Decision>> {
    let (Some(info), Some(item)) = (&decision.protocol, item) else {
        return Ok(None);
    };
    let Some(action) = info
        .action_id
        .as_deref()
        .filter(|action| rounds::CAPPED_ACTIONS.contains(action))
    else {
        return Ok(None);
    };
    let stage = rounds::stage_of(Some(action));
    let snapshot = field(&info.document, "snapshot");
    if let Some(split) = rounds::split_rounds(snapshot, stage) {
        let Some(fired) = rounds::split_cap_decision(action, &split, caps) else {
            return Ok(None);
        };
        return cap_gate(
            repo,
            item,
            decision,
            caps,
            advisories,
            Cap {
                action,
                stage,
                fired,
                count: CapCount::Split(split),
            },
        )
        .map(Some);
    }
    let records = stored_job_records(runtime_root);
    let target = string(path_text(repo.root));
    let id = string(item.work_item_id);
    let (round, source) =
        rounds::current_round(snapshot, stage, &records, &target, &id).map_err(JobError::Raised)?;
    if source == rounds::SOURCE_JOBS {
        check_counted_phases(&records, &target, &id, stage, snapshot)?;
    }
    let Value::Int(round) = round else {
        unreachable!("the round counter returns an integer");
    };
    let round = Num::Int(round);
    if !rounds::cap_decision(action, &round, &Num::from(caps.external)) {
        return Ok(None);
    }
    cap_gate(
        repo,
        item,
        decision,
        caps,
        advisories,
        Cap {
            action,
            stage,
            fired: rounds::CAP_EXTERNAL,
            count: CapCount::Legacy(round, source),
        },
    )
    .map(Some)
}

// Keep Python's set membership error on malformed phases, in the round counter's read order.
fn check_counted_phases(
    records: &[Value],
    target: &Value,
    id: &Value,
    stage: &str,
    snapshot: &Value,
) -> Result<()> {
    let unhashable_phase = |state: &Value| {
        if matches!(state.get("governing_workflow_version"), Some(Value::Str(version)) if version == "1")
        {
            return None;
        }
        state.get("phase").and_then(unhashable)
    };
    let mut first: Option<(RecordKey, &str)> = None;
    for record in records {
        let Some(state) = rounds::counted_pre_state(record, target, id) else {
            continue;
        };
        let Some(kind) = unhashable_phase(state) else {
            continue;
        };
        let key = record_key(record)?;
        if first
            .as_ref()
            .is_none_or(|(earlier, _)| compare_keys(&key, earlier).is_lt())
        {
            first = Some((key, kind));
        }
    }
    let bad = first.map(|(_, kind)| kind).or_else(|| {
        if stage == rounds::STAGE_PLAN {
            unhashable_phase(snapshot)
        } else {
            None
        }
    });
    match bad {
        Some(kind) => Err(python_error(
            "TypeError",
            format!("cannot use '{kind}' as a set element (unhashable type: '{kind}')"),
        )),
        None => Ok(()),
    }
}

/// Apply the external cap before paying for a review, when split counts exist.
pub fn external_review_cap_gate(
    repo: &Repo,
    item: Option<Item>,
    decision: &Decision,
    caps: &RoundCaps,
    advisories: &[String],
) -> Result<Option<Decision>> {
    let (Some(info), Some(item)) = (&decision.protocol, item) else {
        return Ok(None);
    };
    let Some(action) = info
        .action_id
        .as_deref()
        .filter(|action| rounds::EXTERNAL_REVIEW_ACTIONS.contains(action))
    else {
        return Ok(None);
    };
    let stage = rounds::stage_of(Some(action));
    let Some(split) = rounds::split_rounds(field(&info.document, "snapshot"), stage) else {
        return Ok(None);
    };
    let Some(fired) = rounds::split_cap_decision(action, &split, caps) else {
        return Ok(None);
    };
    cap_gate(
        repo,
        item,
        decision,
        caps,
        advisories,
        Cap {
            action,
            stage,
            fired,
            count: CapCount::Split(split),
        },
    )
    .map(Some)
}

enum CapCount {
    Split(rounds::SplitRounds),
    Legacy(Num, &'static str),
}

struct Cap<'a> {
    action: &'a str,
    stage: &'a str,
    fired: &'a str,
    count: CapCount,
}

fn cap_gate(
    repo: &Repo,
    item: Item,
    decision: &Decision,
    caps: &RoundCaps,
    advisories: &[String],
    cap: Cap<'_>,
) -> Result<Decision> {
    let Cap {
        action,
        stage,
        fired,
        count,
    } = cap;
    let cap = if fired == rounds::CAP_LOCAL {
        caps.local
    } else {
        caps.external
    };
    let number = |count: Num| Value::from(count).py_str().map_err(JobError::Raised);
    let (where_, round_of) = match count {
        CapCount::Split(split) => {
            let local = number(split.local)?;
            let external = number(split.external)?;
            let count = if fired == rounds::CAP_LOCAL {
                &local
            } else {
                &external
            };
            (format!("local round {local} and external round {external} (given by the Workflow as split counts)"),
             format!("{fired} round {count}"))
        }
        CapCount::Legacy(count, source) => {
            let round = format!("round {}", number(count)?);
            let counted = if source == rounds::SOURCE_WORKFLOW {
                "given by the Workflow; "
            } else if stage == rounds::STAGE_PLAN {
                "counted from the Controller's job records, not given by the Workflow; the Workflow's own count may be higher; "
            } else {
                "counted from the Controller's job records, not given by the Workflow; "
            };
            (format!("{round} ({counted}the Workflow gave no split counts, so this single number is checked against the external cap)"),
             round)
        }
    };
    let setting = format!("review.{fired}_round_cap");
    let option = format!("--review-{fired}-round-cap");
    let id = item.work_item_id;
    protocol_decision::gate_for(repo, Some(item), decision, protocol_decision::REVIEW_ROUND_CAP_REACHED,
        &format!("{id} is at {stage} review {where_}; {stage} review {round_of} has reached the {fired} round cap of \
          {cap} ({setting}), so {action} is not launched. The Controller never accepts at the cap itself; you can \
          (1) raise the cap and re-run (`{option} N`, or the {setting} setting; the cap applies to one command, so the \
          next plain run stops again at the next capped action, and `explain` shows the setting's cap, not a flag's); \
          (2) accept at the cap with /approve-review, where the Workflow's gate is reachable (after a REVISE, with the \
          confirmation it asks for); or (3) withdraw and re-scope with /milestone-plan {id}"), advisories)
}
