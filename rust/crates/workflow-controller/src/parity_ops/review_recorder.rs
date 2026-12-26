//! Calls to the local review recorder.

use std::path::Path;

use workflow_core::pyfmt::py_repr_str;

use super::contract::{dict, entries, interrupts, option};
use super::gitops::seconds;
use super::{text, Args, BadRequest, Op, Outcome};
use crate::protocol::Digests;
use crate::review_recorder::{self, Options, RecorderResult, Stage};
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("review_recorder.call", recorder)];

fn recorder(args: &Args) -> Result<Outcome, BadRequest> {
    let name = text(args.required(0, "name")?)?;
    match name {
        "driver_source" => {
            return Ok(Outcome::Bytes(
                review_recorder::driver_source().into_bytes(),
            ))
        }
        "causes" => {
            let causes = review_recorder::CAUSES
                .iter()
                .map(|&cause| Value::Str(cause.to_owned()))
                .collect();
            return Ok(Outcome::Value(Value::List(causes)));
        }
        _ => {}
    }

    let root = Path::new(text(args.required(1, "root")?)?);
    let signals = interrupts(args)?;
    let options = Options {
        timeout: option(args, "timeout").map(seconds).transpose()?,
        interrupts: &signals,
    };
    let digests: Option<Digests> = option(args, "digests")
        .map(|value| Ok::<_, BadRequest>(entries(value)?.into_iter().collect()))
        .transpose()?;
    let result = match name {
        "check" | "record" => {
            let stage = match text(args.required(2, "stage")?)? {
                "plan" => Stage::Plan,
                "implementation" => Stage::Implementation,
                invalid => {
                    return Ok(Outcome::Exception {
                        class: "ValueError".to_owned(),
                        message: format!(
                            "stage must be one of ('plan', 'implementation'), not {}",
                            py_repr_str(invalid)
                        ),
                    });
                }
            };
            let wid = text(args.required(3, "work_item_id")?)?;
            if name == "check" {
                review_recorder::check(root, stage, wid, options)
            } else {
                let path = Path::new(text(args.required(4, "verdict_path")?)?);
                let state_identity = text(args.required(usize::MAX, "state_identity")?)?;
                let digests = digests
                    .as_ref()
                    .ok_or_else(|| BadRequest("missing digests".into()))?;
                review_recorder::record(root, stage, wid, path, state_identity, digests, options)
            }
        }
        "commit_pending" => {
            let wid = text(args.required(2, "work_item_id")?)?;
            review_recorder::commit_pending(root, wid, digests.as_ref(), options)
        }
        "carry_state" => {
            let wid = text(args.required(2, "work_item_id")?)?;
            let path = Path::new(text(args.required(3, "payload_path")?)?);
            review_recorder::carry_state(root, wid, path, digests.as_ref(), options)
        }
        _ => return Err(BadRequest(format!("unknown recorder function {name:?}"))),
    };
    Ok(result.map_or_else(Outcome::from, result_value))
}

fn result_value(result: RecorderResult) -> Outcome {
    Outcome::Value(dict(vec![
        ("ok", Value::Bool(result.ok)),
        ("cause", result.cause),
        ("workflow_class", result.workflow_class),
        ("message", result.message),
        ("values", Value::Dict(result.values)),
    ]))
}
