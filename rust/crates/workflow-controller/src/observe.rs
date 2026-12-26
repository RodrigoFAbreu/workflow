//! Reads and presents logs and records.

mod activity;
mod diagnosis;
mod follow;
mod follower;
mod normalise;
mod process;
mod records;
mod render;
mod sink;
mod tail;
mod time;

use crate::job::JobError;
use crate::value::Value;
use std::borrow::Cow;
use workflow_core::errors::WorkflowError;

pub use activity::*;
use diagnosis::recorded_minutes;
pub use diagnosis::{
    age_text, diagnosis_lines, live_not_owned, minutes, pids_text, plural, seconds_text,
    stream_diagnosis, waiting_text,
};
pub use follow::{Follow, SystemTiming, Timing};
pub use follower::{LineSink, FINAL_EVENT_GRACE_SECONDS, HEARTBEAT_SECONDS, REPLAY_EVENTS};
pub use normalise::{normalise, notice, Tools};
pub use process::{controller_liveness, worker_liveness};
pub use records::*;
pub use render::{body, render_json, render_text};
pub use sink::{FdSink, PIPE_RESERVE_BYTES, WRITE_WAIT};
pub use tail::{Tail, TailIter, POLL_INTERVAL};
pub use time::{parse_at, Clock, RecordedTime};

type Result<T> = std::result::Result<T, WorkflowError>;

impl From<WorkflowError> for JobError {
    fn from(error: WorkflowError) -> Self {
        JobError::Raised(error)
    }
}

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn as_str(value: &Value) -> Option<&str> {
    match value {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

fn string(text: impl Into<String>) -> Value {
    Value::Str(text.into())
}

fn type_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("TypeError", message)
}

fn unhashable(value: &Value) -> bool {
    matches!(value, Value::List(_) | Value::Dict(_))
}

fn unhashable_error(value: &Value) -> WorkflowError {
    type_error(format!("unhashable type: '{}'", value.type_name()))
}

fn iterable(value: &Value) -> Result<Vec<Cow<'_, Value>>> {
    Ok(match value {
        Value::List(items) => items.iter().map(Cow::Borrowed).collect(),
        Value::Dict(items) => items
            .iter()
            .map(|(key, _)| Cow::Owned(string(key)))
            .collect(),
        Value::Str(text) => text.chars().map(|ch| Cow::Owned(string(ch))).collect(),
        _ => {
            return Err(type_error(format!(
                "'{}' object is not iterable",
                value.type_name()
            )))
        }
    })
}

fn items(value: &Value) -> Result<Vec<Cow<'_, Value>>> {
    if value.truthy() {
        iterable(value)
    } else {
        Ok(Vec::new())
    }
}

fn join_text(items: &[Cow<'_, Value>]) -> Result<Vec<String>> {
    items.iter().map(|item| item.py_str()).collect()
}

fn uuid8(value: &Value) -> Result<String> {
    if matches!(value, Value::None) {
        Ok("unknown".into())
    } else {
        Ok(value.py_str()?.chars().take(8).collect())
    }
}
