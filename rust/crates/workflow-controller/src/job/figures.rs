//! The figures in the record of an ended job: `telemetry`, and what it used. They only inform, so a
//! figure that cannot be found is a note in the record and never an error.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_join, py_normalize, py_parent};

use super::record::set;
use super::{dict, string};
use crate::review::{LaunchResult, ReviewHarness};
use crate::telemetry::{self, PROBLEM_NO_STREAM};
use crate::usage_record::{self, UsageRecord};
use crate::value::Value;
use crate::worker_stream;

type Read<T> = Result<T, WorkflowError>;

/// Who saw the worker run.
#[derive(Clone, Copy)]
pub(crate) enum Ran<'a> {
    /// This Controller, since then.
    Here { spawned_at: &'a Value },
    /// An earlier one: the event log says when the worker began, and the last write to its stream
    /// when it ended at the latest.
    Before,
}

/// The `telemetry` block of a completed worker job: the figures of its stream, the seconds that the
/// job and its worker took, and what the figures are to be grouped by.
///
/// When processes of its group outlived the worker, `worker_group_drain` says when it ended.
pub(crate) fn telemetry_block(
    record: &Value,
    streams: &Value,
    completed_at: &Value,
    ran: Ran<'_>,
) -> Value {
    let block = || -> Read<Value> {
        let stdout = match streams.get("stdout_path") {
            Some(Value::Str(path)) => Path::new(path),
            Some(other) => {
                let kind = other.type_name();
                let message = format!("expected str, bytes or os.PathLike object, not {kind}");
                return Err(WorkflowError::builtin("TypeError", message));
            }
            None => return Err(WorkflowError::builtin("KeyError", "'stdout_path'")),
        };
        let mut block = telemetry::session_block(&telemetry::read_worker_stdout(stdout)?)?;
        let drain = record.get("worker_group_drain");
        let exited_at = drain.and_then(|drain| drain.get("direct_child_exited_at"));
        let exited_at = exited_at.filter(|at| at.truthy()).cloned();
        let (spawned_at, exited_at) = match ran {
            Ran::Here { spawned_at } => (
                spawned_at.clone(),
                exited_at.unwrap_or(completed_at.clone()),
            ),
            Ran::Before => {
                let events = recorded_events(streams, stdout)?;
                let spawned_at = telemetry::first_event_time(&events, &string("worker_spawned"))?;
                let exited_at = match exited_at {
                    Some(at) => at,
                    None => string(telemetry::mtime_time(stdout)?),
                };
                (spawned_at.map_or(Value::None, string), exited_at)
            }
        };
        let created_at = record.get("created_at").unwrap_or(&Value::None);
        let seconds =
            |from, to| telemetry::seconds_between(from, to).map_or(Value::None, Value::int);
        set(&mut block, "job_seconds", seconds(created_at, completed_at));
        set(
            &mut block,
            "worker_seconds",
            seconds(&spawned_at, &exited_at),
        );
        add_dimensions(&mut block, record)?;
        Ok(block)
    };
    block().unwrap_or_else(|error| telemetry::failed_block(&error))
}

fn add_dimensions(block: &mut Value, record: &Value) -> Read<()> {
    if let Value::Dict(dimensions) = telemetry::dimensions(record)? {
        for (key, value) in dimensions {
            set(block, &key, value);
        }
    }
    Ok(())
}

/// The events of the job's log: at the recorded path, or beside the stream when that is no text.
fn recorded_events(streams: &Value, stdout: &Path) -> Read<Vec<Value>> {
    let recorded = streams.get("events_path").unwrap_or(&Value::None);
    let path = match recorded {
        Value::Str(path) if !path.is_empty() => path.clone(),
        _ => path_text(&py_join(
            &py_parent(&py_normalize(stdout)),
            Path::new("events.jsonl"),
        )),
    };
    telemetry::read_events(Path::new(&path))
}

/// The key and the value that `built` adds to a job record: its figures, or why there are none.
pub(crate) fn usage_field(built: Read<UsageRecord>) -> (&'static str, Value) {
    match built {
        Ok(figures) => ("usage_record", figures.to_dict()),
        Err(error) => {
            let reason = format!("{}: {}", error.class(), error.message());
            ("usage_record_failed", string(reason))
        }
    }
}

/// What a worker used, from the results in its stream.
pub(crate) fn worker_usage_field(stdout_path: &Path) -> (&'static str, Value) {
    let read = || {
        let data = telemetry::read_worker_stdout(&py_normalize(stdout_path))?;
        let stream = worker_stream::read_stream(&data, None)?;
        let results = stream.results().map(|(event, _, _)| event);
        let results: Vec<Value> = results.cloned().collect();
        usage_record::from_claude_results(&results, &Value::None, &Value::None)
    };
    usage_field(read())
}

/// The `telemetry` block of a functional tester that ran in Codex, which has no stream. `seconds` is
/// how long it ran.
pub(crate) fn codex_tester_telemetry(record: &Value, seconds: &Value) -> Value {
    let block = || -> Read<Value> {
        let mut block = worker_stream::session_telemetry(std::iter::empty())?;
        let problem = dict(vec![
            ("kind", string(PROBLEM_NO_STREAM)),
            ("path", Value::None),
        ]);
        set(&mut block, "problems", Value::List(vec![problem]));
        set(&mut block, "job_seconds", seconds.clone());
        add_dimensions(&mut block, record)?;
        Ok(block)
    };
    block().unwrap_or_else(|error| telemetry::failed_block(&error))
}

/// What a review used. Codex keeps its sessions, and their files hold the figures of every attempt;
/// Claude's attempts are summed up in the facts of the launch.
pub(crate) fn review_usage_field(
    harness: &ReviewHarness,
    launched: &LaunchResult,
    model: &str,
    wall_ms: &Value,
) -> (&'static str, Value) {
    let fact = |name| launched.get(name).unwrap_or(&Value::None);
    let failed = fact("usage_reasoning_failed");
    if failed.truthy() {
        return ("usage_record_failed", failed.clone());
    }
    let (model, table) = (&string(model), &Value::None);
    usage_field(match harness.keeps_sessions {
        true => {
            let rollouts = match fact("usage_rollouts") {
                Value::List(rollouts) => rollouts.as_slice(),
                _ => &[],
            };
            usage_record::from_codex_rollouts(rollouts, model, wall_ms, table)
        }
        false => {
            let (block, reasoning) = (fact("telemetry"), fact("usage_reasoning"));
            usage_record::from_claude_block(block, reasoning, model, wall_ms, table)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_of_a_log_is_a_text() {
        let folder = std::env::temp_dir().join(format!("wc-c45-log-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("events.jsonl"), "{\"event\": \"beside\"}\n").unwrap();
        // The number of an open file.
        let other = std::fs::File::open(folder.join("events.jsonl")).unwrap();
        let number = std::os::fd::AsRawFd::as_raw_fd(&other).into();
        let streams = Value::Dict(vec![("events_path".to_owned(), Value::int(number))]);
        let found = recorded_events(&streams, &folder.join("stdout"));
        std::fs::remove_dir_all(&folder).unwrap();
        let events = found.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].get("event"), Some(&string("beside")));
        // Nor is the number of a stream opened.
        let failure = |streams: Vec<(String, Value)>| {
            let (none, streams) = (Value::Dict(vec![]), Value::Dict(streams));
            telemetry_block(&none, &streams, &Value::None, Ran::Before)
        };
        let failed =
            |class, message: &str| telemetry::failed_block(&WorkflowError::builtin(class, message));
        let of = |value| failure(vec![("stdout_path".to_owned(), value)]);
        let text = "expected str, bytes or os.PathLike object, not ";
        for (value, kind) in [(Value::int(number), "int"), (Value::None, "NoneType")] {
            assert_eq!(of(value), failed("TypeError", &format!("{text}{kind}")));
        }
        assert_eq!(failure(vec![]), failed("KeyError", "'stdout_path'"));
    }
}
