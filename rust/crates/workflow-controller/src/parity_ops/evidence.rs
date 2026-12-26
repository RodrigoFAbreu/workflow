//! The operation of `evidence`: `evidence.call`, whose first argument names the function.
//! `rust/parity/components/controller/adapters/evidence_wrappers.py` is the Python side.

use std::path::Path;

use workflow_core::errors::WorkflowError;

use super::contract::dict;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::evidence::{self, CheckpointStatuses, Trailers};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("evidence.call", call)];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn answer<T>(result: Result<T, WorkflowError>, shown: impl FnOnce(T) -> Value) -> Outcome {
    match result {
        Ok(found) => Outcome::Value(shown(found)),
        Err(error) => Outcome::Exception {
            class: error.class().to_owned(),
            message: error.message().to_owned(),
        },
    }
}

fn statuses(found: CheckpointStatuses) -> Value {
    let rows = found
        .into_iter()
        .map(|((item, checkpoint), status)| [item, checkpoint, status]);
    Value::List(
        rows.map(|row| Value::List(row.map(Value::Str).into()))
            .collect(),
    )
}

fn trailers(found: Trailers) -> Value {
    let items = found.into_iter();
    Value::Dict(items.map(|(k, v)| (k, Value::Str(v))).collect())
}

fn trailers_of(value: &Value) -> Result<Option<Trailers>, BadRequest> {
    match value {
        Value::None => Ok(None),
        Value::Dict(items) => items
            .iter()
            .map(|(key, value)| Ok((key.clone(), text(value)?.to_owned())))
            .collect::<Result<_, _>>()
            .map(Some),
        other => Err(BadRequest(format!("expected trailers, not {other:?}"))),
    }
}

fn call(args: &Args) -> Result<Outcome, BadRequest> {
    // The arguments after the function's name.
    let any = |index: usize| args.required(index + 1, "argument");
    let arg = |index: usize| text(any(index)?);
    let root = || arg(0).map(Path::new);
    let list = |items: Vec<String>| Value::List(items.into_iter().map(Value::Str).collect());
    Ok(match text(args.required(0, "name")?)? {
        "constants" => Outcome::Value(dict(vec![
            ("_STATE_REL_PATH", string(evidence::STATE_REL_PATH)),
            (
                "MILESTONE_IMPLEMENT_PHASES",
                list(
                    evidence::MILESTONE_IMPLEMENT_PHASES
                        .iter()
                        .map(|p| (*p).to_owned())
                        .collect(),
                ),
            ),
        ])),
        "_run_git" => {
            let Value::List(words) = any(1)? else {
                return Err(BadRequest("expected a list of arguments".to_owned()));
            };
            let words = words.iter().map(text).collect::<Result<Vec<_>, _>>()?;
            answer(evidence::run_git(root()?, &words, None), |done| {
                dict(vec![
                    ("returncode", Value::int(done.returncode.into())),
                    ("stdout", string(done.stdout)),
                    ("stderr", string(done.stderr)),
                ])
            })
        }
        "_committed_state" => answer(evidence::committed_state(root()?, arg(1)?), |found| {
            found.unwrap_or(Value::None)
        }),
        "committed_work_item" => answer(
            evidence::committed_work_item(root()?, arg(1)?, arg(2)?),
            |found| found.unwrap_or(Value::None),
        ),
        "committed_checkpoint_statuses" => answer(
            evidence::committed_checkpoint_statuses(root()?, arg(1)?),
            |found| found.map_or(Value::None, statuses),
        ),
        "commit_trailers" => answer(evidence::commit_trailers(root()?, arg(1)?), |found| {
            found.map_or(Value::None, trailers)
        }),
        "bundle_generation_record_role" => {
            let given = trailers_of(any(0)?)?;
            let role = evidence::bundle_generation_record_role(given.as_ref(), arg(1)?);
            Outcome::Value(role.map_or(Value::None, |role| string(role.name())))
        }
        "uncommitted_implementation_state" => answer(
            evidence::uncommitted_implementation_state(root()?, arg(1)?, arg(2)?, any(3)?),
            list,
        ),
        name => return Err(BadRequest(format!("no function {name}"))),
    })
}
