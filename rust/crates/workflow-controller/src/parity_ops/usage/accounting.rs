use std::{cell::RefCell, fs, path::Path};

use super::{object, optional, outcome, raised_result, text, Args, BadRequest, Op, Outcome};
use crate::{usage as budget, value::Value};

pub(in crate::parity_ops) const ACCOUNTING_OPS: &[(&str, Op)] = &[
    ("usage.event_constants", |_| {
        Ok(Outcome::Value(object([
            (
                "OCCURRENCE_TAIL_LINES",
                Value::int(budget::OCCURRENCE_TAIL_LINES as i64),
            ),
            (
                "OCCURRENCE_TAIL_BYTES",
                Value::int(budget::OCCURRENCE_TAIL_BYTES as i64),
            ),
            ("NOTIFIED_EVENTS", strings(budget::NOTIFIED_EVENTS)),
        ])))
    }),
    ("usage._iso", iso),
    ("usage._tail_lines", |a| {
        Ok(Outcome::Value(Value::List(budget::tail_lines(path(
            a, 0, "path",
        )?))))
    }),
    ("usage.tail_probe", tail_probe),
    ("usage._number", |a| {
        Ok(outcome(budget::number(a.required(0, "value")?).map(stamp)))
    }),
    ("usage._epoch_of", epoch_of),
    ("usage._occurrence", occurrence),
    ("usage.append_event", append_event),
    ("usage._emit", emit),
    ("usage.current_readings", current_readings),
    ("usage._merge_into", merge_into),
    ("usage.record_reading", record_reading),
    ("usage._new_window", new_window),
    ("usage._roll_over", roll_over),
    ("usage._touch_run", |a| change_spend(a, "touch")),
    ("usage._outstanding_run_ids", outstanding_run_ids),
    ("usage._charge_repository", |a| {
        change_spend(a, "repository")
    }),
    ("usage._charge_run", |a| change_spend(a, "run")),
    ("usage._append_ledger", append_ledger),
    ("usage._maintain", maintain),
    ("usage._prune", prune),
    ("usage._ledger_entry", ledger_entry),
    ("usage.forecast", forecast),
    ("usage.run_spent", |a| spend(a, "run_spent")),
    ("usage.run_outstanding", |a| spend(a, "run_outstanding")),
    ("usage.repository_spent", |a| spend(a, "repository_spent")),
    ("usage.repository_outstanding", |a| {
        spend(a, "repository_outstanding")
    }),
    ("usage.repository_window_resets_at", |a| {
        spend(a, "repository_window_resets_at")
    }),
    ("usage._all_reservations", |a| {
        Ok(outcome(
            budget::all_reservations(a.required(0, "record")?)
                .map(|i| Value::List(i.cloned().collect())),
        ))
    }),
    ("usage._label", |a| {
        Ok(Outcome::Value(Value::Str(
            budget::label(text(a.required(0, "window")?)?).into(),
        )))
    }),
    ("usage.evaluate", evaluate),
    ("usage._component", component),
];

fn strings<'a>(items: impl IntoIterator<Item = &'a str>) -> Value {
    Value::List(
        items
            .into_iter()
            .map(|s| Value::Str(s.to_owned()))
            .collect(),
    )
}

fn stamp(value: Option<f64>) -> Value {
    value.map_or(Value::None, Value::Float)
}

fn path<'a>(args: &'a Args, pos: usize, name: &str) -> Result<&'a Path, BadRequest> {
    Ok(Path::new(text(args.required(pos, name)?)?))
}

fn list(value: &Value) -> Result<&[Value], BadRequest> {
    match value {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest("expected a list".into())),
    }
}

fn iso(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::iso(args.required(0, "epoch")?).map(Value::Str),
    ))
}

fn epoch_of(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::epoch_of(args.required(0, "at")?).map(stamp),
    ))
}

fn occurrence(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::occurrence(
        path(args, 0, "runtime_root")?,
        args.required(1, "line")?,
        args.required(2, "now")?,
    )))
}

fn capture_notifications(
    root: &Path,
    call: impl FnOnce(&dyn Fn(&Value)) -> Result<Value, workflow_core::errors::WorkflowError>,
) -> Outcome {
    let calls = RefCell::new(Vec::new());
    let path = root.join(budget::EVENTS_FILE);
    let result = call(&|line| {
        let written = fs::read(&path).ok().map_or(Value::None, |bytes| {
            Value::Str(String::from_utf8_lossy(&bytes).into_owned())
        });
        calls
            .borrow_mut()
            .push(Value::List(vec![line.clone(), written]));
    });
    outcome(result.map(|result| Value::List(vec![result, Value::List(calls.into_inner())])))
}

fn append_event(args: &Args) -> Result<Outcome, BadRequest> {
    let root = path(args, 0, "runtime_root")?;
    let event = text(args.required(1, "event")?)?;
    let now = args.required(2, "now")?;
    let fields = args
        .kwargs
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "now" | "runtime_root" | "event"))
        .cloned()
        .collect();
    Ok(capture_notifications(root, |notify| {
        budget::append_event(root, event, now, &fields, notify).map(Value::Bool)
    }))
}

fn emit(args: &Args) -> Result<Outcome, BadRequest> {
    let root = path(args, 0, "runtime_root")?;
    let events = list(args.required(1, "events")?)?
        .iter()
        .map(|event| {
            let [name, fields] = list(event)? else {
                return Err(BadRequest("expected an event pair".into()));
            };
            Ok((text(name)?, fields.clone()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let now = args.required(2, "now")?;
    Ok(capture_notifications(root, |notify| {
        budget::emit(root, &events, now, notify).map(|()| Value::None)
    }))
}

fn current_readings(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::current_readings(
        args.required(0, "record")?,
        text(args.required(1, "provider")?)?,
    )))
}

fn merge_into(args: &Args) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    let result = budget::merge_into(&mut record, list(args.required(1, "readings")?)?);
    state(result, record)
}

fn record_reading(args: &Args) -> Result<Outcome, BadRequest> {
    let root = path(args, 0, "runtime_root")?;
    crate::runtime::fix_token("0123456789abcdef");
    Ok(raised_result(budget::record_reading(
        root,
        list(args.required(1, "readings")?)?,
    )))
}

fn new_window(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::new_window(
            args.required(0, "record")?,
            text(args.required(1, "provider")?)?,
            text(args.required(2, "window")?)?,
            args.required(3, "old_resets_at")?,
            args.required(4, "now")?,
        )
        .map(|(start, reset)| Value::List(vec![start, reset])),
    ))
}

fn state(result: budget::Result<()>, value: Value) -> Result<Outcome, BadRequest> {
    state_with(result.map(|()| Value::None), value)
}

fn state_with(result: budget::Result<Value>, value: Value) -> Result<Outcome, BadRequest> {
    Ok(Outcome::Value(Value::List(vec![
        super::budget_result(outcome(result))?,
        value,
    ])))
}

fn roll_over(args: &Args) -> Result<Outcome, BadRequest> {
    let mut reservation = args.required(1, "reservation")?.clone();
    let result = budget::roll_over(
        args.required(0, "record")?,
        &mut reservation,
        args.required(2, "now")?,
    );
    state(result, reservation)
}

fn change_spend(args: &Args, scope: &str) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    let provider = text(args.required(1, "provider")?)?;
    let result = match scope {
        "touch" => budget::touch_run(
            &mut record,
            provider,
            args.required(2, "run_id")?,
            args.required(3, "now")?,
        ),
        "run" => budget::charge_run(
            &mut record,
            provider,
            args.required(2, "run_id")?,
            args.required(3, "amount")?,
            args.required(4, "now")?,
        ),
        _ => budget::charge_repository(
            &mut record,
            provider,
            args.required(2, "repository")?,
            args.required(3, "window_resets_at")?,
            args.required(4, "amount")?,
            args.required(5, "now")?,
        ),
    };
    state(result, record)
}

fn outstanding_run_ids(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::outstanding_run_ids(
            args.required(0, "record")?,
            text(args.required(1, "provider")?)?,
        )
        .map(|runs| {
            let mut runs: Vec<_> = runs.into_iter().collect();
            runs.sort();
            Value::List(runs.into_iter().map(Value::Str).collect())
        }),
    ))
}

fn append_ledger(args: &Args) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    let result = budget::append_ledger(&mut record, args.required(1, "entry")?.clone());
    state(result, record)
}

fn maintain(args: &Args) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    let result = budget::maintain(&mut record, args.required(1, "now")?).map(|events| {
        Value::List(
            events
                .into_iter()
                .map(|(name, fields)| Value::List(vec![Value::Str(name.into()), fields]))
                .collect(),
        )
    });
    state_with(result, record)
}

fn prune(args: &Args) -> Result<Outcome, BadRequest> {
    let mut record = args.required(0, "record")?.clone();
    let result = budget::prune(&mut record, args.required(1, "now")?);
    state(result, record)
}

fn ledger_entry(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::ledger_entry(
        args.required(0, "token")?,
        args.required(1, "reservation")?,
        args.required(2, "now")?,
        budget::LedgerDelta {
            end_resets: args.required(3, "end_resets")?,
            five_hour: args.required(4, "five_hour")?,
            weekly: args.required(5, "weekly")?,
            after_five: args.required(6, "after_five")?,
            after_weekly: args.required(7, "after_weekly")?,
            charged: args.required(8, "charged")?,
            delta: args.required(9, "delta")?,
        },
    )))
}

pub(super) fn limits(value: &Value) -> budget::Limits {
    let mut out = budget::Limits::default();
    macro_rules! copy_fields {
        ($($field:ident),+) => {
            $(if let Some(value) = value.get(stringify!($field)) {
                out.$field = value.clone();
            })+
        }
    }
    copy_fields!(
        provider,
        pause_at_percent,
        weekly_pause_at_percent,
        resume_grace_seconds,
        max_wait_seconds,
        reservation_seconds,
        default_job_percent,
        default_job_weekly_percent,
        run_cap_percent,
        repository_cap_percent
    );
    if let Some(enabled) = value.get("enabled") {
        out.enabled = enabled.truthy();
    }
    out
}

fn forecast(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(
        budget::forecast(
            args.required(0, "record")?,
            text(args.required(1, "provider")?)?,
            args.required(2, "role")?,
            args.required(3, "model")?,
            &limits(args.required(4, "limits")?),
        )
        .map(|values| Value::List(values.into())),
    ))
}

fn spend(args: &Args, what: &str) -> Result<Outcome, BadRequest> {
    let record = args.required(0, "record")?;
    let provider = text(args.required(1, "provider")?)?;
    let result = match what {
        "run_spent" => budget::run_spent(record, provider, args.required(2, "run_id")?),
        "run_outstanding" => budget::run_outstanding(record, provider, args.required(2, "run_id")?),
        _ => {
            let repo = args.required(2, "repository")?;
            let now = args.required(3, "now")?;
            match what {
                "repository_spent" => budget::repository_spent(record, provider, repo, now),
                "repository_outstanding" => {
                    budget::repository_outstanding(record, provider, repo, now)
                }
                _ => budget::repository_window_resets_at(record, provider, repo, now),
            }
        }
    };
    Ok(outcome(result))
}

fn evaluate(args: &Args) -> Result<Outcome, BadRequest> {
    let [five, weekly] = list(args.required(4, "forecast")?)? else {
        return Err(BadRequest("expected two forecasts".into()));
    };
    let mut notes = match args.optional(10, "notes") {
        Some(value) if !matches!(value, Value::None) => Some(list(value)?.to_vec()),
        _ => None,
    };
    let result = budget::evaluate(budget::Evaluation {
        provider: text(args.required(0, "provider")?)?,
        readings: args.required(1, "readings")?,
        reservations: list(args.required(2, "reservations")?)?,
        settings: &limits(args.required(3, "settings")?),
        forecast: [five, weekly],
        run_spent: args.required(5, "run_spent")?,
        run_outstanding: args.required(6, "run_outstanding")?,
        repository_spent: args.required(7, "repository_spent")?,
        repository_outstanding: args.required(8, "repository_outstanding")?,
        now: args.required(9, "now")?,
        notes: notes.as_mut(),
        run_named: args.optional(11, "run_named").is_none_or(Value::truthy),
        repository_named: args
            .optional(12, "repository_named")
            .is_none_or(Value::truthy),
        repository_window_resets_at: optional(args, 13, "repository_window_resets_at"),
    });
    state_with(
        result.map(|decision| match decision {
            budget::Decision::Go => Value::Str(budget::GO.into()),
            budget::Decision::Hold(hold) => hold_value(hold),
        }),
        notes.map_or(Value::None, Value::List),
    )
}

pub(super) fn hold_value(hold: budget::Hold) -> Value {
    object([
        ("provider", Value::Str(hold.provider)),
        ("window", Value::Str(hold.window.into())),
        ("percent", hold.percent),
        ("forecast", hold.forecast),
        ("resume_at", hold.resume_at),
        ("reason", Value::Str(hold.reason)),
        ("waitable", Value::Bool(hold.waitable)),
        ("resets_at", hold.resets_at),
        ("outstanding", Value::Bool(hold.outstanding)),
    ])
}

fn component(args: &Args) -> Result<Outcome, BadRequest> {
    Ok(outcome(budget::component(
        args.required(0, "reading")?,
        args.required(1, "amount")?,
        args.required(2, "now")?,
    )))
}

fn tail_probe(args: &Args) -> Result<Outcome, BadRequest> {
    let path = path(args, 0, "path")?;
    let hex = |pos, key| {
        let raw = text(args.required(pos, key)?)?;
        if !raw.is_ascii() || raw.len() % 2 != 0 {
            return Err(BadRequest("expected hex bytes".into()));
        }
        (0..raw.len())
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(&raw[i..i + 2], 16)
                    .map_err(|error| BadRequest(error.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()
    };
    let padding = match args.required(2, "padding")? {
        Value::Int(n) => n.parse::<usize>().map_err(|e| BadRequest(e.to_string()))?,
        _ => return Err(BadRequest("expected an integer padding length".into())),
    };
    let mut data = hex(1, "prefix")?;
    data.extend(std::iter::repeat_n(b' ', padding));
    data.extend(hex(3, "suffix")?);
    super::fixture(fs::write(path, data))?;
    let lines = Value::List(budget::tail_lines(path));
    super::fixture(fs::remove_file(path))?;
    if args.optional(4, "ascii_result").is_some_and(Value::truthy) {
        Ok(outcome(crate::value::dumps(&lines).map(Value::Str)))
    } else {
        Ok(Outcome::Value(lines))
    }
}
