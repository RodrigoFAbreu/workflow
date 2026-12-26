use std::{
    fs::File,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

use workflow_core::errors::WorkflowError;

use super::{stream, text, Args, BadRequest, Op, Outcome};
use crate::{
    telemetry,
    telemetry::RowFilters,
    value::{self, Value},
};

pub(super) const OPS: &[(&str, Op)] = &[
    ("telemetry.batch", batch),
    ("telemetry.read_worker_stdout", read_worker_stdout),
    ("telemetry.session_block", session_block),
    ("telemetry.review_columns", review_columns),
    ("telemetry.dimensions", |args| {
        unary(args, "record", telemetry::dimensions)
    }),
    ("telemetry.failed_block", failed_block),
    ("telemetry.parse_time", parse_time),
    ("telemetry.seconds_between", seconds_between),
    ("telemetry.mtime_time", mtime_time),
    ("telemetry.read_events", read_events),
    ("telemetry.first_event_time", first_event_time),
    ("telemetry.is_worker_job", |args| {
        unary(args, "record", |r| {
            telemetry::is_worker_job(r).map(Value::Bool)
        })
    }),
    ("telemetry.is_courier_job", |args| {
        unary(args, "record", |r| {
            telemetry::is_courier_job(r).map(Value::Bool)
        })
    }),
    ("telemetry.derive_block", |args| {
        unary(args, "record", telemetry::derive_block)
    }),
    ("telemetry.record_block", |args| {
        unary(args, "record", telemetry::record_block)
    }),
    ("telemetry.unavailable", |args| {
        unary(args, "block", |b| {
            Ok(Value::Bool(telemetry::unavailable(b)))
        })
    }),
    ("telemetry.token_total", |args| {
        unary(args, "block", telemetry::token_total)
    }),
    ("telemetry.completed_summary", |args| {
        unary(args, "block", telemetry::completed_summary)
    }),
    ("telemetry.money_text", |args| {
        unary(args, "value", |v| telemetry::money_text(v).map(Value::Str))
    }),
    ("telemetry.summary_text", |args| {
        unary(args, "summary", |v| {
            telemetry::summary_text(v).map(Value::Str)
        })
    }),
    ("telemetry.last_finished", last_finished),
    ("telemetry.last_job_entry", |args| {
        unary(args, "record", telemetry::last_job_entry)
    }),
    ("telemetry.last_job_text", |args| {
        unary(args, "record", |v| {
            telemetry::last_job_text(v).map(Value::Str)
        })
    }),
    ("telemetry.parse_since", parse_since),
    ("telemetry.round_label", round_label),
    ("telemetry.rows", rows),
    ("telemetry.groups", groups),
    ("telemetry.groups_json", groups_json),
    ("telemetry.render_text", render_text),
];

fn outcome(result: Result<Value, WorkflowError>) -> Outcome {
    match result {
        Ok(value) => Outcome::Value(value),
        Err(error) => Outcome::Exception {
            class: error.class().into(),
            message: error.message().into(),
        },
    }
}

fn batch(args: &Args) -> Result<Outcome, BadRequest> {
    let calls = list(args.required(0, "calls")?)?;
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
            .find(|(op, _)| *op == name && *op != "telemetry.batch")
            .ok_or_else(|| BadRequest(format!("unknown telemetry operation {name}")))?;
        results.push(
            match call(&Args {
                args: args.clone(),
                kwargs: kwargs.clone(),
            })? {
                Outcome::Value(value) => value,
                Outcome::Bytes(bytes) => {
                    let hex = bytes
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<Vec<_>>()
                        .concat();
                    Value::Dict(vec![("bytes".into(), Value::Str(hex))])
                }
                Outcome::Exception { class, message } => Value::Dict(vec![
                    ("exception".into(), Value::Str(class)),
                    ("message".into(), Value::Str(message)),
                ]),
                Outcome::Refusal { .. } => return Err(BadRequest("unexpected refusal".into())),
            },
        );
    }
    Ok(Outcome::Value(Value::List(results)))
}

fn unary(
    args: &Args,
    name: &str,
    run: impl FnOnce(&Value) -> Result<Value, WorkflowError>,
) -> Result<Outcome, BadRequest> {
    Ok(outcome(run(args.required(0, name)?)))
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest("expected a list".into())),
    }
}

fn none_or_string(value: Option<&str>) -> Value {
    value.map_or(Value::None, |s| Value::Str(s.to_owned()))
}

fn path(args: &Args) -> Result<&Path, BadRequest> {
    Ok(Path::new(text(args.required(0, "path")?)?))
}

fn read_worker_stdout(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(match telemetry::read_worker_stdout(path(args)?) {
        Ok(bytes) => Outcome::Bytes(bytes),
        Err(error) => outcome(Err(error)),
    })
}

fn session_block(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(telemetry::session_block(&stream::data(
        args.required(0, "data")?,
    )?)))
}

fn review_columns(args: &Args) -> Result<Outcome, BadRequest> {
    unary(args, "record", |record| {
        telemetry::review_columns(record)
            .map(|(mode, lowered)| Value::List(vec![none_or_string(mode), Value::Bool(lowered)]))
    })
}

fn failed_block(args: &Args) -> Result<Outcome, BadRequest> {
    let class = match text(args.required(0, "class")?)? {
        "RuntimeError" => "RuntimeError",
        "ValueError" => "ValueError",
        "TypeError" => "TypeError",
        "OSError" => "OSError",
        "SystemExit" => "SystemExit",
        _ => return Err(BadRequest("unknown fixture exception class".into())),
    };
    let message = text(args.required(1, "message")?)?;
    Ok(Outcome::Value(telemetry::failed_block(
        &WorkflowError::builtin(class, message),
    )))
}

fn parse_time(args: &Args) -> Result<Outcome, BadRequest> {
    unary(args, "value", |value| {
        Ok(telemetry::parse_time(value).map_or(Value::None, |time| Value::Str(time.isoformat())))
    })
}

fn seconds_between(args: &Args) -> Result<Outcome, BadRequest> {
    let seconds = telemetry::seconds_between(args.required(0, "start")?, args.required(1, "end")?);
    Ok(Outcome::Value(seconds.map_or(Value::None, Value::int)))
}

fn mtime_time(args: &Args) -> Result<Outcome, BadRequest> {
    let path = path(args)?;
    if let Some(Value::Int(ns)) = args.optional(1, "fixture_mtime_ns") {
        let ns: i64 = ns
            .parse()
            .map_err(|_| BadRequest("invalid fixture modification time".into()))?;
        let delta = Duration::from_nanos(ns.unsigned_abs());
        let time = if ns < 0 {
            UNIX_EPOCH - delta
        } else {
            UNIX_EPOCH + delta
        };
        File::open(path)
            .and_then(|file| file.set_modified(time))
            .map_err(|error| {
                BadRequest(format!("cannot set fixture modification time: {error}"))
            })?;
    }
    Ok(outcome(telemetry::mtime_time(path).map(Value::Str)))
}

fn read_events(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        telemetry::read_events(path(args)?).map(Value::List),
    ))
}

fn first_event_time(args: &Args) -> Result<Outcome, BadRequest> {
    let events = list(args.required(0, "events")?)?;
    Ok(outcome(
        telemetry::first_event_time(events, args.required(1, "name")?).map(none_or_string),
    ))
}

fn last_finished(args: &Args) -> Result<Outcome, BadRequest> {
    let records = list(args.required(0, "records")?)?;
    let target = args.optional(1, "target_repo").unwrap_or(&Value::None);
    Ok(outcome(
        telemetry::last_finished(records, target)
            .map(|record| record.cloned().unwrap_or(Value::None)),
    ))
}

fn parse_since(args: &Args) -> Result<Outcome, BadRequest> {
    unary(args, "value", |value| {
        telemetry::parse_since(value).map(|time| Value::Str(time.isoformat()))
    })
}

fn round_label(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        telemetry::round_label(
            args.required(0, "round_number")?,
            args.required(1, "source")?,
        )
        .map(|label| label.map_or(Value::None, Value::Str)),
    ))
}

fn rows(args: &Args) -> Result<Outcome, BadRequest> {
    let records = list(args.required(0, "records")?)?;
    let since = match args.optional(4, "since") {
        None | Some(Value::None) => None,
        Some(value) => match telemetry::parse_since(value) {
            Ok(time) => Some(time),
            Err(error) => return Ok(outcome(Err(error))),
        },
    };
    let filters = RowFilters {
        work_item: args.optional(1, "work_item"),
        run: args.optional(2, "run"),
        target_repo: args.optional(3, "target_repo"),
        since,
    };
    Ok(outcome(telemetry::rows(records, filters).map(Value::List)))
}

fn groups(args: &Args) -> Result<Outcome, BadRequest> {
    let selected = list(args.required(0, "selected")?)?;
    let by = args.optional(1, "by").unwrap_or(&Value::None);
    Ok(outcome(telemetry::groups(selected, by).map(Value::List)))
}

fn groups_json(args: &Args) -> Result<Outcome, BadRequest> {
    let rows = match value::loads(text(args.required(0, "data")?)?) {
        Ok(rows) => rows,
        Err(error) => return Ok(outcome(Err(WorkflowError::from_loads_error(&error)))),
    };
    let by = args.optional(1, "by").unwrap_or(&Value::None);
    Ok(outcome(
        telemetry::groups(list(&rows)?, by).map(Value::List),
    ))
}

fn render_text(args: &Args) -> Result<Outcome, BadRequest> {
    let groups = list(args.required(0, "grouped")?)?;
    let by = args.required(1, "by")?;
    let count = args.required(2, "job_count")?;
    Ok(outcome(telemetry::render_text(groups, by, count).map(
        |lines| Value::List(lines.into_iter().map(Value::Str).collect()),
    )))
}
