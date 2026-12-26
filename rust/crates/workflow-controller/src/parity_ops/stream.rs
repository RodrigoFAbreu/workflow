use std::borrow::Cow;

use workflow_core::errors::WorkflowError;

use super::{Args, BadRequest, Op, Outcome};
use crate::{
    pynum::Num,
    value::Value,
    worker_stream::{self, SupervisorFacts, WorkerStream},
};

pub(super) const OPS: &[(&str, Op)] = &[
    ("worker_stream.read_stream", read_stream),
    ("worker_stream.read_stream_chunks", read_stream_chunks),
    ("worker_stream.classify", classify),
    ("worker_stream.batch", batch),
];

fn batch(args: &Args) -> Result<Outcome, BadRequest> {
    let Value::List(calls) = args.required(0, "calls")? else {
        return Err(BadRequest("expected a list of calls".into()));
    };
    let mut results = Vec::new();
    for request in calls {
        let (Some(Value::Str(name)), Some(Value::List(args)), Some(Value::Dict(kwargs))) = (
            request.get("op"),
            request.get("args"),
            request.get("kwargs"),
        ) else {
            return Err(BadRequest(
                "expected op, args and kwargs for each call".into(),
            ));
        };
        let (_, call) = OPS
            .iter()
            .find(|(op, _)| *op == name && *op != "worker_stream.batch")
            .ok_or_else(|| BadRequest(format!("unknown stream operation {name}")))?;
        results.push(
            match call(&Args {
                args: args.clone(),
                kwargs: kwargs.clone(),
            })? {
                Outcome::Value(value) => value,
                Outcome::Exception { class, message } => object([
                    ("exception", Value::Str(class)),
                    ("message", Value::Str(message)),
                ]),
                _ => {
                    return Err(BadRequest(format!(
                        "{name} did not return a value or exception"
                    )))
                }
            },
        );
    }
    Ok(Outcome::Value(Value::List(results)))
}

fn outcome(result: Result<Value, WorkflowError>) -> Outcome {
    match result {
        Ok(value) => Outcome::Value(value),
        Err(error) => Outcome::Exception {
            class: error.class().into(),
            message: error.message().into(),
        },
    }
}

pub(super) fn data(value: &Value) -> Result<Cow<'_, [u8]>, BadRequest> {
    match value {
        Value::Str(text) => Ok(Cow::Borrowed(text.as_bytes())),
        Value::Dict(_) => {
            let Some(Value::Str(hex)) = value.get("hex") else {
                return Err(BadRequest("expected stream bytes as hex".into()));
            };
            let bytes = hex
                .as_bytes()
                .chunks(2)
                .map(|pair| {
                    std::str::from_utf8(pair)
                        .ok()
                        .filter(|pair| pair.len() == 2)
                        .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                        .ok_or_else(|| BadRequest("invalid stream hex".into()))
                })
                .collect::<Result<_, _>>()?;
            Ok(Cow::Owned(bytes))
        }
        _ => Err(BadRequest("expected a stream string or hex object".into())),
    }
}

fn facts(value: &Value) -> Result<Option<SupervisorFacts>, WorkflowError> {
    let Value::Dict(fields) = value else {
        return Ok(None);
    };
    let mut facts = SupervisorFacts::default();
    for (name, value) in fields {
        let field = match name.as_str() {
            "timed_out" => &mut facts.timed_out,
            "ending_offset" => &mut facts.ending_offset,
            "wakeup_overdue_declared_at" => &mut facts.wakeup_overdue_declared_at,
            "command_lifecycle_overdue_declared_at" => {
                &mut facts.command_lifecycle_overdue_declared_at
            }
            "settled_wakeups" => &mut facts.settled_wakeups,
            "command_lifecycle_overdue_command_uuid" => {
                &mut facts.command_lifecycle_overdue_command_uuid
            }
            _ => {
                return Err(WorkflowError::builtin(
                    "TypeError",
                    format!(
                        "SupervisorFacts.__init__() got an unexpected keyword argument '{name}'"
                    ),
                ))
            }
        };
        *field = value.clone();
    }
    Ok(Some(facts))
}

fn missing_facts(value: &Value) -> WorkflowError {
    WorkflowError::builtin(
        "AttributeError",
        format!(
            "'{}' object has no attribute 'settled_wakeups'",
            value.type_name()
        ),
    )
}

fn read_stream(args: &Args) -> Result<Outcome, BadRequest> {
    let bytes = data(args.required(0, "data")?)?;
    let raw = optional(args, 1, "facts");
    let ending = optional(args, 2, "ending");
    Ok(outcome(facts(raw).and_then(|facts| {
        let stream = worker_stream::read_stream(&bytes, facts.as_ref())?;
        if facts.is_none() && !matches!(raw, Value::None) {
            return Err(missing_facts(raw));
        }
        describe(&stream, ending)
    })))
}

fn read_stream_chunks(args: &Args) -> Result<Outcome, BadRequest> {
    let bytes = data(args.required(0, "data")?)?;
    let Value::List(cuts) = args.required(1, "cuts")? else {
        return Err(BadRequest("expected the list of byte cuts".into()));
    };
    let mut cut_points = Vec::with_capacity(cuts.len() + 1);
    let mut start = 0;
    for cut in cuts {
        let end = match cut {
            Value::Int(text) => text.parse::<usize>().ok(),
            _ => None,
        }
        .filter(|&end| (start..=bytes.len()).contains(&end))
        .ok_or_else(|| BadRequest("expected nondecreasing byte cuts within the stream".into()))?;
        cut_points.push(end);
        start = end;
    }
    cut_points.push(bytes.len());
    let raw = optional(args, 2, "facts");
    let ending = optional(args, 3, "ending");
    let recover = optional(args, 4, "recover").truthy();
    Ok(outcome(facts(raw).and_then(|facts| {
        let mut stream = WorkerStream::new();
        let mut after_feeds = Vec::new();
        let mut start = 0;
        for end in cut_points {
            let result = stream.feed(&bytes[start..end]);
            let mut progress = vec![index(stream.offset()), index(stream.line_count())];
            if let Err(error) = result {
                if !recover {
                    return Err(error);
                }
                progress.push(string(&format!("{}: {}", error.class(), error.message())));
            }
            after_feeds.push(Value::List(progress));
            start = end;
        }
        stream.finish()?;
        if let Some(facts) = facts {
            if let Some(Value::List(ids)) = facts.to_dict()?.get("settled_wakeups") {
                stream.settle_wakeups(ids)?;
            }
        } else if !matches!(raw, Value::None) {
            return Err(missing_facts(raw));
        }
        Ok(object([
            ("after_feeds", Value::List(after_feeds)),
            ("stream", describe(&stream, ending)?),
        ]))
    })))
}

fn classify(args: &Args) -> Result<Outcome, BadRequest> {
    let bytes = data(args.required(0, "data")?)?;
    let mode = args.required(1, "mode")?;
    let raw = optional(args, 2, "facts");
    let code = args.required(3, "returncode")?;
    Ok(outcome(facts(raw).and_then(|facts| {
        if facts.is_none()
            && raw.truthy()
            && matches!(mode, Value::Str(mode) if worker_stream::MODES.contains(&mode.as_str()))
        {
            worker_stream::read_stream(&bytes, None)?;
            return Err(missing_facts(raw));
        }
        let (outcome, terminal, diagnosis) =
            worker_stream::classify(&bytes, mode, facts.as_ref(), code)?;
        Ok(Value::List(vec![
            string(outcome),
            terminal.unwrap_or(Value::None),
            diagnosis,
        ]))
    })))
}

fn optional<'a>(args: &'a Args, index: usize, name: &str) -> &'a Value {
    args.optional(index, name).unwrap_or(&Value::None)
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn string(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn text_or_none(text: Option<&str>) -> Value {
    text.map_or(Value::None, string)
}

fn index(offset: usize) -> Value {
    Num::Int(offset.to_string()).into()
}

fn offset_or_none(offset: Option<usize>) -> Value {
    offset.map_or(Value::None, index)
}

fn number_or_none(number: Option<&Num>) -> Value {
    number.cloned().map_or(Value::None, Value::from)
}

fn describe(stream: &WorkerStream, ending: &Value) -> Result<Value, WorkflowError> {
    let turns = stream
        .turns()
        .iter()
        .map(|t| {
            object([
                ("index", index(t.index)),
                ("open_offset", index(t.open_offset)),
                ("open_time", number_or_none(t.open_time.as_ref())),
                ("close_offset", offset_or_none(t.close_offset)),
            ])
        })
        .collect();
    let results = stream
        .results()
        .map(|(event, start, end)| {
            object([
                ("event", event.clone()),
                ("offset", index(start)),
                ("end_offset", index(end)),
            ])
        })
        .collect();
    let tasks = stream
        .tasks()
        .iter()
        .map(|t| {
            (
                t.task_id.clone(),
                object([
                    ("task_id", string(&t.task_id)),
                    ("task_type", t.task_type.clone()),
                    ("description", t.description.clone()),
                    ("listed", Value::Bool(t.listed)),
                    ("status", text_or_none(t.status)),
                    ("status_offset", offset_or_none(t.status_offset)),
                ]),
            )
        })
        .collect();
    let wakeups = stream
        .wakeups()
        .iter()
        .map(|w| {
            (
                w.tool_use_id.clone(),
                object([
                    ("tool_use_id", string(&w.tool_use_id)),
                    ("scheduled_offset", index(w.scheduled_offset)),
                    ("scheduled_at", number_or_none(w.scheduled_at.as_ref())),
                    ("delay_seconds", w.delay_seconds.clone()),
                    ("due", number_or_none(w.due.as_ref())),
                    ("due_source", text_or_none(w.due_source)),
                    ("scheduled_for", w.scheduled_for.clone()),
                    ("state", string(w.state)),
                    ("matched_by", text_or_none(w.matched_by.as_deref())),
                    ("settled_by", text_or_none(w.settled_by)),
                    ("settle_detail", w.settle_detail.clone()),
                ]),
            )
        })
        .collect();
    let brackets = stream
        .brackets()
        .iter()
        .map(|b| {
            object([
                ("command_uuid", string(&b.command_uuid)),
                ("started_offset", index(b.started_offset)),
                ("completed_offset", offset_or_none(b.completed_offset)),
                ("state", string(b.state)),
                (
                    "anomalies",
                    Value::List(b.anomalies.iter().map(|kind| string(kind)).collect()),
                ),
                (
                    "turns_opened",
                    Value::List(b.turns_opened.iter().copied().map(index).collect()),
                ),
                ("matched_wakeup", text_or_none(b.matched_wakeup.as_deref())),
                ("provisional_fixed", Value::Bool(b.provisional_fixed)),
                ("provisional", text_or_none(b.provisional.as_deref())),
                ("broken", Value::Bool(b.broken())),
            ])
        })
        .collect();
    let limits = stream
        .rejected_limits()
        .map(|(start, resets, kind, window)| {
            object([
                ("offset", index(start)),
                ("resets_at", resets.clone()),
                ("rate_limit_type", text_or_none(kind)),
                ("window", text_or_none(window)),
            ])
        })
        .collect();
    Ok(object([
        ("offset", index(stream.offset())),
        ("line_count", index(stream.line_count())),
        ("turns", Value::List(turns)),
        ("turn_open", Value::Bool(stream.turn_open())),
        ("results", Value::List(results)),
        (
            "malformed_lines",
            Value::List(stream.malformed_lines().to_vec()),
        ),
        (
            "unknown_events",
            Value::List(stream.unknown_events().to_vec()),
        ),
        ("tasks", Value::Dict(tasks)),
        ("wakeups", Value::Dict(wakeups)),
        ("wakeup_stops", Value::List(stream.wakeup_stops().to_vec())),
        ("brackets", Value::List(brackets)),
        ("anomalies", Value::List(stream.anomalies().to_vec())),
        (
            "ignored_settlements",
            Value::List(stream.ignored_settlements().to_vec()),
        ),
        ("rejected_limits", Value::List(limits)),
        (
            "open_tasks",
            Value::List(stream.open_tasks().into_iter().map(string).collect()),
        ),
        ("owned_work", stream.owned_work()),
        ("has_owned_work", Value::Bool(stream.has_owned_work())),
        ("quiescent", Value::Bool(stream.quiescent())),
        ("snapshot", stream.snapshot()),
        ("usage_limit", stream.usage_limit().unwrap_or(Value::None)),
        ("diagnosis", stream.diagnosis(ending)?),
    ]))
}
