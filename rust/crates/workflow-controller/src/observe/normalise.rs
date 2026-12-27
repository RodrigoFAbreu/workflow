use std::{borrow::Cow, collections::HashMap};

use workflow_core::pyfmt::splitlines;

use crate::{
    usage::{read_text_line, Line},
    value::{self, DumpOptions, Value},
};

use super::{as_str, get, object, string, type_error, unhashable, unhashable_error, Result};

const TOOL_SUMMARY_LIMIT: usize = 200;
const TOOL_RESULT_LINES: usize = 20;
const THINKING: [&str; 2] = ["thinking", "redacted_thinking"];

/// Associates worker tool IDs with their names across lines.
pub type Tools = HashMap<String, Value>;

fn thinking(block: &Value) -> bool {
    as_str(get(block, "type")).is_some_and(|kind| THINKING.contains(&kind))
}

fn parse_object(line: &str) -> Option<value::Pairs> {
    match read_text_line(line) {
        Line::Json(Value::Dict(fields)) | Line::Repaired(Value::Dict(fields)) => Some(fields),
        _ => None,
    }
}

fn truncate(text: &str) -> String {
    if text.chars().nth(TOOL_SUMMARY_LIMIT).is_none() {
        return text.to_owned();
    }
    text.chars()
        .take(TOOL_SUMMARY_LIMIT - 3)
        .chain("...".chars())
        .collect()
}

fn tool_summary(name: &Value, input: &Value) -> Result<String> {
    if matches!(input, Value::Dict(_)) {
        if unhashable(name) {
            return Err(unhashable_error(name));
        }
        let key = match as_str(name) {
            Some("Bash") => Some("command"),
            Some("Read" | "Edit" | "Write" | "NotebookEdit") => Some("file_path"),
            Some("Grep" | "Glob") => Some("pattern"),
            _ => None,
        };
        if let Some(text) = key.and_then(|key| as_str(get(input, key))) {
            return Ok(truncate(text));
        }
    }
    let text =
        value::dumps_with(input, &DumpOptions::COMPACT_SORTED).or_else(|_| input.py_repr())?;
    Ok(truncate(&text))
}

fn result_text(content: &Value) -> Result<String> {
    Ok(match content {
        Value::None => String::new(),
        Value::List(blocks) => {
            let mut lines = Vec::new();
            for block in blocks {
                let index = lines.len();
                lines.push(match block {
                    Value::Dict(_) if as_str(get(block, "type")) == Some("text") => {
                        match block.get("text") {
                            None => String::new(),
                            Some(Value::Str(text)) => text.clone(),
                            Some(other) => {
                                return Err(type_error(format!(
                                    "sequence item {index}: expected str instance, {} found",
                                    other.type_name()
                                )))
                            }
                        }
                    }
                    Value::Dict(_) => format!("[{}]", get(block, "type").py_str()?),
                    _ => block.py_str()?,
                });
            }
            lines.join("\n")
        }
        _ => content.py_str()?,
    })
}

fn worker_result(obj: &Value) -> Value {
    object([
        ("kind", string("worker_result")),
        ("subtype", get(obj, "subtype").clone()),
        ("is_error", get(obj, "is_error").clone()),
        ("num_turns", get(obj, "num_turns").clone()),
        ("total_cost_usd", get(obj, "total_cost_usd").clone()),
        ("duration_ms", get(obj, "duration_ms").clone()),
    ])
}

fn background_task(obj: &Value, subtype: &str) -> Value {
    if subtype == "background_tasks_changed" {
        let ids = match get(obj, "tasks") {
            Value::List(tasks) => tasks
                .iter()
                .filter(|task| matches!(task, Value::Dict(_)))
                .map(|task| get(task, "task_id").clone())
                .collect(),
            _ => Vec::new(),
        };
        return object([
            ("kind", string("background_task")),
            ("event", string("listed")),
            ("task_ids", Value::List(ids)),
        ]);
    }
    let status = if subtype == "task_updated" {
        get(get(obj, "patch"), "status")
    } else {
        get(obj, "status")
    };
    let description = if subtype == "task_started" {
        get(obj, "description")
    } else {
        &Value::None
    };
    object([
        ("kind", string("background_task")),
        (
            "event",
            string(subtype.strip_prefix("task_").unwrap_or(subtype)),
        ),
        ("task_id", get(obj, "task_id").clone()),
        ("status", status.clone()),
        ("description", description.clone()),
    ])
}

fn content_blocks(obj: &Value) -> Cow<'_, [Value]> {
    match get(get(obj, "message"), "content") {
        Value::Str(text) => Cow::Owned(vec![object([
            ("type", string("text")),
            ("text", string(text)),
        ])]),
        Value::List(blocks) => Cow::Borrowed(blocks),
        _ => Cow::Borrowed(&[]),
    }
}

fn unknown(kind: Value) -> Value {
    object([("kind", string("unknown")), ("type", kind)])
}

fn assistant(obj: &Value, tools: &mut Tools) -> Result<Vec<Value>> {
    let mut events = Vec::new();
    for block in content_blocks(obj).iter() {
        if thinking(block) {
            continue;
        }
        let kind = get(block, "type");
        if unhashable(kind) {
            return Err(unhashable_error(kind));
        }
        let event = match as_str(kind) {
            Some("text") => object([
                ("kind", string("text")),
                (
                    "text",
                    string(
                        block
                            .get("text")
                            .map(Value::py_str)
                            .transpose()?
                            .unwrap_or_default(),
                    ),
                ),
            ]),
            Some("tool_use") => {
                let name = get(block, "name");
                if let Some(id) = as_str(get(block, "id")) {
                    tools.insert(id.to_owned(), name.clone());
                }
                object([
                    ("kind", string("tool_use")),
                    ("name", name.clone()),
                    ("summary", string(tool_summary(name, get(block, "input"))?)),
                ])
            }
            _ => unknown(string(format!("assistant/{}", kind.py_str()?))),
        };
        events.push(event);
    }
    Ok(events)
}

fn user(obj: &Value, tools: &Tools) -> Result<Vec<Value>> {
    let mut events = Vec::new();
    for block in content_blocks(obj).iter() {
        let kind = get(block, "type");
        if as_str(kind) != Some("tool_result") {
            events.push(unknown(string(format!("user/{}", kind.py_str()?))));
            continue;
        }
        let text = result_text(get(block, "content"))?;
        let lines = splitlines(&text, false);
        let id = get(block, "tool_use_id");
        if unhashable(id) {
            return Err(unhashable_error(id));
        }
        let name = as_str(id)
            .and_then(|id| tools.get(id))
            .unwrap_or(&Value::None);
        events.push(object([
            ("kind", string("tool_result")),
            ("name", name.clone()),
            ("is_error", Value::Bool(get(block, "is_error").truthy())),
            (
                "lines",
                Value::List(
                    lines
                        .iter()
                        .take(TOOL_RESULT_LINES)
                        .map(|&line| string(line))
                        .collect(),
                ),
            ),
            (
                "more",
                Value::Int(lines.len().saturating_sub(TOOL_RESULT_LINES).to_string()),
            ),
        ]));
    }
    Ok(events)
}

fn normalise_worker(obj: &Value, tools: &mut Tools) -> Result<Vec<Value>> {
    let kind = get(obj, "type");
    let event = match as_str(kind) {
        Some("system") => {
            let subtype = get(obj, "subtype");
            match as_str(subtype) {
                Some("init") => object([
                    ("kind", string("worker_init")),
                    ("session_id", get(obj, "session_id").clone()),
                    ("model", get(obj, "model").clone()),
                    (
                        "permission_mode",
                        obj.get("permissionMode")
                            .unwrap_or_else(|| get(obj, "permission_mode"))
                            .clone(),
                    ),
                ]),
                Some(
                    name @ ("task_started"
                    | "task_updated"
                    | "task_notification"
                    | "background_tasks_changed"),
                ) => background_task(obj, name),
                _ if unhashable(subtype) => return Err(unhashable_error(subtype)),
                _ => unknown(kind.clone()),
            }
        }
        Some("command_lifecycle") => object([
            ("kind", string("harness_command")),
            ("command_uuid", get(obj, "command_uuid").clone()),
            ("state", get(obj, "state").clone()),
        ]),
        Some("result") => worker_result(obj),
        Some("assistant") => return assistant(obj, tools),
        Some("user") => return user(obj, tools),
        None if matches!(kind, Value::None)
            && obj.get("session_id").is_some()
            && obj.get("is_error").is_some() =>
        {
            worker_result(obj)
        }
        _ => unknown(as_str(kind).map_or(Value::None, string)),
    };
    Ok(vec![event])
}

fn raw(line: &str) -> Value {
    object([("kind", string("raw")), ("line", string(line))])
}

fn events(source: &str, line: &str, tools: &mut Tools) -> Vec<Value> {
    if source == "stderr" {
        return vec![object([("kind", string("stderr")), ("line", string(line))])];
    }
    let Some(fields) = parse_object(line) else {
        return vec![raw(line)];
    };
    if matches!(source, "run" | "job") {
        let mut event = vec![
            ("kind".into(), string(format!("{source}_event"))),
            ("event".into(), Value::None),
            ("seq".into(), Value::None),
            ("at".into(), Value::None),
        ];
        event.extend(fields.into_iter().filter(|(key, _)| key != "v"));
        return vec![value::dict_from_pairs(event)];
    }
    let obj = Value::Dict(fields);
    match normalise_worker(&obj, tools) {
        Ok(events) => events,
        Err(_) => vec![raw(line)],
    }
}

/// Converts one log line to zero or more presentation events.
pub fn normalise(source: &str, line: &str, tools: &mut Tools) -> Vec<Value> {
    events(source, line, tools)
        .into_iter()
        .map(|event| {
            let Value::Dict(fields) = event else {
                return event;
            };
            let mut sourced = vec![("source".into(), string(source))];
            sourced.extend(fields);
            value::dict_from_pairs(sourced)
        })
        .collect()
}

/// Makes a presentation event for a follower's own message.
pub fn notice(message: &str) -> Value {
    object([
        ("source", string("follow")),
        ("kind", string("notice")),
        ("message", string(message)),
    ])
}
