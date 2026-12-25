//! The parity shim's operations for `retention`. `retention_wrappers.py` is their Python side.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::Duration;

use workflow_platform::process::Interrupts;
use workflow_pyvalue::value::Value;

use crate::parity_compatibility::{bytes_path, dict, list, owned_list, str};
use crate::parity_ops::{Args, BadRequest, Op, Outcome};
use crate::parity_release::exception;
use crate::parity_source::encoded;
use crate::release::Natural;
use crate::retention::{self, FetchError, LaunchError, NotAvailable};

pub(crate) const OPS: &[(&str, Op)] = &[
    ("retention.constants", |_| Ok(Outcome::Value(constants()))),
    ("retention.notes", |args| {
        let Value::Str(target) = args.required(0, "target")? else {
            return Err(BadRequest("target must be a string".to_owned()));
        };
        let target = bytes_path(target);
        let notes = [
            retention::not_managed_note(&target),
            retention::no_script_note(&target),
        ];
        let shown = notes.map(|note| owned_list(&retention::render_note(&note)));
        Ok(Outcome::Value(Value::List(shown.into())))
    }),
    ("retention.release_keys", |args| {
        let key = |version: &Value| {
            let int = |part: &Natural| Value::Int(part.digits().to_owned());
            encoded(match retention::release_key(version) {
                Ok(Some(key)) => Outcome::Value(Value::List(key.iter().map(int).collect())),
                Ok(None) => Outcome::Value(Value::None),
                Err(error) => exception(&error),
            })
        };
        let keys = items(args, "versions")?.iter().map(key).collect();
        Ok(Outcome::Value(Value::List(keys)))
    }),
    ("retention.fetch", |args| {
        let mut outcomes = Vec::new();
        for call in items(args, "calls")? {
            let (target, script) = (path(call, "target")?, path(call, "script")?);
            let timeout = seconds(call).unwrap_or(retention::TIMEOUT);
            let found = retention::fetch(&target, &script, timeout, &Interrupts::never());
            let (report, refusal) = match found {
                Ok(retention::Outcome::Report(report)) => (report, Value::None),
                Ok(retention::Outcome::Refusal(refusal)) => (Value::None, note(&refusal)),
                Err(FetchError::Python(error)) => return Ok(exception(&error)),
                Err(FetchError::Interrupted) => {
                    return Err(BadRequest("nothing interrupts it".to_owned()))
                }
            };
            outcomes.push(dict([("report", report), ("refusal", refusal)]));
        }
        Ok(Outcome::Value(Value::List(outcomes)))
    }),
    ("retention.launch", |args| {
        let results = items(args, "calls")?.iter().map(launch);
        Ok(Outcome::Value(Value::List(
            results.collect::<Result<_, _>>()?,
        )))
    }),
];

fn launch(call: &Value) -> Result<Value, BadRequest> {
    let words = match call.get("args") {
        Some(Value::List(words)) => words.as_slice(),
        _ => &[],
    };
    let word = |word: &Value| match word {
        Value::Str(text) => Ok(text.clone()),
        _ => Err(BadRequest("an argument must be a string".to_owned())),
    };
    let words = words.iter().map(word).collect::<Result<Vec<_>, _>>()?;
    let words: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let (root, script) = (path(call, "root")?, path(call, "script")?);
    let timeout = seconds(call).unwrap_or(Duration::from_secs(100));
    let latin1 = |bytes: &[u8]| Value::Str(bytes.iter().map(|b| char::from(*b)).collect());
    let done = retention::launch_script(&root, &words, timeout, &script, &Interrupts::never());
    Ok(match done {
        Ok(done) => dict([
            ("returncode", Value::int(i64::from(done.returncode))),
            ("stdout", latin1(&done.stdout)),
            ("stderr", latin1(&done.stderr)),
        ]),
        Err(LaunchError::Timeout) => str("timeout"),
        Err(LaunchError::NotStarted(error)) => str(&format!("not started: {error}")),
        Err(LaunchError::NoPython(found)) => note(&found),
        Err(error) => return Err(BadRequest(format!("{error:?}"))),
    })
}

fn items<'a>(args: &'a Args, name: &str) -> Result<&'a [Value], BadRequest> {
    match args.required(0, name)? {
        Value::List(items) => Ok(items),
        _ => Err(BadRequest(format!("{name} must be a list"))),
    }
}

fn path(call: &Value, key: &str) -> Result<PathBuf, BadRequest> {
    match call.get(key) {
        Some(Value::Str(text)) => Ok(bytes_path(text)),
        _ => Err(BadRequest(format!("{key} must be a string"))),
    }
}

fn seconds(call: &Value) -> Option<Duration> {
    match call.get("timeout") {
        Some(Value::Int(seconds)) => seconds.parse().ok().map(Duration::from_secs),
        _ => None,
    }
}

fn note(found: &NotAvailable) -> Value {
    dict([("cause", str(&found.cause)), ("step", str(&found.step))])
}

fn constants() -> Value {
    let int = |n: usize| Value::Int(n.to_string());
    let release = |key: [u64; 3]| Value::List(key.map(|n| Value::Int(n.to_string())).into());
    let timeout = retention::TIMEOUT.as_secs();
    dict([
        ("SCRIPT", str(retention::SCRIPT)),
        ("EXECUTED", list(&retention::EXECUTED)),
        ("PROGRAM", str(retention::PROGRAM)),
        ("TIMEOUT_SECONDS", Value::Int(timeout.to_string())),
        ("SCHEMA_VERSION", Value::int(retention::SCHEMA_VERSION)),
        ("KIND", str(retention::KIND)),
        ("PATH_LIMIT", int(retention::PATH_LIMIT)),
        ("ERROR_LIMIT", int(retention::ERROR_LIMIT)),
        ("ID_LIMIT", int(retention::ID_LIMIT)),
        ("SHOWN_LIMIT", int(retention::SHOWN_LIMIT)),
        ("ARCHIVE_FROM", release(retention::ARCHIVE_FROM)),
        ("REMOVE_FROM", release(retention::REMOVE_FROM)),
        ("PRUNE_FROM", release(retention::PRUNE_FROM)),
        ("STEP_RUN_DIRECTLY", str(retention::STEP_RUN_DIRECTLY)),
        ("STEP_UPDATE_MANAGER", str(retention::STEP_UPDATE_MANAGER)),
        ("STEP_REINSTALL", str(retention::STEP_REINSTALL)),
        ("STEP_FORGE", str(retention::STEP_FORGE)),
        ("STEP_RATE_LIMITED", str(retention::STEP_RATE_LIMITED)),
        ("STEP_INCOMPLETE", str(retention::STEP_INCOMPLETE)),
    ])
}
