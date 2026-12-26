//! Reads provider usage windows and stores the shared budget record.

mod accounting;
mod calls;
mod events;
mod notify;
mod readings;
mod record;
#[cfg(test)]
mod tests;
pub(crate) mod ticker;

pub(crate) use accounting::*;
pub(crate) use calls::*;
pub(crate) use events::*;
pub(crate) use notify::notify;
pub(crate) use readings::*;
pub(crate) use record::*;

use workflow_core::{errors::WorkflowError, pyfmt::py_repr_str};

use crate::value::{Pairs, Value};
use crate::workflow_contract::set;

pub(crate) const PROVIDER_CLAUDE: &str = "claude";
pub(crate) const PROVIDER_CODEX: &str = "codex";
pub(crate) const PROVIDERS: [&str; 2] = [PROVIDER_CLAUDE, PROVIDER_CODEX];
pub(crate) const FIVE_HOUR: &str = "five_hour";
pub(crate) const WEEKLY: &str = "weekly";
pub(crate) const WINDOWS: [&str; 2] = [FIVE_HOUR, WEEKLY];
pub(crate) const WINDOW_SECONDS: [(&str, i64); 2] = [(FIVE_HOUR, 5 * 3600), (WEEKLY, 7 * 86400)];
pub(crate) const WINDOW_JITTER_SECONDS: i64 = 120;

pub(crate) const USAGE_FILE: &str = "usage.json";
pub(crate) const EVENTS_FILE: &str = "usage-events.jsonl";
pub(crate) const RECORD_VERSION: i64 = 2;

pub(crate) const LEDGER_MAX_ENTRIES: usize = 1000;
pub(crate) const LEDGER_MAX_AGE_SECONDS: i64 = 30 * 86400;
pub(crate) const SETTLED_MAX_AGE_SECONDS: i64 = 90 * 86400;
pub(crate) const RUN_SPEND_MAX_AGE_SECONDS: i64 = 90 * 86400;
pub(crate) const ABANDON_AFTER_SECONDS: i64 = 7 * 86400;
pub(crate) const FORECAST_SAMPLE: usize = 20;

pub(crate) const CODEX_TAIL_BYTES: u64 = 1 << 20;
pub(crate) const CODEX_FILES_SCANNED: i64 = 3;
pub(crate) const CODEX_WINDOW_MINUTES: [(i64, &str); 2] = [(300, FIVE_HOUR), (10080, WEEKLY)];
pub(crate) const CLAUDE_WINDOW_KEYS: [(&str, &str); 2] =
    [("five_hour", FIVE_HOUR), ("seven_day", WEEKLY)];

pub(crate) const GO: &str = "go";
pub(crate) const OUTCOME_OK: &str = "ok";
pub(crate) const OUTCOME_NOT_STARTED: &str = "not_started";
pub(crate) const RENEWED: &str = "renewed";
pub(crate) const REVIVED: &str = "revived";
pub(crate) const UNKNOWN: &str = "unknown";
pub(crate) const COMPLETE_CHARGED: &str = "charged";
pub(crate) const COMPLETE_NOT_STARTED: &str = "not_started";
pub(crate) const COMPLETE_NOOP: &str = "noop";

pub(crate) const NUMBER_LIMIT: i64 = 253402300799;
pub(crate) const PERCENT_LIMIT: f64 = 1e6;

pub(crate) type Result<T> = std::result::Result<T, WorkflowError>;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn obj<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Dict(entries.map(|(key, value)| (key.to_owned(), value)).into())
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn type_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("TypeError", message)
}

fn require_get(value: &Value) -> Result<()> {
    if matches!(value, Value::Dict(_)) {
        return Ok(());
    }
    Err(WorkflowError::builtin(
        "AttributeError",
        format!("'{}' object has no attribute 'get'", value.type_name()),
    ))
}

pub(crate) fn index<'a>(value: &'a Value, key: &str) -> Result<&'a Value> {
    match value {
        Value::Dict(_) => value
            .get(key)
            .ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(key))),
        Value::List(_) => Err(type_error(
            "list indices must be integers or slices, not str",
        )),
        Value::Str(_) => Err(type_error("string indices must be integers, not 'str'")),
        _ => Err(type_error(format!(
            "'{}' object is not subscriptable",
            value.type_name()
        ))),
    }
}
