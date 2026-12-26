use std::{
    cell::RefCell,
    fs::{self, File},
    path::Path,
};

use super::{
    accounting::{hold_value, limits},
    budget_result, object, optional, raised_result, text, Args, BadRequest, Op, Outcome,
};
use crate::{
    pynum::Num,
    runtime::{self, Raised},
    usage as budget,
    value::Value,
};

pub(in crate::parity_ops) const CALL_OPS: &[(&str, Op)] = &[("usage.calls", sequence)];

fn string(s: impl Into<String>) -> Value {
    Value::Str(s.into())
}

fn file_bytes(root: &Path, name: &str) -> Value {
    fs::read(root.join(name)).map_or(Value::None, |bytes| {
        string(
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        )
    })
}

fn is_locked(root: &Path) -> bool {
    File::open(root.join("usage.lock"))
        .is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

fn sequence(args: &Args) -> Result<Outcome, BadRequest> {
    run_sequence(args, true)
}

pub(super) fn run_sequence(
    args: &Args,
    capture_notifications: bool,
) -> Result<Outcome, BadRequest> {
    let root = Path::new(text(args.required(0, "root")?)?);
    let Value::List(calls) = args.required(1, "calls")? else {
        return Err(BadRequest("expected usage calls".into()));
    };
    runtime::fix_token("0123456789abcdef");
    let mut results = Vec::with_capacity(calls.len());
    for call in calls {
        let (Some(Value::Str(name)), Some(Value::List(args)), Some(Value::Dict(kwargs))) =
            (call.get("op"), call.get("args"), call.get("kwargs"))
        else {
            return Err(BadRequest(
                "expected op, args and kwargs for each call".into(),
            ));
        };
        let notifications = RefCell::new(Vec::new());
        let notify = |line: &Value| {
            notifications.borrow_mut().push(object([
                ("line", line.clone()),
                ("record", file_bytes(root, budget::USAGE_FILE)),
                ("history", file_bytes(root, budget::EVENTS_FILE)),
                ("locked", Value::Bool(is_locked(root))),
            ]));
        };
        let callbacks = RefCell::new(Vec::new());
        let result = invoke(
            root,
            name,
            &Args {
                args: args.clone(),
                kwargs: kwargs.clone(),
            },
            capture_notifications.then_some(&notify),
            &callbacks,
        )?;
        results.push(object([
            ("result", budget_result(raised_result(result))?),
            ("record", file_bytes(root, budget::USAGE_FILE)),
            ("history", file_bytes(root, budget::EVENTS_FILE)),
            ("notify", Value::List(notifications.into_inner())),
            ("callbacks", Value::List(callbacks.into_inner())),
        ]));
    }
    Ok(Outcome::Value(Value::List(results)))
}

fn invoke(
    root: &Path,
    name: &str,
    args: &Args,
    notify: Option<&dyn Fn(&Value)>,
    callbacks: &RefCell<Vec<Value>>,
) -> Result<Result<Value, Raised>, BadRequest> {
    if name == "usage.renewal_interval" {
        let seconds = Num::from_value(args.required(0, "reservation_seconds")?)
            .ok_or_else(|| BadRequest("expected reservation seconds".into()))?;
        return Ok(seconds
            .to_f64()
            .map(budget::renewal_interval)
            .map(Value::Float)
            .map_err(Into::into));
    }
    let now = args.required(usize::MAX, "now")?;
    let token = || text(args.required(0, "token")?);
    let kw = |key| optional(args, usize::MAX, key);
    Ok(match name {
        "usage.admit" => {
            let limits = limits(kw("limits"));
            let readings = match args.optional(usize::MAX, "readings") {
                None => &[],
                Some(Value::List(items)) => items.as_slice(),
                _ => return Err(BadRequest("expected a list of readings".into())),
            };
            let request = budget::AdmissionRequest {
                provider: text(args.required(usize::MAX, "provider")?)?,
                role: kw("role"),
                model: kw("model"),
                repository: kw("repository"),
                run_id: kw("run_id"),
                limits: &limits,
                now,
                readings,
                reserve: args
                    .optional(usize::MAX, "reserve")
                    .is_none_or(Value::truthy),
            };
            let result = if let Some(token) = args.optional(usize::MAX, "fixed_token") {
                let token = text(token)?;
                budget::admit_with_token(
                    root,
                    request,
                    &|| Ok(token.to_owned()),
                    notify.unwrap_or(&budget::notify),
                )
            } else if let Some(notify) = notify {
                budget::admit_with_notify(root, request, notify)
            } else {
                budget::admit(root, request)
            };
            result.map(|admission| {
                object([
                    ("token", admission.token.map_or(Value::None, string)),
                    ("hold", admission.hold.map_or(Value::None, hold_value)),
                    ("forecast", Value::List(admission.forecast.into())),
                    ("notes", Value::List(admission.notes)),
                ])
            })
        }
        "usage.bind_job" => {
            let (token, job_id) = (token()?, text(args.required(1, "job_id")?)?);
            match notify {
                Some(notify) => budget::bind_job_with_notify(root, token, job_id, now, notify),
                None => budget::bind_job(root, token, job_id, now),
            }
            .map(Value::Bool)
        }
        "usage.renew" => {
            let (token, seconds) = (token()?, args.required(usize::MAX, "reservation_seconds")?);
            match notify {
                Some(notify) => budget::renew_with_notify(root, token, seconds, now, notify),
                None => budget::renew(root, token, seconds, now),
            }
            .map(string)
        }
        "usage.complete" => {
            let token = token()?;
            let completion = budget::Completion {
                end_readings: args.required(1, "end_readings")?,
                outcome: text(args.required(2, "outcome")?)?,
                now,
                usage_block: kw("usage_block"),
                stream_start: kw("stream_start"),
            };
            match notify {
                Some(notify) => budget::complete_with_notify(root, token, completion, notify),
                None => budget::complete(root, token, completion),
            }
            .map(|result| {
                object([
                    ("status", string(result.status)),
                    ("entry", result.entry.unwrap_or(Value::None)),
                    ("reason", result.reason.map_or(Value::None, string)),
                ])
            })
        }
        "usage.token_state" => budget::token_state(root, token()?, now).map(string),
        "usage.settle_pending" => {
            let jobs = args.required(0, "jobs")?;
            let trace = |call, id| {
                callbacks.borrow_mut().push(Value::List(vec![
                    string(call),
                    id,
                    Value::Bool(is_locked(root)),
                ]))
            };
            let load_job = |id: &str| {
                trace("load_job", string(id));
                Ok(jobs
                    .get(id)
                    .filter(|job| !matches!(job, Value::None))
                    .cloned())
            };
            let never_launched = |job: &Value| {
                trace(
                    "never_launched",
                    job.get("id").cloned().unwrap_or(Value::None),
                );
                Ok(job.get("never_launched").is_some_and(Value::truthy))
            };
            let is_terminal = |job: &Value| {
                trace("is_terminal", job.get("id").cloned().unwrap_or(Value::None));
                Ok(job.get("terminal").is_some_and(Value::truthy))
            };
            match notify {
                Some(notify) => budget::settle_pending_with_notify(
                    root,
                    &load_job,
                    &never_launched,
                    &is_terminal,
                    now,
                    notify,
                ),
                None => budget::settle_pending(root, &load_job, &never_launched, &is_terminal, now),
            }
            .map(|settled| {
                Value::List(
                    settled
                        .into_iter()
                        .map(|job| {
                            object([
                                ("token", string(job.token)),
                                ("job_id", string(job.job_id)),
                                ("action", string(job.action)),
                            ])
                        })
                        .collect(),
                )
            })
        }
        "usage.snapshot" => budget::snapshot(root, now),
        _ => return Err(BadRequest(format!("unknown usage call {name}"))),
    })
}
