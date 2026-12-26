mod accounting;
mod calls;
mod notifications;
pub(in crate::parity_ops) use accounting::ACCOUNTING_OPS;
pub(in crate::parity_ops) use calls::CALL_OPS;

use std::{
    borrow::Cow,
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use workflow_core::errors::WorkflowError;

use super::{text, Args, BadRequest, Op, Outcome};
use crate::{
    runtime, usage as budget, usage_record,
    value::{self, Value},
    worker_stream,
};

pub(super) const OPS: &[(&str, Op)] = &[
    ("usage_record.load", load),
    ("usage_record.cost_of", cost_of),
    ("usage_record.reasoning_tokens", reasoning_tokens),
    ("usage_record.from_claude_results", from_claude_results),
    ("usage_record.from_claude_block", from_claude_block),
    ("usage_record.parse_rollout", parse_rollout),
    ("usage_record.from_codex_rollouts", from_codex_rollouts),
    ("worker_stream.session_telemetry", session_telemetry),
    ("usage.batch", batch),
    ("usage.notifications", notifications::run),
];

fn batch(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    let (_, call) = OPS
        .iter()
        .find(|(op, _)| *op == name && *op != "usage.batch")
        .ok_or_else(|| BadRequest(format!("unknown usage operation {name}")))?;
    let Value::List(calls) = args.required(1, "calls")? else {
        return Err(BadRequest("expected a list of calls".into()));
    };
    let mut results = Vec::new();
    for request in calls {
        let (Some(Value::List(args)), Some(Value::Dict(kwargs))) =
            (request.get("args"), request.get("kwargs"))
        else {
            return Err(BadRequest("expected args and kwargs for each call".into()));
        };
        match call(&Args {
            args: args.clone(),
            kwargs: kwargs.clone(),
        })? {
            Outcome::Value(value) => results.push(value),
            _ => return Err(BadRequest(format!("{name} did not return a value"))),
        }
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

fn optional<'a>(args: &'a Args, index: usize, name: &str) -> &'a Value {
    args.optional(index, name).unwrap_or(&Value::None)
}

fn events(value: &Value) -> Result<Cow<'_, [Value]>, WorkflowError> {
    match value {
        Value::List(items) => Ok(Cow::Borrowed(items)),
        // Iterating a string or dictionary supplies no event objects.
        Value::Str(string) => Ok(Cow::Owned(vec![Value::None; string.chars().count()])),
        Value::Dict(items) => Ok(Cow::Owned(vec![Value::None; items.len()])),
        _ => Err(WorkflowError::builtin(
            "TypeError",
            format!("'{}' object is not iterable", value.type_name()),
        )),
    }
}

fn load(args: &Args) -> Result<Outcome, BadRequest> {
    let result = match args.optional(0, "path") {
        Some(path) => usage_record::load(Path::new(text(path)?)),
        None => usage_record::prices().cloned(),
    };
    Ok(outcome(result))
}

fn cost_of(args: &Args) -> Result<Outcome, BadRequest> {
    let figures = args.required(0, "figures")?;
    let model = args.required(1, "model")?;
    let table = args.required(2, "table")?;
    Ok(outcome(usage_record::cost_of(figures, model, table)))
}

fn reasoning_tokens(args: &Args) -> Result<Outcome, BadRequest> {
    let result = events(args.required(0, "results")?)
        .and_then(|items| usage_record::reasoning_tokens(&items));
    Ok(outcome(result))
}

fn from_claude_results(args: &Args) -> Result<Outcome, BadRequest> {
    let result = events(args.required(0, "results")?).and_then(|items| {
        usage_record::from_claude_results(
            &items,
            optional(args, 1, "model"),
            optional(args, 2, "table"),
        )
        .map(|record| record.to_dict())
    });
    Ok(outcome(result))
}

fn from_claude_block(args: &Args) -> Result<Outcome, BadRequest> {
    let block = args.required(0, "block")?;
    let reasoning = args.required(1, "reasoning")?;
    let result = usage_record::from_claude_block(
        block,
        reasoning,
        optional(args, 2, "model"),
        optional(args, 3, "wall_ms"),
        optional(args, 4, "table"),
    )
    .map(|record| record.to_dict());
    Ok(outcome(result))
}

fn parse_rollout(args: &Args) -> Result<Outcome, BadRequest> {
    let result =
        events(args.required(0, "events")?).map(|items| usage_record::parse_rollout(&items));
    Ok(outcome(result))
}

fn from_codex_rollouts(args: &Args) -> Result<Outcome, BadRequest> {
    let rollouts = args.required(0, "rollouts")?;
    let model = args.required(1, "model")?;
    let result = events(rollouts).and_then(|items| {
        usage_record::from_codex_rollouts(
            &items,
            model,
            optional(args, 2, "wall_ms"),
            optional(args, 3, "table"),
        )
        .map(|record| record.to_dict())
    });
    Ok(outcome(result))
}

fn session_telemetry(args: &Args) -> Result<Outcome, BadRequest> {
    let result = events(args.required(0, "results")?)
        .and_then(|items| worker_stream::session_telemetry(items.iter()));
    Ok(outcome(result))
}

// Shared budget calls. These cases use only paths in their synthetic fixture trees.
macro_rules! usage_unary {
    ($name:ident, $arg:literal, $map:expr) => {
        |args| {
            let value = args.required(0, $arg)?;
            Ok(Outcome::Value(($map)(budget::$name(value))))
        }
    };
}

pub(super) const BUDGET_OPS: &[(&str, Op)] = &[
    ("usage.constants", |_| Ok(Outcome::Value(usage_constants()))),
    ("usage.limits", |_| {
        Ok(Outcome::Value(limits_value(budget::Limits::default())))
    }),
    ("usage.limits_from_values", limits_from_values),
    ("usage.make_reading", make_reading),
    (
        "usage._is_number",
        usage_unary!(is_number, "value", Value::Bool),
    ),
    (
        "usage._is_percent",
        usage_unary!(is_percent, "value", Value::Bool),
    ),
    ("usage.same_window", same_window),
    ("usage.observed_stamp", observed_stamp),
    ("usage._observed", observed),
    ("usage.merge_reading", merge_reading),
    ("usage.window_percent", window_percent),
    ("usage._by_window", by_window),
    (
        "usage._claude_percent",
        usage_unary!(claude_percent, "utilization", |v: Option<Value>| v
            .unwrap_or(Value::None)),
    ),
    ("usage._claude_event_readings", claude_event),
    ("usage._claude_source", claude_source),
    ("usage.read_claude_stream_span", read_claude_span),
    ("usage.read_claude_stream", read_claude),
    (
        "usage._parse_timestamp",
        usage_unary!(parse_timestamp, "value", stamp),
    ),
    ("usage._codex_rate_limits", codex_rate_limits),
    ("usage.read_codex_home", read_codex_home),
    ("usage.read_codex_homes", read_codex_homes),
    ("usage.codex_ties", codex_ties),
    ("usage.codex_vanishing", codex_vanishing),
    ("usage.codex_lines", codex_lines),
    ("usage._empty_record", |_| {
        Ok(Outcome::Value(budget::empty_record()))
    }),
    ("usage._shape", shape),
    (
        "usage._number_or_none",
        usage_unary!(number_or_none, "value", Value::Bool),
    ),
    ("usage._amount", usage_unary!(amount, "value", Value::Bool)),
    (
        "usage._amount_or_none",
        usage_unary!(amount_or_none, "value", Value::Bool),
    ),
    (
        "usage._string_or_none",
        usage_unary!(string_or_none, "value", Value::Bool),
    ),
    ("usage._validate_component", validate_component),
    ("usage._validate_reservation", validate_reservation),
    ("usage._validate_record", validate_record),
    ("usage.validate_state", validate_state),
    ("usage.load_record", load_record),
    ("usage._save", save_record),
    ("usage.save_mode", save_mode),
    ("usage.budget_batch", budget_batch),
];

fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Dict(entries.map(|(key, value)| (key.to_owned(), value)).into())
}

fn limits_value(limits: budget::Limits) -> Value {
    object([
        ("provider", limits.provider),
        ("enabled", Value::Bool(limits.enabled)),
        ("pause_at_percent", limits.pause_at_percent),
        ("weekly_pause_at_percent", limits.weekly_pause_at_percent),
        ("resume_grace_seconds", limits.resume_grace_seconds),
        ("max_wait_seconds", limits.max_wait_seconds),
        ("reservation_seconds", limits.reservation_seconds),
        ("default_job_percent", limits.default_job_percent),
        (
            "default_job_weekly_percent",
            limits.default_job_weekly_percent,
        ),
        ("run_cap_percent", limits.run_cap_percent),
        ("repository_cap_percent", limits.repository_cap_percent),
    ])
}

fn usage_constants() -> Value {
    use budget::*;
    let strings =
        |values: &[&str]| Value::List(values.iter().map(|s| Value::Str((*s).into())).collect());
    object([
        ("PROVIDERS", strings(&PROVIDERS)),
        ("WINDOWS", strings(&WINDOWS)),
        (
            "WINDOW_SECONDS",
            Value::Dict(
                WINDOW_SECONDS
                    .map(|(key, n)| (key.into(), Value::int(n)))
                    .into(),
            ),
        ),
        ("WINDOW_JITTER_SECONDS", Value::int(WINDOW_JITTER_SECONDS)),
        ("USAGE_FILE", Value::Str(USAGE_FILE.into())),
        ("EVENTS_FILE", Value::Str(EVENTS_FILE.into())),
        ("RECORD_VERSION", Value::int(RECORD_VERSION)),
        ("LEDGER_MAX_ENTRIES", Value::int(LEDGER_MAX_ENTRIES as i64)),
        ("LEDGER_MAX_AGE_SECONDS", Value::int(LEDGER_MAX_AGE_SECONDS)),
        (
            "SETTLED_MAX_AGE_SECONDS",
            Value::int(SETTLED_MAX_AGE_SECONDS),
        ),
        (
            "RUN_SPEND_MAX_AGE_SECONDS",
            Value::int(RUN_SPEND_MAX_AGE_SECONDS),
        ),
        ("ABANDON_AFTER_SECONDS", Value::int(ABANDON_AFTER_SECONDS)),
        ("FORECAST_SAMPLE", Value::int(FORECAST_SAMPLE as i64)),
        ("CODEX_TAIL_BYTES", Value::int(CODEX_TAIL_BYTES as i64)),
        ("CODEX_FILES_SCANNED", Value::int(CODEX_FILES_SCANNED)),
        (
            "_CODEX_WINDOW_MINUTES",
            Value::List(
                CODEX_WINDOW_MINUTES
                    .map(|(key, window)| {
                        Value::List(vec![Value::int(key), Value::Str(window.into())])
                    })
                    .into(),
            ),
        ),
        (
            "_CLAUDE_WINDOW_KEYS",
            Value::Dict(
                CLAUDE_WINDOW_KEYS
                    .map(|(key, window)| (key.into(), Value::Str(window.into())))
                    .into(),
            ),
        ),
        ("GO", Value::Str(GO.into())),
        ("OUTCOME_OK", Value::Str(OUTCOME_OK.into())),
        (
            "OUTCOME_NOT_STARTED",
            Value::Str(OUTCOME_NOT_STARTED.into()),
        ),
        ("RENEWED", Value::Str(RENEWED.into())),
        ("REVIVED", Value::Str(REVIVED.into())),
        ("UNKNOWN", Value::Str(UNKNOWN.into())),
        ("COMPLETE_CHARGED", Value::Str(COMPLETE_CHARGED.into())),
        (
            "COMPLETE_NOT_STARTED",
            Value::Str(COMPLETE_NOT_STARTED.into()),
        ),
        ("COMPLETE_NOOP", Value::Str(COMPLETE_NOOP.into())),
        ("_NUMBER_LIMIT", Value::int(NUMBER_LIMIT)),
        ("PERCENT_LIMIT", Value::Float(PERCENT_LIMIT)),
    ])
}

fn limits_from_values(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::limits_from_values(
            args.required(0, "values")?,
            args.required(1, "provider")?,
            optional(args, 2, "run_cap"),
        )
        .map(limits_value),
    ))
}

fn make_reading(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::make_reading(
        args.required(0, "provider")?,
        args.required(1, "window")?,
        args.required(2, "percent")?,
        args.required(3, "resets_at")?,
        args.required(4, "observed_at")?,
        args.required(5, "source")?,
    )))
}

fn stamp(value: Option<f64>) -> Value {
    value.map_or(Value::None, Value::Float)
}

fn same_window(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::same_window(args.required(0, "a")?, args.required(1, "b")?).map(Value::Bool),
    ))
}

fn observed_stamp(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::observed_stamp(args.required(0, "reading")?).map(stamp),
    ))
}

fn observed(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::observed(args.required(0, "reading")?).map(Value::Float),
    ))
}

fn merge_reading(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::merge_reading(
        args.required(0, "stored")?,
        args.required(1, "incoming")?,
    )))
}

fn window_percent(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::window_percent(
        args.required(0, "reading")?,
        args.required(1, "now")?,
    )))
}

fn by_window(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::by_window(args.required(0, "readings")?).map(pair_list),
    ))
}

fn pair_list(entries: Vec<(Value, Value)>) -> Value {
    Value::List(
        entries
            .into_iter()
            .map(|(key, value)| Value::List(vec![key, value]))
            .collect(),
    )
}

fn claude_event(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::claude_event_readings(
        args.required(0, "event")?,
        args.required(1, "observed_at")?,
        args.required(2, "source")?,
    )))
}

fn with_source(
    spec: &Value,
    call: impl FnOnce(budget::ClaudeSource<'_>) -> Outcome,
) -> Result<Outcome, BadRequest> {
    let Value::List(spec) = spec else {
        return Err(BadRequest("expected the source kind and data".into()));
    };
    let [kind, data] = spec.as_slice() else {
        return Err(BadRequest("expected the source kind and data".into()));
    };
    let data = text(data)?;
    Ok(match text(kind)? {
        "path" => call(budget::ClaudeSource::Path(Path::new(data))),
        "text" => call(budget::ClaudeSource::Text(data)),
        "bytes" | "bytearray" => {
            if !data.is_ascii() || data.len() % 2 != 0 {
                return Err(BadRequest("expected an even number of hex digits".into()));
            }
            let bytes = (0..data.len())
                .step_by(2)
                .map(|i| {
                    u8::from_str_radix(&data[i..i + 2], 16)
                        .map_err(|error| BadRequest(error.to_string()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            call(budget::ClaudeSource::Bytes(&bytes))
        }
        kind => return Err(BadRequest(format!("unknown source kind: {kind}"))),
    })
}

fn set_mtime(path: &Path, ns: &Value) -> Result<(), BadRequest> {
    let Value::Int(ns) = ns else {
        return Err(BadRequest("expected fixture mtime in nanoseconds".into()));
    };
    let ns: i64 = ns
        .parse()
        .map_err(|_| BadRequest("invalid fixture modification time".into()))?;
    let delta = Duration::from_nanos(ns.unsigned_abs());
    let time = if ns < 0 {
        UNIX_EPOCH - delta
    } else {
        UNIX_EPOCH + delta
    };
    fixture(File::open(path).and_then(|file| file.set_modified(time)))
}

fn one_source(args: &Args) -> Result<&Value, BadRequest> {
    args.required(0, "spec")
}

fn claude_source(args: &Args) -> Result<Outcome, BadRequest> {
    let spec = one_source(args)?;
    if let Some(ns) = args.optional(2, "mtime_ns") {
        let path = match spec {
            Value::List(spec) if spec.len() == 2 => Path::new(text(&spec[1])?),
            _ => return Err(BadRequest("expected a fixture path".into())),
        };
        set_mtime(path, ns)?;
    }
    let observed = optional(args, 1, "observed_at");
    with_source(spec, |source| {
        let before = SystemTime::now();
        outcome(budget::claude_source(source, observed).map(|(data, mut stamp, label)| {
            if matches!(observed, Value::None) && !matches!(source, budget::ClaudeSource::Path(_)) {
                let seconds = |value: SystemTime| value.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs_f64());
                let (lo, hi) = (seconds(before), seconds(SystemTime::now()));
                stamp = Value::Bool(matches!((stamp, lo, hi), (Value::Float(n), Some(lo), Some(hi)) if lo <= n && n <= hi));
            }
            let hex = data.iter().fold(String::new(), |mut output, byte| {
                use std::fmt::Write;
                let _ = write!(output, "{byte:02x}");
                output
            });
            Value::List(vec![Value::Str(hex), stamp, Value::Str(label)])
        }))
    })
}

fn read_claude_span(args: &Args) -> Result<Outcome, BadRequest> {
    with_source(one_source(args)?, |source| {
        outcome(
            budget::read_claude_stream_span(source, optional(args, 1, "observed_at"))
                .map(|(first, last)| Value::List(vec![first, last])),
        )
    })
}

fn read_claude(args: &Args) -> Result<Outcome, BadRequest> {
    with_source(one_source(args)?, |source| {
        outcome(
            budget::read_claude_stream(source, optional(args, 1, "observed_at")).map(Value::List),
        )
    })
}

fn codex_rate_limits(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::codex_rate_limits(args.required(0, "event")?)
            .map(|limits| limits.cloned().unwrap_or(Value::None)),
    ))
}

fn fixture<T>(result: std::io::Result<T>) -> Result<T, BadRequest> {
    result.map_err(|error| BadRequest(format!("cannot prepare usage fixture: {error}")))
}

fn max_files(value: Option<&Value>) -> Result<i64, WorkflowError> {
    match value {
        None => Ok(budget::CODEX_FILES_SCANNED),
        Some(Value::None) => Ok(i64::MAX),
        Some(Value::Bool(b)) => Ok(i64::from(*b)),
        Some(Value::Int(n)) => Ok(n.parse().unwrap_or(if n.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        })),
        _ => Err(WorkflowError::builtin(
            "TypeError",
            "slice indices must be integers or None or have an __index__ method",
        )),
    }
}

fn read_codex_home(args: &Args) -> Result<Outcome, BadRequest> {
    let home = Path::new(text(args.required(0, "home")?)?);
    if let Some(Value::Dict(times)) = args.optional(2, "mtimes") {
        for (path, ns) in times {
            set_mtime(Path::new(path), ns)?;
        }
    }
    let fifo = args.optional(3, "fifo").map(text).transpose()?;
    if let Some(path) = fifo {
        let status = fixture(Command::new("mkfifo").args(["--", path]).status())?;
        if !status.success() {
            return Err(BadRequest("cannot make fixture FIFO".into()));
        }
    }
    let padded = if let Some(Value::List(pad)) = args.optional(4, "pad") {
        let [path, prefix, suffix] = pad.as_slice() else {
            return Err(BadRequest(
                "expected a padded rollout path, prefix and suffix".into(),
            ));
        };
        let path = Path::new(text(path)?);
        let mut bytes = text(prefix)?.as_bytes().to_vec();
        bytes.extend(std::iter::repeat_n(b'x', budget::CODEX_TAIL_BYTES as usize));
        bytes.extend(text(suffix)?.as_bytes());
        fixture(fs::write(path, bytes))?;
        Some(path)
    } else {
        None
    };
    let result = max_files(args.optional(1, "max_files"))
        .and_then(|max| budget::read_codex_home(home, max))
        .map(Value::List);
    for path in fifo.map(Path::new).into_iter().chain(padded) {
        fixture(fs::remove_file(path))?;
    }
    Ok(outcome(result))
}

fn read_codex_homes(args: &Args) -> Result<Outcome, BadRequest> {
    let Value::List(homes) = args.required(0, "codex_homes")? else {
        return Err(BadRequest("expected a list of homes".into()));
    };
    let homes = homes
        .iter()
        .map(|value| text(value).map(Path::new))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(outcome(budget::read_codex_homes(homes).map(Value::List)))
}

fn codex_ties(args: &Args) -> Result<Outcome, BadRequest> {
    let home = Path::new(text(args.required(0, "home")?)?);
    let (Value::List(paths), Value::List(lines)) =
        (args.required(1, "paths")?, args.required(2, "lines")?)
    else {
        return Err(BadRequest(
            "expected paths and lines for the two rollouts".into(),
        ));
    };
    let paths = paths
        .iter()
        .map(|value| text(value).map(Path::new))
        .collect::<Result<Vec<_>, _>>()?;
    let [first, second] = paths.as_slice() else {
        return Err(BadRequest("expected two fixture paths".into()));
    };
    let parent = first
        .parent()
        .ok_or_else(|| BadRequest("expected a rollout directory".into()))?;
    fixture(File::create(first))?;
    fixture(File::create(second))?;
    let entries = fixture(fixture(fs::read_dir(parent))?.collect::<std::io::Result<Vec<_>>>())?;
    let ordered: Vec<_> = entries
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| paths.contains(&path.as_path()))
        .collect();
    if ordered.len() != 2 || lines.len() != 2 {
        return Err(BadRequest("expected two rollouts in one directory".into()));
    }
    for (path, line) in ordered.iter().zip(lines) {
        fixture(fs::write(path, text(line)?))?;
        set_mtime(path, &Value::int(1_000_000_000))?;
    }
    let one = budget::read_codex_home(home, 1);
    let both = budget::read_codex_home(home, 2);
    for (i, path) in ordered.iter().enumerate() {
        set_mtime(path, &Value::int(1_760_000_000_000_000_001 + i as i64))?;
    }
    let rounded_tie = budget::read_codex_home(home, 1);
    for path in paths {
        fixture(fs::remove_file(path))?;
    }
    let results: Result<Vec<_>, WorkflowError> = [one, both, rounded_tie]
        .into_iter()
        .map(|result| {
            let readings = result?;
            let mut shown = Vec::new();
            for reading in readings {
                let Value::Dict(mut fields) = reading else {
                    continue;
                };
                for (key, value) in &mut fields {
                    if key == "source" {
                        if let Value::Str(label) = value {
                            if let Some(i) =
                                ordered.iter().position(|path| path == Path::new(label))
                            {
                                *value = Value::int(i as i64);
                            }
                        }
                    }
                }
                shown.push(Value::Dict(fields));
            }
            Ok(Value::List(shown))
        })
        .collect();
    Ok(outcome(results.map(Value::List)))
}

fn codex_vanishing(args: &Args) -> Result<Outcome, BadRequest> {
    let home = Path::new(text(args.required(0, "home")?)?);
    let victim = Path::new(text(args.required(1, "path")?)?);
    let when = text(args.required(2, "when")?)?;
    let result = budget::read_codex_home_with(
        home,
        budget::CODEX_FILES_SCANNED,
        |path| {
            if when == "stat" && path == victim {
                fs::remove_file(path)?;
            }
            fs::metadata(path)
        },
        |path| {
            if when == "open" && path == victim {
                fs::remove_file(path)?;
            }
            budget::read_tail(path)
        },
    );
    Ok(outcome(result.map(Value::List)))
}

fn codex_lines(args: &Args) -> Result<Outcome, BadRequest> {
    let path = Path::new(text(args.required(0, "path")?)?);
    let parent = path
        .parent()
        .ok_or_else(|| BadRequest("expected a rollout path".into()))?;
    let home = path
        .ancestors()
        .nth(5)
        .ok_or_else(|| BadRequest("expected a home directory".into()))?;
    fixture(fs::create_dir_all(parent))?;
    let Value::List(batches) = args.required(1, "batches")? else {
        return Err(BadRequest("expected batches of rollout lines".into()));
    };
    let mut results = Vec::new();
    for batch in batches {
        let Value::List(lines) = batch else {
            return Err(BadRequest("expected rollout lines".into()));
        };
        let mut data = String::new();
        for line in lines {
            data.push_str(&value::dumps(line).map_err(|error| BadRequest(error.to_string()))?);
            data.push('\n');
        }
        fixture(fs::write(path, data))?;
        results.push(budget_result(outcome(
            budget::read_codex_home(home, budget::CODEX_FILES_SCANNED).map(Value::List),
        ))?);
    }
    if !batches.is_empty() {
        fixture(fs::remove_file(path))?;
    }
    Ok(Outcome::Value(Value::List(results)))
}

fn shape(args: &Args) -> Result<Outcome, BadRequest> {
    let condition = args.required(0, "condition")?.truthy();
    Ok(outcome(
        budget::shape(condition, text(args.required(1, "what")?)?).map(|()| Value::None),
    ))
}

fn validate_component(args: &Args) -> Result<Outcome, BadRequest> {
    let amount = args.required(2, "amount")?.truthy();
    Ok(outcome(
        budget::validate_component(
            args.required(0, "component")?,
            text(args.required(1, "what")?)?,
            amount,
        )
        .map(|()| Value::None),
    ))
}

fn validate_reservation(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::validate_reservation(
            args.required(0, "token")?,
            args.required(1, "entry")?,
            text(args.required(2, "section")?)?,
        )
        .map(|()| Value::None),
    ))
}

fn validate_record(args: &Args) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    Ok(outcome(
        budget::validate_record(&mut record).map(|()| record),
    ))
}

fn validate_state(args: &Args) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    let result = budget_result(outcome(
        budget::validate_record(&mut record).map(|()| Value::None),
    ))?;
    Ok(Outcome::Value(Value::List(vec![result, record])))
}

fn raised_result(result: Result<Value, runtime::Raised>) -> Outcome {
    match result {
        Ok(value) => Outcome::Value(value),
        Err(runtime::Raised::Refusal(error)) => error.into(),
        Err(runtime::Raised::Exception(error)) => outcome(Err(error)),
    }
}

fn load_record(args: &Args) -> Result<Outcome, BadRequest> {
    let root = Path::new(text(args.required(0, "runtime_root")?)?);
    Ok(raised_result(budget::load_record(root)))
}

fn save_record(args: &Args) -> Result<Outcome, BadRequest> {
    let root = Path::new(text(args.required(0, "root")?)?);
    runtime::fix_token("0123456789abcdef");
    Ok(raised_result(
        budget::save(root, args.required(1, "record")?).map(|()| Value::None),
    ))
}

fn save_mode(args: &Args) -> Result<Outcome, BadRequest> {
    match save_record(args)? {
        Outcome::Value(_) => {
            let path = Path::new(text(args.required(0, "root")?)?).join(budget::USAGE_FILE);
            let mode = fixture(fs::metadata(path))?.permissions().mode();
            Ok(Outcome::Value(Value::int(i64::from(mode & 0o777))))
        }
        other => Ok(other),
    }
}

fn budget_batch(args: &Args) -> Result<Outcome, BadRequest> {
    let Value::List(calls) = args.required(0, "calls")? else {
        return Err(BadRequest("expected usage calls".into()));
    };
    let mut results = Vec::with_capacity(calls.len());
    for call in calls {
        let (Some(Value::Str(name)), Some(Value::List(args)), Some(Value::Dict(kwargs))) =
            (call.get("op"), call.get("args"), call.get("kwargs"))
        else {
            return Err(BadRequest(
                "expected op, args and kwargs for each call".into(),
            ));
        };
        let (_, operation) = BUDGET_OPS
            .iter()
            .chain(ACCOUNTING_OPS)
            .find(|(op, _)| op == name && *op != "usage.budget_batch")
            .ok_or_else(|| BadRequest(format!("unknown usage operation {name}")))?;
        results.push(budget_result(operation(&Args {
            args: args.clone(),
            kwargs: kwargs.clone(),
        })?)?);
    }
    Ok(Outcome::Value(Value::List(results)))
}

fn budget_result(outcome: Outcome) -> Result<Value, BadRequest> {
    Ok(match outcome {
        Outcome::Value(value) => value,
        Outcome::Refusal {
            class,
            code,
            message,
            evidence,
        } => object([
            ("class", Value::Str(class)),
            ("code", Value::Str(code)),
            ("message", Value::Str(message)),
            ("evidence", evidence),
        ]),
        Outcome::Exception { class, message } => object([
            ("exception", Value::Str(class)),
            ("message", Value::Str(message)),
        ]),
        Outcome::Bytes(_) => return Err(BadRequest("unexpected bytes in budget batch".into())),
    })
}
