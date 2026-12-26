use std::{collections::HashSet, path::Path};

use crate::{
    pynum,
    value::Value,
    worker,
    worker_stream::{
        FIRE_MATCHED, PENDING, REASON_LIFECYCLE_IRREGULAR, REASON_LIFECYCLE_UNTERMINATED,
        REASON_WAKEUP_NOT_DELIVERED, SETTLED,
    },
};

use super::{as_str, get, items, object, unhashable, unhashable_error, uuid8, Clock, Result};

fn divide_digits(digits: &str, divisor: u32) -> (String, u32) {
    let mut quotient = String::new();
    let mut rem = 0;
    for digit in digits.bytes() {
        rem = rem * 10 + u32::from(digit - b'0');
        let next = rem / divisor;
        if next != 0 || !quotient.is_empty() {
            quotient.push(char::from(b'0' + next as u8));
        }
        rem %= divisor;
    }
    if quotient.is_empty() {
        quotient.push('0');
    }
    (quotient, rem)
}

/// Formats elapsed seconds as minutes and seconds.
pub fn minutes(seconds: f64) -> Result<String> {
    Ok(whole_minutes(&pynum::round_to_int(seconds.trunc())?))
}

/// Formats a recorded number of seconds as [`minutes`] does, a whole one exactly.
pub(super) fn recorded_minutes(seconds: &Value) -> Result<String> {
    match seconds {
        Value::Float(seconds) => minutes(*seconds),
        seconds => Ok(whole_minutes(&seconds.py_str()?)),
    }
}

fn whole_minutes(digits: &str) -> String {
    let (minutes, seconds) = if digits.starts_with('-') {
        ("0".into(), 0)
    } else {
        divide_digits(digits, 60)
    };
    format!("{minutes}:{seconds:02}")
}

/// Formats an exact whole-second count.
pub fn seconds_text(seconds: &Value) -> Result<String> {
    match seconds {
        Value::Int(digits) => Ok(format!("{} s", pynum::int_text(digits)?)),
        _ => Ok("unknown".into()),
    }
}

/// Formats the age in seconds, minutes, hours, or days.
pub fn age_text(seconds: &Value) -> Result<String> {
    let Value::Int(digits) = seconds else {
        return Ok("unknown".into());
    };
    let small = digits.parse::<i64>().ok();
    if digits.starts_with('-') || small.is_some_and(|n| n < 120) {
        return seconds_text(seconds);
    }
    if let Some(n) = small {
        if n < 7200 {
            return Ok(format!("{} min", n / 60));
        }
        if n < 172_800 {
            return Ok(format!("{} h", n / 3600));
        }
    }
    Ok(format!("{} d", divide_digits(digits, 86_400).0))
}

/// Formats a count and pluralizes its noun.
pub fn plural(count: i64, noun: &str) -> String {
    let ending = match count {
        1 => "",
        _ if noun.ends_with('s') => "es",
        _ => "s",
    };
    format!("{count} {noun}{ending}")
}

/// Returns recorded excluded processes whose identities are still alive.
pub fn live_not_owned(worker_state: &Value, proc_root: &Path) -> Vec<Value> {
    let Value::List(excluded) = get(worker_state, "excluded_processes") else {
        return Vec::new();
    };
    excluded
        .iter()
        .filter(|entry| {
            matches!(entry, Value::Dict(_))
                && worker::identity_alive(proc_root, get(entry, "pid"), get(entry, "start_ticks"))
                    == Some(true)
        })
        .cloned()
        .collect()
}

fn task_clause(tasks: &[&Value]) -> Result<String> {
    let mut listed = Vec::new();
    for task in tasks {
        let description = get(task, "description");
        let text = if description.truthy() {
            description.py_str()?
        } else {
            "no description".into()
        };
        listed.push(format!("{} \"{text}\"", get(task, "task_id").py_str()?));
    }
    let mut text = plural(tasks.len() as i64, "background task");
    if !listed.is_empty() {
        text.push_str(&format!(" ({})", listed.join(", ")));
    }
    Ok(text)
}

fn due_text(due_at: &Value, clock: &Clock) -> Result<String> {
    if !due_at.truthy() {
        Ok("due time unknown".into())
    } else if super::parse_at(due_at).is_some() {
        Ok(format!("due {}", clock.clock(due_at)?))
    } else {
        Ok(format!("due time unreadable: {}", due_at.py_repr()?))
    }
}

fn wakeup_clause(pending: &[&Value], clock: &Clock) -> Result<String> {
    let dues = pending
        .iter()
        .map(|w| due_text(get(w, "due_at"), clock))
        .collect::<Result<Vec<_>>>()?;
    let mut text = plural(pending.len() as i64, "wakeup");
    if !dues.is_empty() {
        text.push_str(&format!(" ({})", dues.join(", ")));
    }
    Ok(text)
}

fn number(value: &Value) -> Option<Result<f64>> {
    match value {
        Value::Bool(flag) => Some(Ok(f64::from(u8::from(*flag)))),
        _ => pynum::Num::from_value(value).map(|num| num.to_f64()),
    }
}

fn bracket_clause(brackets: &[&Value], attached: bool, flushed_age: f64) -> Result<String> {
    let grace = worker::COMMAND_LIFECYCLE_GRACE_SECONDS;
    let mut parts = Vec::new();
    for bracket in brackets {
        let seen = if get(bracket, "turn_seen").truthy() {
            "turn ended, awaiting completion"
        } else {
            "no turn yet"
        };
        let stalled = get(bracket, "stalled_seconds");
        let stall = if !attached {
            "stall time unknown (no Controller attached)".into()
        } else if let Some(seconds) = number(stalled) {
            let since = seconds? + flushed_age;
            let capped = if grace < since { grace } else { since };
            format!("stalled {} of {}", minutes(capped)?, minutes(grace)?)
        } else {
            "stall time unknown".into()
        };
        parts.push(format!(
            "command_uuid {}, {seen}; {stall}",
            uuid8(get(bracket, "command_uuid"))?
        ));
    }
    Ok(format!(
        "{} ({})",
        plural(brackets.len() as i64, "harness command"),
        parts.join(" | ")
    ))
}

fn fire_matched_clause(matched: &[&Value], attached: bool, flushed_age: f64) -> Result<String> {
    let mut parts = Vec::new();
    for wakeup in matched {
        let left = get(wakeup, "settle_seconds_left");
        let when = if !attached {
            "settle time unknown (no Controller attached; restarts on resume)".into()
        } else if let Some(seconds) = number(left) {
            format!("settles in {}", minutes((seconds? - flushed_age).max(0.0))?)
        } else {
            "settle time unknown".into()
        };
        parts.push(format!("matched by harness command {}; {when} unless another harness command contradicts it; ScheduleWakeup stop:true settles it now",
            uuid8(get(wakeup, "command_uuid"))?));
    }
    let noun = if matched.len() == 1 {
        "wakeup"
    } else {
        "wakeups"
    };
    Ok(format!(
        "{} {noun} presumed fired, not yet settled ({})",
        matched.len(),
        parts.join(" | ")
    ))
}

fn mappings(value: &Value) -> Result<Vec<&Value>> {
    match value {
        Value::List(items) => Ok(items
            .iter()
            .filter(|item| matches!(item, Value::Dict(_)))
            .collect()),
        // Other iterables have no mapping entries.
        Value::Str(_) | Value::Dict(_) => Ok(Vec::new()),
        _ if !value.truthy() => Ok(Vec::new()),
        _ => Err(super::type_error(format!(
            "'{}' object is not iterable",
            value.type_name()
        ))),
    }
}

/// Describes the tasks, wakeups and harness commands a worker is waiting on.
pub fn waiting_text(
    pid: &Value,
    waiting_on: &Value,
    attached: bool,
    flushed_age: f64,
    clock: &Clock,
) -> Result<String> {
    let tasks = mappings(get(waiting_on, "tasks"))?;
    let wakeups = mappings(get(waiting_on, "wakeups"))?;
    let (matched, pending): (Vec<_>, Vec<_>) = wakeups
        .into_iter()
        .partition(|w| as_str(get(w, "state")) == Some(FIRE_MATCHED));
    let brackets = mappings(get(waiting_on, "command_lifecycles"))?;
    let mut text = format!(
        "worker pid {} waiting on {} and {}",
        pid.py_str()?,
        task_clause(&tasks)?,
        wakeup_clause(&pending, clock)?
    );
    if !brackets.is_empty() {
        text.push_str(&format!(
            " and {}",
            bracket_clause(&brackets, attached, flushed_age)?
        ));
    }
    if !matched.is_empty() {
        text.push_str(&format!(
            " and {}",
            fire_matched_clause(&matched, attached, flushed_age)?
        ));
    }
    Ok(text)
}

/// Lists the recorded process IDs.
pub fn pids_text(entries: &[Value]) -> Result<String> {
    let pids = entries
        .iter()
        .map(|entry| get(entry, "pid").py_str())
        .collect::<Result<Vec<_>>>()?;
    Ok(pids.join(", "))
}

fn wakeup_line(wakeup: &Value) -> Result<String> {
    let field = |key| get(wakeup, key).py_str();
    let state = as_str(get(wakeup, "state"));
    let settled_by = as_str(get(wakeup, "settled_by"));
    let head = format!("wakeup {}: {}", field("tool_use_id")?, field("state")?);
    Ok(match (state, settled_by) {
        (Some(FIRE_MATCHED), _) => format!(
            "{head}, matched by harness command {}, never settled",
            field("matched_by")?
        ),
        (Some(SETTLED), Some("settle_window")) => format!(
            "{head} by settle_window, matched by harness command {}",
            field("command_uuid")?
        ),
        (Some(SETTLED), Some("stop")) => {
            let mut text = format!(
                "{head} by stop (cancelledWakeups {}, expected {})",
                field("cancelled_wakeups")?,
                field("expected_count")?
            );
            if get(wakeup, "command_uuid").truthy() {
                text.push_str(&format!(
                    ", inside its own fire's harness command {}",
                    field("command_uuid")?
                ));
            }
            text
        }
        (Some(PENDING), _) => format!("{head}, never fired"),
        _ => head,
    })
}

const LIFECYCLE_REASONS: [&str; 3] = [
    REASON_LIFECYCLE_IRREGULAR,
    REASON_LIFECYCLE_UNTERMINATED,
    REASON_WAKEUP_NOT_DELIVERED,
];
const OVERDUE_UUID: &str = "command_lifecycle_overdue_command_uuid";

/// Selects the recorded diagnosis when there is harness lifecycle activity to explain.
pub fn stream_diagnosis(record: &Value) -> Result<Option<Value>> {
    let diagnosis = get(get(record, "worker"), "stream_diagnosis");
    if !matches!(diagnosis, Value::Dict(_)) {
        return Ok(None);
    }
    let anomalies = mappings(get(diagnosis, "command_lifecycle_anomalies"))?;
    let wakeups = mappings(get(diagnosis, "wakeups_seen"))?;
    let secondary: Vec<_> = items(get(diagnosis, "secondary_reasons"))?
        .into_iter()
        .filter(|item| as_str(item).is_some())
        .map(|item| item.into_owned())
        .collect();
    let reason = get(diagnosis, "reason");
    if anomalies.is_empty() && wakeups.is_empty() {
        if unhashable(reason) {
            return Err(unhashable_error(reason));
        }
        let lifecycle = std::iter::once(reason)
            .chain(&secondary)
            .filter_map(as_str)
            .any(|reason| LIFECYCLE_REASONS.contains(&reason));
        if !lifecycle {
            return Ok(None);
        }
    }
    let overdue = get(get(diagnosis, "supervisor_facts"), OVERDUE_UUID);
    let overdue = if overdue.truthy() {
        overdue
    } else {
        get(record, OVERDUE_UUID)
    };
    Ok(Some(object([
        ("worker_outcome", get(record, "worker_outcome").clone()),
        ("reason", reason.clone()),
        ("secondary_reasons", Value::List(secondary)),
        (
            "command_lifecycle_anomalies",
            Value::List(anomalies.into_iter().cloned().collect()),
        ),
        (
            "wakeups",
            Value::List(wakeups.into_iter().cloned().collect()),
        ),
        (OVERDUE_UUID, overdue.clone()),
    ])))
}

/// Formats the reason, anomalies and final wakeup states in a diagnosis.
pub fn diagnosis_lines(diagnosis: &Value) -> Result<Vec<String>> {
    let reason = get(diagnosis, "reason");
    let secondary = items(get(diagnosis, "secondary_reasons"))?;
    let mut head = format!(
        "worker outcome {}: {}",
        get(diagnosis, "worker_outcome").py_str()?,
        reason.py_str()?
    );
    if !secondary.is_empty() {
        let secondary: Vec<_> = secondary
            .iter()
            .filter_map(|reason| as_str(reason))
            .collect();
        head.push_str(&format!(" (also: {})", secondary.join(", ")));
    }
    let mut lines = vec![head];
    let reasons =
        |name| as_str(reason) == Some(name) || secondary.iter().any(|r| as_str(r) == Some(name));
    let anomalies = mappings(get(diagnosis, "command_lifecycle_anomalies"))?;
    if reasons(REASON_LIFECYCLE_IRREGULAR) {
        let mut seen = HashSet::new();
        let mut uuids = Vec::new();
        for anomaly in &anomalies {
            let uuid = get(anomaly, "command_uuid");
            if uuid.truthy() {
                let uuid = uuid.py_str()?;
                if seen.insert(uuid.clone()) {
                    uuids.push(uuid);
                }
            }
        }
        let names = if uuids.is_empty() {
            "none named".into()
        } else {
            uuids.join(", ")
        };
        lines.push(format!(
            "command_lifecycle_irregular: harness command(s) {names}"
        ));
    }
    if reasons(REASON_LIFECYCLE_UNTERMINATED) {
        lines.push(format!(
            "command_lifecycle_unterminated: harness command {} never completed",
            get(diagnosis, OVERDUE_UUID).py_str()?
        ));
    }
    for anomaly in anomalies {
        let field = |key| get(anomaly, key).py_str();
        let mut text = format!(
            "command_lifecycle anomaly: {}, command_uuid {}, offset {}",
            field("kind")?,
            field("command_uuid")?,
            field("offset")?
        );
        if as_str(get(anomaly, "kind")) == Some("wakeup_count_mismatch") {
            text.push_str(&format!(
                ", cancelledWakeups {}, expected {}",
                field("cancelled_wakeups")?,
                field("expected_count")?
            ));
        }
        lines.push(text);
    }
    for wakeup in mappings(get(diagnosis, "wakeups"))? {
        lines.push(wakeup_line(wakeup)?);
    }
    Ok(lines)
}
