use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

use workflow_core::errors::WorkflowError;

use super::worker::OwnNamespace;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::{
    observe::{self, Clock, Tail, Tools},
    pynum::Num,
    value::{self, Value},
    worker_stream,
};

pub(super) const OPS: &[(&str, Op)] = &[("observe.script", script)];

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&Value::None)
}

fn list(v: &Value) -> Result<&[Value], BadRequest> {
    match v {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest("expected list".into())),
    }
}

fn integer(v: &Value) -> Result<i64, BadRequest> {
    match v {
        Value::Int(digits) => digits.parse().map_err(bad),
        _ => Err(BadRequest("expected integer".into())),
    }
}

fn number(v: &Value) -> Result<f64, BadRequest> {
    Num::from_value(v)
        .ok_or_else(|| BadRequest("expected number".into()))?
        .to_f64()
        .map_err(bad)
}

fn bad(e: impl std::fmt::Display) -> BadRequest {
    BadRequest(e.to_string())
}

fn strings(lines: Vec<String>) -> Value {
    Value::List(lines.into_iter().map(Value::Str).collect())
}

fn exception(e: WorkflowError) -> Value {
    Value::Dict(vec![
        ("exception".into(), Value::Str(e.class().into())),
        ("message".into(), Value::Str(e.message().into())),
    ])
}

fn rendered(result: Result<String, WorkflowError>) -> Value {
    result.map_or_else(exception, Value::Str)
}

fn line(step: &Value) -> Result<String, BadRequest> {
    if let Some(raw) = step.get("line") {
        return Ok(text(raw)?.to_owned());
    }
    if let Some(depth) = step.get("depth") {
        let n = usize::try_from(integer(depth)?).map_err(bad)?;
        return Ok(format!(
            r#"{{"type":"deep","value":{}0{}}}"#,
            "[".repeat(n),
            "]".repeat(n)
        ));
    }
    value::dumps(field(step, "object")).map_err(bad)
}

fn present(event: &Value, operation: &Value, clock: &Clock) -> Value {
    if field(operation, "kind_only").truthy() {
        return field(event, "kind").clone();
    }
    let keys = match event {
        Value::Dict(fields) => fields.iter().map(|(key, _)| key.clone()).collect(),
        _ => Vec::new(),
    };
    Value::Dict(vec![
        ("keys".into(), strings(keys)),
        ("body".into(), rendered(observe::body(event, clock))),
        ("text".into(), rendered(observe::render_text(event, clock))),
        ("json".into(), rendered(observe::render_json(event))),
    ])
}

fn recorded_time(v: &Value) -> Value {
    observe::parse_at(v).map_or(Value::None, |at| {
        Value::List(vec![
            Value::int(at.unix_seconds),
            Value::int(i64::from(at.microsecond)),
        ])
    })
}

fn tail(step: &Value) -> Result<Value, BadRequest> {
    let path = Path::new("observe.log");
    let mut tail = Tail::new(path);
    let mut out = Vec::new();
    for action in list(field(step, "actions"))? {
        let kind = text(field(action, "op"))?;
        match kind {
            "read" => out.push(strings(tail.read_lines())),
            "flush" => out.push(strings(tail.flush())),
            "iterate" => {
                let count = usize::try_from(integer(field(action, "count"))?).map_err(bad)?;
                out.push(strings((&mut tail).into_iter().take(count).collect()));
            }
            "write" | "append" => {
                let bytes = if let Some(hex) = action.get("hex") {
                    let (pairs, remainder) = text(hex)?.as_bytes().as_chunks::<2>();
                    if !remainder.is_empty() {
                        return Err(BadRequest("expected pairs of hexadecimal digits".into()));
                    }
                    pairs
                        .iter()
                        .map(|pair| {
                            u8::from_str_radix(std::str::from_utf8(pair).map_err(bad)?, 16)
                                .map_err(bad)
                        })
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    text(field(action, "text"))?.as_bytes().to_vec()
                };
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(kind == "append")
                    .truncate(kind == "write")
                    .open(path)
                    .and_then(|mut file| file.write_all(&bytes))
                    .map_err(bad)?;
            }
            "directory" => fs::create_dir(path).map_err(bad)?,
            "remove_directory" => fs::remove_dir(path).map_err(bad)?,
            _ => return Err(BadRequest(format!("unknown tail action {kind}"))),
        }
    }
    if path.is_file() {
        fs::remove_file(path).map_err(bad)?;
    }
    Ok(Value::List(out))
}

fn script(args: &Args) -> Result<Outcome, BadRequest> {
    let clock = Clock::fixed(integer(args.required(0, "now")?)?);
    // The C library reads the zone at its first use, which is below.
    std::env::set_var("TZ", text(args.required(1, "zone")?)?);
    let mut tools = Tools::new();
    let mut out = Vec::new();
    let proc_root = Path::new("proc-fixture");
    let own = proc_root.is_dir().then(|| OwnNamespace::new(proc_root));
    let _own = own.transpose()?;
    for step in list(args.required(2, "steps")?)? {
        let value = field(step, "value");
        out.push(match text(field(step, "op"))? {
            "line" => Value::List(
                observe::normalise(text(field(step, "source"))?, &line(step)?, &mut tools)
                    .iter()
                    .map(|event| present(event, step, &clock))
                    .collect(),
            ),
            "notice" => present(&observe::notice(text(value)?), step, &clock),
            "event" => present(value, step, &clock),
            "tail" => tail(step)?,
            "parse_at" => recorded_time(value),
            "parse_worker_iso" => {
                let n = Num::from_value(value)
                    .ok_or_else(|| BadRequest("expected worker time".into()))?;
                worker_stream::iso(Some(&n)).map_or_else(exception, |at| recorded_time(&at))
            }
            "age_text" => rendered(observe::age_text(value)),
            "seconds_text" => rendered(observe::seconds_text(value)),
            "minutes" => rendered(observe::minutes(number(value)?)),
            "plural" => Value::Str(observe::plural(
                integer(field(step, "count"))?,
                text(value)?,
            )),
            "waiting_text" => rendered(observe::waiting_text(
                field(step, "pid"),
                value,
                field(step, "attached").truthy(),
                number(field(step, "age"))?,
                &clock,
            )),
            "live_not_owned" => {
                Value::List(observe::live_not_owned(value, Path::new("proc-fixture")))
            }
            "pids_text" => rendered(observe::pids_text(list(value)?)),
            "diagnosis" => observe::stream_diagnosis(value)
                .and_then(|diagnosis| {
                    diagnosis.map_or(Ok(Value::None), |d| {
                        let lines = observe::diagnosis_lines(&d)?;
                        Ok(Value::List(vec![d, strings(lines)]))
                    })
                })
                .unwrap_or_else(exception),
            op => return Err(BadRequest(format!("unknown observer operation {op}"))),
        });
    }
    Ok(Outcome::Value(Value::List(out)))
}
