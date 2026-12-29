//! The operation of the private runner: `contract.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/contract_wrappers.py` is their Python side.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::git::Timeout;
use workflow_platform::process::Interrupts;

use super::gitops::seconds;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::value::Value;
use crate::workflow_contract::{self, Completed, Context, InPlace, PrivateRun, QueryError};

pub(super) const OPS: &[(&str, Op)] = &[("contract.call", contract)];

impl From<QueryError> for Outcome {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::Refused(error) => error.into(),
            QueryError::Raised(error) => Outcome::Exception {
                class: error.class().to_owned(),
                message: error.message().to_owned(),
            },
            QueryError::Interrupted => Outcome::Exception {
                class: "KeyboardInterrupt".to_owned(),
                message: String::new(),
            },
        }
    }
}

pub(super) fn dict(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(crate::runtime::evidence(items))
}

/// An option of the call; `None` when it is absent or null.
pub(super) fn option<'a>(args: &'a Args, name: &str) -> Option<&'a Value> {
    args.optional(usize::MAX, name)
        .filter(|value| !matches!(value, Value::None))
}

pub(super) fn text_option<'a>(args: &'a Args, name: &str) -> Result<Option<&'a str>, BadRequest> {
    option(args, name).map(text).transpose()
}

fn flag(args: &Args, name: &str) -> bool {
    matches!(option(args, name), Some(Value::Bool(true)))
}

pub(super) fn list(value: &Value) -> Result<Vec<String>, BadRequest> {
    match value {
        Value::List(items) => items.iter().map(|v| Ok(text(v)?.to_owned())).collect(),
        other => Err(BadRequest(format!("expected a list, not {other:?}"))),
    }
}

pub(super) fn entries(value: &Value) -> Result<Vec<(String, String)>, BadRequest> {
    match value {
        Value::Dict(items) => items
            .iter()
            .map(|(key, value)| Ok((key.clone(), text(value)?.to_owned())))
            .collect(),
        other => Err(BadRequest(format!("expected an object, not {other:?}"))),
    }
}

/// `interrupt_at` lists the checks at which a Ctrl-C arrives; "signal" waits for a real one.
pub(super) fn interrupts(args: &Args) -> Result<Interrupts, BadRequest> {
    let checks = match option(args, "interrupt_at") {
        None => return Ok(Interrupts::never()),
        Some(Value::Str(_)) => {
            return Interrupts::install().map_err(|e| BadRequest(e.to_string()));
        }
        Some(Value::List(checks)) => checks,
        Some(other) => return Err(BadRequest(format!("interrupt_at: {other:?}"))),
    };
    let checks: Vec<u32> = checks
        .iter()
        .filter_map(|check| match check {
            Value::Int(n) => n.parse().ok(),
            _ => None,
        })
        .collect();
    Ok(Interrupts::at_checks(&checks))
}

fn contract(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    if name == "refuse_dropped_release" {
        let release = text(args.required(1, "release")?)?;
        return Ok(match workflow_contract::refuse_dropped_release(release) {
            Ok(()) => Outcome::Value(Value::None),
            Err(error) => error.into(),
        });
    }
    let root = Path::new(text(args.required(1, "root")?)?);
    let timeout = option(args, "timeout").map(seconds).transpose()?;
    let timeout = timeout.unwrap_or(Timeout::Int(60));
    let mut context = match option(args, "context") {
        Some(Value::Dict(items)) => Context::from(items.clone()),
        _ => Context::new(vec![("query", Value::Str("the query".into()))]),
    };
    let interrupts = interrupts(args)?;
    let argv = |value: &Value| -> Result<Vec<OsString>, BadRequest> {
        Ok(list(value)?.into_iter().map(OsString::from).collect())
    };
    let done = match name {
        "run_in_private_copy" => {
            let sources: Vec<(String, Vec<u8>)> = entries(args.required(2, "sources")?)?
                .into_iter()
                .map(|(key, body)| (key, body.into_bytes()))
                .collect();
            workflow_contract::run_in_private_copy(
                root,
                &sources,
                text(args.required(3, "script")?)?,
                &argv(args.required(4, "args")?)?,
                timeout,
                &mut context,
                PrivateRun {
                    real_index: flag(args, "real_index"),
                    executable_handoff: flag(args, "executable_handoff"),
                },
                &interrupts,
            )
        }
        "run_in_place" => workflow_contract::run_in_place(
            root,
            &argv(args.required(2, "argv")?)?,
            timeout,
            &mut context,
            InPlace {
                ownership_tag: text_option(args, "ownership_tag")?,
                executable_path: text_option(args, "executable_path")?.map(Path::new),
                module_dir: text_option(args, "module_dir")?.map(Path::new),
            },
            &interrupts,
        ),
        other => return Err(BadRequest(format!("unknown function {other:?}"))),
    };
    Ok(match done {
        Ok(Completed {
            returncode,
            stdout,
            stderr,
        }) => {
            let shown = |bytes: &[u8]| Value::Str(String::from_utf8_lossy(bytes).into_owned());
            Outcome::Value(dict(vec![
                ("returncode", Value::int(returncode)),
                ("stdout", shown(&stdout)),
                ("stderr", shown(&stderr)),
                ("context", Value::Dict(context.into_items())),
            ]))
        }
        Err(error) => error.into(),
    })
}
