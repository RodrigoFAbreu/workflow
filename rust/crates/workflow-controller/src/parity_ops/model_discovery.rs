//! Script the clock, resolver and runner for model discovery.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::datetime::{fromisoformat, Parsed};

use super::contract::{dict, entries};
use super::functional::{field, items, number, optional, raw, string, strings};
use super::{text, Args, BadRequest, Op, Outcome};
use crate::anchor::OWNERSHIP_VAR;
use crate::gitrepo::subprocess::Environment;
use crate::model_discovery::{self};
use crate::review::{self, ReviewError, RunResult};
use crate::runtime::{self, Raised};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("model_discovery.lookups", lookups)];

const TOKEN: &str = "0123456789abcdef";

fn clock(value: &Value) -> Result<SystemTime, BadRequest> {
    let stamp = text(value)?;
    let Parsed::Aware(micros) = fromisoformat(stamp) else {
        return Err(BadRequest(format!("invalid clock reading {stamp:?}")));
    };
    let unix = u64::try_from(micros - 719_162 * 86_400_000_000);
    let unix = unix.map_err(|e| BadRequest(e.to_string()))?;
    Ok(UNIX_EPOCH + Duration::from_micros(unix))
}

fn scripted_error(spec: &Value) -> Result<Option<ReviewError>, BadRequest> {
    let Some(error) = spec.get("error") else {
        return Ok(None);
    };
    let class = text(field(error, "class"))?;
    let message = text(field(error, "message"))?;
    let err = match class {
        "ReviewLaunchRefusedError" => review::refuse(message, vec![]),
        "KeyboardInterrupt" => ReviewError::Interrupted,
        class => {
            let class = [
                "FileNotFoundError",
                "MemoryError",
                "PermissionError",
                "RuntimeError",
                "ValueError",
            ]
            .into_iter()
            .find(|known| *known == class)
            .ok_or_else(|| BadRequest(format!("unknown exception {class}")))?;
            WorkflowError::builtin(class, message).into()
        }
    };
    Ok(Some(err))
}

fn run_result(spec: &Value) -> Result<RunResult, BadRequest> {
    let stdout = field(spec, "stdout");
    let stdout = if let Some(repeated) = stdout.get("repeat") {
        let count = usize::try_from(number(field(stdout, "count"))?)
            .map_err(|e| BadRequest(e.to_string()))?;
        let mut bytes = stdout
            .get("prefix")
            .map(raw)
            .transpose()?
            .unwrap_or_default();
        bytes.extend(raw(repeated)?.repeat(count));
        bytes
    } else {
        raw(stdout)?
    };
    let exit_code = match field(spec, "exit_code") {
        Value::None => None,
        code => Some(i32::try_from(number(code)?).map_err(|e| BadRequest(e.to_string()))?),
    };
    Ok(RunResult {
        exit_code,
        timed_out: matches!(field(spec, "timed_out"), Value::Bool(true)),
        stdout,
        stderr: spec.get("stderr").map(raw).transpose()?.unwrap_or_default(),
        pid: 1,
        pgid: 1,
    })
}

fn show_tag(value: &str, tags: &mut HashMap<String, usize>) -> String {
    let (prefix, tag) = value
        .rsplit_once(':')
        .map_or(("", value), |(prefix, tag)| (prefix, tag));
    let pid = format!("model-lookup-{}-", std::process::id());
    if tag.strip_prefix(&pid).is_some_and(|hex| {
        hex.len() == 16
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        let next = tags.len() + 1;
        let index = tags.entry(tag.into()).or_insert(next);
        let inherited = if prefix.is_empty() {
            String::new()
        } else {
            format!("{prefix}:")
        };
        format!("{inherited}model-lookup-<pid>-<{index}>")
    } else {
        value.to_owned()
    }
}

fn show_run(
    argv: &[OsString],
    cwd: &Path,
    env: &Environment,
    timeout: Duration,
    tags: &mut HashMap<String, usize>,
) -> Value {
    let env = env
        .iter()
        .map(|(key, value)| {
            let key = key.to_string_lossy().into_owned();
            let value = value.to_string_lossy();
            let value = if key == OWNERSHIP_VAR {
                show_tag(&value, tags)
            } else {
                value.into_owned()
            };
            (key, string(value))
        })
        .collect();
    dict(vec![
        (
            "command",
            Value::List(
                argv.iter()
                    .map(|arg| string(arg.to_string_lossy()))
                    .collect(),
            ),
        ),
        ("cwd", string(cwd.to_string_lossy())),
        ("env", Value::Dict(env)),
        ("timeout", Value::int(timeout.as_secs() as i64)),
    ])
}

fn show_result(answer: review::Result<crate::routing::ModelDiscovery>) -> Value {
    match answer {
        Ok(record) => dict(vec![(
            "ok",
            dict(vec![
                ("models", strings(&record.models)),
                ("source", string(record.source)),
                ("fetched_at", optional(record.fetched_at)),
                ("reason", optional(record.reason)),
            ]),
        )]),
        Err(ReviewError::Raised(Raised::Refusal(exc))) => dict(vec![(
            "refused",
            dict(vec![
                ("class", string(exc.kind.class_name())),
                ("code", string(exc.kind.code())),
                ("message", string(exc.message)),
                ("evidence", Value::Dict(exc.evidence)),
            ]),
        )]),
        Err(ReviewError::Raised(exc)) => dict(vec![(
            "raised",
            string(format!("{}: {exc}", exc.class_name())),
        )]),
        Err(ReviewError::Interrupted) => dict(vec![("raised", string("KeyboardInterrupt: "))]),
    }
}

fn lookup(spec: &Value, tags: &mut HashMap<String, usize>) -> Result<Value, BadRequest> {
    let resolve = field(spec, "resolve");
    let binary = PathBuf::from(text(field(resolve, "binary"))?);
    let resolution = scripted_error(resolve)?.map_or(Ok(binary), Err);
    let run = field(spec, "run");
    let execution = match scripted_error(run)? {
        Some(exc) => Err(exc),
        None => Ok(run_result(run)?),
    };
    let env: Option<Environment> = spec
        .get("environ")
        .filter(|v| !matches!(v, Value::None))
        .map(entries)
        .transpose()?
        .map(|pairs| {
            pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect()
        });
    let calls = RefCell::new(Vec::new());
    let answer = model_discovery::lookup(
        text(field(spec, "harness"))?,
        Path::new(text(field(spec, "root"))?),
        clock(field(spec, "now"))?,
        |argv, cwd, env, timeout| {
            calls
                .borrow_mut()
                .push(dict(vec![("run", show_run(argv, cwd, env, timeout, tags))]));
            execution
        },
        |name| {
            calls
                .borrow_mut()
                .push(dict(vec![("resolve", string(name))]));
            resolution
        },
        !matches!(field(spec, "allow_run"), Value::Bool(false)),
        env.as_ref(),
    );
    Ok(dict(vec![
        ("result", show_result(answer)),
        ("calls", Value::List(calls.into_inner())),
    ]))
}

fn lookups(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token(TOKEN);
    let mut tags = HashMap::new();
    let results = items(args.required(0, "calls")?)?
        .iter()
        .map(|spec| lookup(spec, &mut tags))
        .collect::<Result<_, _>>()?;
    Ok(Outcome::Value(Value::List(results)))
}
