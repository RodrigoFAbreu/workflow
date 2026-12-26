use workflow_core::pyargparse::textwrap::wrap_preserving_whitespace;
use workflow_core::pyfmt::splitlines;

use crate::{
    telemetry,
    value::{self, DumpOptions, Value},
    worker,
};

use super::{as_str, get, items, join_text, type_error, unhashable, uuid8, Clock, Result};

const WRAP_WIDTH: i64 = 100;

fn transition(event: &Value) -> Result<String> {
    let verified = if get(event, "transition_verified").truthy() {
        "verified"
    } else {
        "not verified"
    };
    Ok(format!(
        "{} -> {} {verified}",
        get(event, "observed_phase").py_str()?,
        get(event, "observed_phase_after").py_str()?
    ))
}

fn job_text(event: &Value) -> Result<String> {
    let name = get(event, "event");
    let field = |key| get(event, key).py_str();
    let job = field("job_id")?;
    Ok(match as_str(name) {
        Some("planned") => format!("job {job} PLANNED ({})", field("command")?),
        Some("launched") => format!(
            "job {job} LAUNCHED ({}, {}, {}/{})",
            field("command")?,
            field("role")?,
            field("model")?,
            field("effort")?
        ),
        Some("worker_spawned") => format!(
            "job {job} worker spawned: pid {}, process group {}",
            field("pid")?,
            field("pgid")?
        ),
        Some("worker_exited") => {
            let pids = get(event, "remaining_pids");
            let pid = field("pid")?;
            let pids = items(pids).map_err(|_| {
                type_error(format!(
                    "object of type '{}' has no len()",
                    pids.type_name()
                ))
            })?;
            format!(
                "job {job} worker pid {pid} exited; waiting on process group: {} process(es) ({})",
                pids.len(),
                join_text(&pids)?.join(" ")
            )
        }
        Some("completed") => {
            let mut text = format!(
                "job {job} COMPLETED (worker {}, exit {})",
                field("outcome")?,
                field("exit_code")?
            );
            if let Some(summary) = event.get("telemetry") {
                text.push_str("; session: ");
                text.push_str(&telemetry::summary_text(summary)?);
            }
            text
        }
        Some(name @ ("finished" | "failed" | "incomplete")) => {
            format!(
                "job {job} {} ({})",
                name.to_ascii_uppercase(),
                transition(event)?
            )
        }
        Some(name @ ("gate_blocked" | "declined" | "handoff_pending")) => {
            let mut text = format!(
                "gate: job {job} {} -- {}",
                name.to_ascii_uppercase(),
                field("reason")?
            );
            let required = get(event, "what_is_required");
            if required.truthy() {
                text.push_str("; required: ");
                text.push_str(&required.py_str()?);
            }
            text
        }
        Some("worker_not_started") => {
            format!("job {job} FAILED: worker not started ({})", field("error")?)
        }
        Some("reconciled") => format!(
            "job {job} reconciled: {} ({})",
            field("status")?,
            field("code")?
        ),
        Some("abandoned") => format!("job {job} ABANDONED"),
        Some(name)
            if name.strip_prefix("worker_").is_some_and(|state| {
                worker::WORKER_STATES.iter().any(|known| {
                    state
                        .bytes()
                        .eq(known.bytes().map(|b| b.to_ascii_lowercase()))
                })
            }) =>
        {
            worker_state_text(event, name)?
        }
        Some("worker_drain_detached") => {
            let remaining = items(get(event, "remaining"))?
                .iter()
                .filter(|entry| matches!(entry.as_ref(), Value::Dict(_)))
                .map(|entry| get(entry, "pid").py_str())
                .collect::<Result<Vec<_>>>()?;
            let target = get(event, "target_repo");
            let target = if target.truthy() {
                target.py_str()?
            } else {
                "<repo>".into()
            };
            format!("job {job} worker drain detached: {} owned process(es) still running ({}) -- end them, then workflow-controller resume {target}",
                remaining.len(), remaining.join(", "))
        }
        _ if unhashable(name) => {
            let kind = name.type_name();
            return Err(type_error(format!(
                "cannot use '{kind}' as a set element (unhashable type: '{kind}')"
            )));
        }
        _ => format!("job {job} {}", name.py_str()?),
    })
}

fn worker_state_text(event: &Value, name: &str) -> Result<String> {
    let state = name
        .strip_prefix("worker_")
        .unwrap_or(name)
        .to_ascii_uppercase();
    let mut head = format!("job {} worker {state}", get(event, "job_id").py_str()?);
    if event
        .get("state_changed")
        .is_some_and(|changed| !changed.truthy())
    {
        head.push_str(" (update)");
    }
    let mut parts = Vec::new();
    let turns = get(event, "turns");
    if matches!(turns, Value::Int(_) | Value::Bool(_)) {
        parts.push(format!("turns {}", turns.py_str()?));
    }
    let tasks = join_text(&items(get(event, "tasks"))?)?;
    if !tasks.is_empty() {
        parts.push(format!("tasks {}", tasks.join(" ")));
    }
    let wakeups = items(get(event, "wakeups"))?
        .iter()
        .filter(|w| matches!(w.as_ref(), Value::Dict(_)))
        .map(|w| {
            Ok(format!(
                "{}={}",
                get(w, "tool_use_id").py_str()?,
                get(w, "state").py_str()?
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    if !wakeups.is_empty() {
        parts.push(format!("wakeups {}", wakeups.join(" ")));
    }
    let brackets = items(get(event, "command_lifecycles"))?
        .iter()
        .map(|id| uuid8(id))
        .collect::<Result<Vec<_>>>()?;
    if !brackets.is_empty() {
        parts.push(format!("harness commands {}", brackets.join(" ")));
    }
    let owned = get(event, "owned_processes");
    if owned.truthy() {
        parts.push(format!("owned processes {}", owned.py_str()?));
    }
    if !parts.is_empty() {
        head.push_str(": ");
        head.push_str(&parts.join(", "));
    }
    Ok(head)
}

fn run_text(event: &Value, clock: &Clock) -> Result<String> {
    let name = get(event, "event");
    let field = |key| get(event, key).py_str();
    Ok(match as_str(name) {
        Some("run_started") => format!("run {} started", field("run_id")?),
        Some("step_started") => format!("step {}", field("n")?),
        Some("job_started") => format!("job {} started", field("job_id")?),
        Some("job_ended") => format!("job {} ended: {}", field("job_id")?, field("status")?),
        Some("handoff_detected") => "generation handoff detected".into(),
        Some("no_action") => format!(
            "no action at {}: {}",
            field("observed_phase")?,
            field("reason")?
        ),
        Some("waiting") => format!("waiting at {} until {}", field("gate")?, field("deadline")?),
        Some("usage_paused") => {
            let until = get(event, "waiting_until");
            let tail = if matches!(until, Value::None) {
                "not waiting (exit 17)".into()
            } else {
                format!("waiting until {}", clock.epoch_text(until)?)
            };
            format!(
                "usage paused ({} {}): {}; {tail}",
                field("provider")?,
                field("window")?,
                field("reason")?
            )
        }
        Some("usage_resumed") => format!("usage resumed: {} job admitted", field("provider")?),
        Some("run_ended") => format!("run ended: exit {}", field("exit_code")?),
        Some("run_interrupted") => "run interrupted".into(),
        _ => format!("run {}", name.py_str()?),
    })
}

fn tool_result_text(event: &Value) -> Result<String> {
    let lines = items(get(event, "lines"))?;
    let name = get(event, "name").py_str()?;
    let status = if get(event, "is_error").truthy() {
        "error"
    } else {
        "ok"
    };
    let mut text = format!("result {name} {status}:");
    if let Some((first, rest)) = lines.split_first() {
        text.push(' ');
        text.push_str(&first.py_str()?);
        for (index, line) in rest.iter().enumerate() {
            let Some(line) = as_str(line) else {
                return Err(type_error(format!(
                    "sequence item {}: expected str instance, {} found",
                    index + 1,
                    line.type_name()
                )));
            };
            text.push('\n');
            text.push_str(line);
        }
    }
    let more = get(event, "more");
    if more.truthy() {
        text.push_str(&format!("\n... ({} more lines)", more.py_str()?));
    }
    Ok(text)
}

fn background_task_text(event: &Value) -> Result<String> {
    let field = |key| get(event, key).py_str();
    Ok(match as_str(get(event, "event")) {
        Some("listed") => {
            let ids = join_text(&items(get(event, "task_ids"))?)?;
            let mut text = format!("background tasks: {} listed", ids.len());
            if !ids.is_empty() {
                text.push_str(&format!(" ({})", ids.join(" ")));
            }
            text
        }
        Some("started") => format!(
            "background task {} started: {}",
            field("task_id")?,
            field("description")?
        ),
        _ => {
            let mut text = format!("background task {} {}", field("task_id")?, field("event")?);
            let status = get(event, "status");
            if status.truthy() {
                text.push_str(&format!(": {}", status.py_str()?));
            }
            text
        }
    })
}

/// Formats the body of a presentation event.
pub fn body(event: &Value, clock: &Clock) -> Result<String> {
    let field = |key| get(event, key).py_str();
    Ok(match as_str(get(event, "kind")) {
        Some("worker_init") => format!(
            "worker session {} model {} permission {}",
            field("session_id")?,
            field("model")?,
            field("permission_mode")?
        ),
        Some("text") => {
            let text = event
                .get("text")
                .map(Value::py_str)
                .transpose()?
                .unwrap_or_default();
            splitlines(&text, false)
                .iter()
                .map(|line| wrap_preserving_whitespace(line, WRAP_WIDTH).join("\n"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        Some("tool_use") => format!("tool {}: {}", field("name")?, field("summary")?),
        Some("tool_result") => tool_result_text(event)?,
        Some("worker_result") => format!(
            "worker result: {}, is_error={}, turns={}, cost={}, duration={}ms",
            field("subtype")?,
            field("is_error")?,
            field("num_turns")?,
            field("total_cost_usd")?,
            field("duration_ms")?
        ),
        Some("background_task") => background_task_text(event)?,
        Some("harness_command") => format!(
            "harness command {} {}",
            uuid8(get(event, "command_uuid"))?,
            field("state")?
        ),
        Some("stderr") => format!("stderr: {}", field("line")?),
        Some("job_event") => job_text(event)?,
        Some("run_event") => run_text(event, clock)?,
        Some("notice") => field("message")?,
        Some("raw") => field("line")?,
        _ => format!("unknown event {}", field("type")?),
    })
}

/// Formats an event with a local clock and an indented continuation prefix.
pub fn render_text(event: &Value, clock: &Clock) -> Result<String> {
    let time = clock.clock(get(event, "at"))?;
    let source = event
        .get("source")
        .map(Value::py_str)
        .transpose()?
        .unwrap_or_default();
    let prefix = format!("{time} {source:<6} ");
    let mut text = prefix.clone();
    text.push_str(
        &body(event, clock)?.replace('\n', &format!("\n{}", " ".repeat(prefix.chars().count()))),
    );
    Ok(text)
}

/// Serializes an event as one JSON object with sorted keys.
pub fn render_json(event: &Value) -> Result<String> {
    value::dumps_with(event, &DumpOptions::SORTED)
}
