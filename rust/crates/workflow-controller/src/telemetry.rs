//! Reads and presents job telemetry.

mod table;
mod times;

use std::{
    io,
    path::{Path, PathBuf},
};

use workflow_core::{
    errors::WorkflowError,
    pyfmt::{
        conv::refuse_nul_path,
        os::{
            is_not_found, oserror_class, oserror_text, py_join, py_normalize, py_parent,
            read_bytes, str_units,
        },
        py_repr_code_points,
    },
};

use crate::{
    harness, pynum,
    pynum::Num,
    usage::history_line,
    value::{self, Value},
    worker_stream,
};

pub use table::{groups, render_text, round_label, rows, RowFilters, GROUPINGS};
pub use times::{mtime_time, parse_since, parse_time, seconds_between, UtcTime};

/// The review mode used by older records.
pub const LEGACY_REVIEW_MODE: &str = "cross-model";
/// The problem reported when telemetry raises an exception.
pub const PROBLEM_TELEMETRY_FAILED: &str = "telemetry_failed";
/// The problem reported when a worker stream cannot be read.
pub const PROBLEM_NO_STREAM: &str = "no_stream";

type Result<T> = std::result::Result<T, WorkflowError>;

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn mapping(value: &Value) -> bool {
    matches!(value, Value::Dict(_))
}

fn text(value: &Value) -> Option<&str> {
    match value {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn type_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("TypeError", message)
}

fn require_mapping(value: &Value) -> Result<()> {
    if mapping(value) {
        return Ok(());
    }
    Err(WorkflowError::builtin(
        "AttributeError",
        format!("'{}' object has no attribute 'get'", value.type_name()),
    ))
}

fn key_error(key: &Value) -> Result<WorkflowError> {
    Ok(WorkflowError::builtin("KeyError", key.py_repr()?))
}

pub(crate) fn item<'a>(value: &'a Value, key: &str) -> Result<&'a Value> {
    match value {
        Value::Dict(_) => value.get(key).ok_or_else(|| {
            WorkflowError::builtin("KeyError", workflow_core::pyfmt::py_repr_str(key))
        }),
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

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

fn string(value: Option<&str>) -> Value {
    value.map_or(Value::None, |s| Value::Str(s.to_owned()))
}

fn number(value: &Value) -> Option<Num> {
    match value {
        Value::Int(_) | Value::Float(_) => Num::from_value(value),
        _ => None,
    }
}

/// Reads the worker's persisted stdout.
pub fn read_worker_stdout(path: &Path) -> Result<Vec<u8>> {
    refuse_nul_path(path, None)?;
    read_bytes(path).map_err(|error| path_error(&error.err, error.at_open.then_some(path)))
}

fn path_error(error: &io::Error, path: Option<&Path>) -> WorkflowError {
    let mut message = oserror_text(error, None, None);
    if let Some(path) = path {
        message.push_str(": ");
        message.push_str(&py_repr_code_points(&str_units(
            path.as_os_str().as_encoded_bytes(),
        )));
    }
    WorkflowError::builtin(oserror_class(error.raw_os_error().unwrap_or(0)), message)
}

/// Totals the results of one worker stream.
pub fn session_block(data: &[u8]) -> Result<Value> {
    let stream = worker_stream::read_stream(data, None)?;
    worker_stream::session_telemetry(stream.results().map(|(event, _, _)| event))
}

/// Returns the review mode and whether the review was lowered.
pub fn review_columns(record: &Value) -> Result<(Option<&str>, bool)> {
    require_mapping(record)?;
    let review = get(record, "review");
    if text(get(record, "kind")) != Some("review") || !mapping(review) {
        return Ok((None, false));
    }
    let mode = text(get(review, "mode")).unwrap_or(LEGACY_REVIEW_MODE);
    Ok((
        Some(mode),
        matches!(get(review, "lowered"), Value::Bool(true)),
    ))
}

/// Returns the recorded route and runtime dimensions.
pub fn dimensions(record: &Value) -> Result<Value> {
    require_mapping(record)?;
    let route = get(record, "worker_route");
    let runtime = get(record, "controller_runtime");
    let harness_name =
        text(get(route, "harness")).unwrap_or_else(|| harness::worker_adapter().name);
    let mut fields = vec![
        ("role".into(), get(route, "role").clone()),
        ("model".into(), get(route, "model").clone()),
        ("effort".into(), get(route, "effort").clone()),
        ("harness".into(), Value::Str(harness_name.into())),
        (
            "workflow_version".into(),
            get(record, "target_workflow_version").clone(),
        ),
        ("controller_version".into(), get(runtime, "version").clone()),
    ];
    let selection = get(route, "selection");
    if mapping(selection) {
        let skipped = match get(selection, "skipped") {
            Value::List(items) => items
                .iter()
                .filter(|item| mapping(item))
                .map(|item| get(item, "cause").clone())
                .collect(),
            _ => Vec::new(),
        };
        fields.push(("chain_position".into(), get(selection, "position").clone()));
        fields.push(("chain_skipped".into(), Value::List(skipped)));
    }
    Ok(Value::Dict(fields))
}

/// Builds a block from an exception's class and text.
pub fn failed_block(error: &WorkflowError) -> Value {
    object([
        ("version", Value::int(worker_stream::TELEMETRY_VERSION)),
        ("failed", Value::Bool(true)),
        (
            "problems",
            Value::List(vec![object([
                ("kind", string(Some(PROBLEM_TELEMETRY_FAILED))),
                ("error", Value::Str(error.frame_text())),
            ])]),
        ),
    ])
}

/// Reads the objects in the job's event log.
pub fn read_events(path: &Path) -> Result<Vec<Value>> {
    refuse_nul_path(path, None)?;
    let bytes = match read_bytes(path) {
        Ok(bytes) => bytes,
        Err(error) if is_not_found(&error.err) => return Ok(Vec::new()),
        Err(error) => return Err(path_error(&error.err, error.at_open.then_some(path))),
    };
    let decoded = String::from_utf8_lossy(&bytes);
    let mut events = Vec::new();
    for line in decoded.split([
        '\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}',
    ]) {
        if let Some(event @ Value::Dict(_)) = history_line(line) {
            events.push(event);
        }
    }
    Ok(events)
}

/// Returns the time of the first matching event.
pub fn first_event_time<'a>(events: &'a [Value], name: &Value) -> Result<Option<&'a str>> {
    for event in events {
        require_mapping(event)?;
        if get(event, "event") == name {
            return Ok(text(get(event, "at")));
        }
    }
    Ok(None)
}

/// Returns whether a record launched a worker.
pub fn is_worker_job(record: &Value) -> Result<bool> {
    require_mapping(record)?;
    Ok(["telemetry", "worker_streams", "worker"]
        .iter()
        .any(|key| mapping(get(record, key))))
}

/// Returns whether a record is an external review job.
pub fn is_courier_job(record: &Value) -> Result<bool> {
    require_mapping(record)?;
    Ok(text(get(record, "kind")) == Some("review")
        && text(get(get(record, "review"), "action_id")).is_some())
}

fn stdout_path(record: &Value) -> Option<&str> {
    ["worker_streams", "worker"]
        .iter()
        .find_map(|key| text(get(get(record, key), "stdout_path")))
}

fn events_path(record: &Value, stdout: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = text(get(get(record, "worker_streams"), "events_path")) {
        return Some(py_normalize(Path::new(path)));
    }
    let path = Path::new(stdout.filter(|path| !path.is_empty())?);
    Some(py_join(&py_parent(path), Path::new("events.jsonl")))
}

fn derive(record: &Value) -> Result<Value> {
    require_mapping(record)?;
    let stdout = stdout_path(record);
    let stream = match stdout.filter(|path| !path.is_empty()) {
        Some(path) => match read_worker_stdout(Path::new(path)) {
            Ok(data) => Some(session_block(&data)?),
            Err(error) if error.is_a("OSError") => None,
            Err(error) => return Err(error),
        },
        None => None,
    };
    let mut fields = match stream {
        Some(Value::Dict(fields)) => fields,
        _ => {
            let Value::Dict(mut fields) = worker_stream::session_telemetry([])? else {
                unreachable!("session telemetry returns a dictionary");
            };
            fields.push((
                "problems".into(),
                Value::List(vec![object([
                    ("kind", string(Some(PROBLEM_NO_STREAM))),
                    ("path", string(stdout)),
                ])]),
            ));
            fields
        }
    };
    let events =
        events_path(record, stdout).map_or_else(|| Ok(Vec::new()), |path| read_events(&path))?;
    let time = |name| first_event_time(&events, &Value::Str(name));
    let completed = time("completed".into())?;
    let exited = time("worker_exited".into())?
        .filter(|s| !s.is_empty())
        .or(completed);
    let job_seconds = seconds_between(get(record, "created_at"), &string(completed));
    let worker_seconds = seconds_between(&string(time("worker_spawned".into())?), &string(exited));
    fields.extend([
        (
            "job_seconds".into(),
            job_seconds.map_or(Value::None, Value::int),
        ),
        (
            "worker_seconds".into(),
            worker_seconds.map_or(Value::None, Value::int),
        ),
    ]);
    if let Value::Dict(dimensions) = dimensions(record)? {
        fields.extend(dimensions);
    }
    Ok(value::dict_from_pairs(fields))
}

/// Derives telemetry and wall times from the files of an older record.
pub fn derive_block(record: &Value) -> Result<Value> {
    let block = match derive(record) {
        Ok(block) => block,
        Err(error) if error.is_domain_refusal() => return Err(error),
        Err(error) => failed_block(&error),
    };
    let Value::Dict(mut fields) = block else {
        unreachable!("derived telemetry returns a dictionary");
    };
    fields.push(("derived".into(), Value::Bool(true)));
    Ok(Value::Dict(fields))
}

/// Returns the record's own, kept review, or derived telemetry.
pub fn record_block(record: &Value) -> Result<Value> {
    require_mapping(record)?;
    let block = get(record, "telemetry");
    if mapping(block) {
        return Ok(block.clone());
    }
    if is_courier_job(record)? {
        let kept = get(get(record, "review"), "telemetry");
        return Ok(if mapping(kept) {
            kept.clone()
        } else {
            Value::None
        });
    }
    if is_worker_job(record)? {
        return derive_block(record);
    }
    Ok(Value::None)
}

/// Returns whether a block has no usable session figures.
pub fn unavailable(block: &Value) -> bool {
    if !mapping(block) || get(block, "failed").truthy() {
        return true;
    }
    match get(block, "results") {
        Value::Bool(value) => !value,
        Value::Int(value) => value == "0",
        _ => true,
    }
}

/// Totals the four token figures when all are numeric.
pub fn token_total(block: &Value) -> Result<Value> {
    require_mapping(block)?;
    let tokens = get(block, "tokens");
    let numbers =
        ["input", "output", "cache_creation", "cache_read"].map(|key| number(get(tokens, key)));
    let [Some(input), Some(output), Some(creation), Some(read)] = numbers else {
        return Ok(Value::None);
    };
    Ok(pynum::sum([&input, &output, &creation, &read])?.into())
}

/// Returns the telemetry detail attached to a completed event.
pub fn completed_summary(block: &Value) -> Result<Value> {
    require_mapping(block)?;
    if get(block, "failed").truthy() {
        return Ok(Value::Str("failed".into()));
    }
    let mut fields: Vec<_> = [
        "results",
        "turns",
        "cost_usd",
        "duration_api_ms",
        "job_seconds",
        "worker_seconds",
    ]
    .iter()
    .map(|key| ((*key).into(), get(block, key).clone()))
    .collect();
    fields.push(("tokens".into(), token_total(block)?));
    Ok(Value::Dict(fields))
}

/// Formats a cost for a job summary.
pub fn money_text(value: &Value) -> Result<String> {
    Ok(match number(value) {
        Some(number) => format!("cost ${}", pynum::format_fixed(number.to_f64()?, 2)),
        None => "cost unknown".into(),
    })
}

/// Formats the available figures for a job.
pub fn summary_text(summary: &Value) -> Result<String> {
    let results = get(summary, "results");
    if !mapping(summary)
        || get(summary, "failed").truthy()
        || *results == Value::None
        || *results == Value::int(0)
    {
        return Ok("telemetry unavailable".into());
    }
    let tokens = get(summary, "tokens");
    let tokens = if mapping(tokens) {
        token_total(summary)?
    } else {
        tokens.clone()
    };
    let mut parts = vec![money_text(get(summary, "cost_usd"))?];
    if let Some(turns) = number(get(summary, "turns")) {
        parts.push(format!("{} turns", turns.text()?));
    }
    if let Some(tokens) = number(&tokens) {
        parts.push(format!("{} tokens", tokens.format_grouped()?));
    }
    if let Some(duration) = number(get(summary, "duration_api_ms")) {
        parts.push(format!(
            "API {} s",
            pynum::round_to_int(duration.div(1000)?)?
        ));
    }
    for (key, label) in [("job_seconds", "job"), ("worker_seconds", "worker")] {
        if let Some(seconds) = number(get(summary, key)) {
            parts.push(format!("{label} {} s", seconds.text()?));
        }
    }
    Ok(parts.join(", "))
}

fn job_key(record: &Value) -> Result<(String, String)> {
    Ok((
        get(record, "created_at").py_str()?,
        get(record, "job_id").py_str()?,
    ))
}

/// Returns the newest record carrying its own telemetry.
pub fn last_finished<'a>(records: &'a [Value], target_repo: &Value) -> Result<Option<&'a Value>> {
    let mut candidates = Vec::new();
    for record in records {
        require_mapping(record)?;
        if mapping(get(record, "telemetry"))
            && (*target_repo == Value::None || get(record, "target_repo") == target_repo)
        {
            candidates.push(record);
        }
    }
    let mut last = None;
    for record in candidates {
        let key = job_key(record)?;
        if last.as_ref().is_none_or(|(best, _)| key > *best) {
            last = Some((key, record));
        }
    }
    Ok(last.map(|(_, record)| record))
}

/// Builds the last-job telemetry object for JSON output.
pub fn last_job_entry(record: &Value) -> Result<Value> {
    require_mapping(record)?;
    Ok(object([
        ("job_id", get(record, "job_id").clone()),
        ("status", get(record, "status").clone()),
        ("work_item_id", get(record, "work_item_id").clone()),
        ("telemetry", completed_summary(item(record, "telemetry")?)?),
    ]))
}

/// Formats the last job's telemetry line.
pub fn last_job_text(record: &Value) -> Result<String> {
    require_mapping(record)?;
    let work_item = get(record, "work_item_id");
    Ok(format!(
        "last job telemetry: {} ({}, {}): {}",
        get(record, "job_id").py_str()?,
        get(record, "status").py_str()?,
        if work_item.truthy() {
            work_item.py_str()?
        } else {
            "none".into()
        },
        summary_text(get(record, "telemetry"))?,
    ))
}
