//! The parity-harness operations of slice 5k (the checkpoint transitions of `workflow_state.py`):
//! the `pure_state.<function>` ops of `workflow-core-parity-shim`, dispatched from
//! `pure_state_ops8`; any other name is handed on to `pure_state_ops11`. Arguments and frames
//! follow the earlier slices; the Python wrappers are the `ps9_*` functions of
//! `rust/parity/adapters/parity_wrappers.py`.
//!
//! A returned state is answered as `json.dumps(state, indent=2)`, so a case sees the key order
//! Python built. `complete_checkpoint` runs in a private temp root (`_g5c_in_fixed_tmp`, answering
//! `{result|raised, tmp}`), because its `WFR-69` pre-flight starts evidence tests there.
//! `enter_self_reviewing_implementation` answers `{same, state}` (`same`: the input itself came
//! back), or `{raised, outstanding_checkpoint_id}` for `IncompleteCheckpointsForSelfReviewError`.
//! `_primitive_held` runs a script of steps against the process's held-set: `{"note": [p, id]}`
//! (`_note_primitive_acquired`), `{"drop": [p, id]}` (`_note_primitive_released`),
//! `{"with": [p, id], "body": [...]}` (`with _primitive_held(p, id):`), `{"raise": text}` (a
//! `RuntimeError`) and `{"snap": true}` (records `held_primitives()`); it answers `{log, raised,
//! after}`.

use std::borrow::Cow;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::errors::Attr;
use crate::fingerprint_ops::Frame;
use crate::git::SystemGit;
use crate::parity_ops::Frame as GitFrame;
use crate::pure_state::checkpoint_transitions as ct;
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pure_state_ops4::{error_frame, error_outcome};
use crate::pyfmt::dumps::dumps_indent2;
use crate::state_io::{held_primitives, note_primitive_acquired, note_primitive_released};
use crate::wferr::Error;

fn held() -> Value {
    Value::Array(
        held_primitives()
            .into_iter()
            .map(|(p, id)| json!([p, id]))
            .collect(),
    )
}

/// `[primitive, identity]`, both `str`.
fn pair(v: &Value) -> Result<(&str, &str), BadArgs> {
    match v.as_array().map(Vec::as_slice) {
        Some([Value::String(p), Value::String(id)]) => Ok((p, id)),
        _ => Err("a primitive step is [primitive, identity], two strings".to_owned()),
    }
}

/// Runs `steps`; `Ok(Err(text))` is the `RuntimeError` a `raise` step left propagating.
fn run_steps(steps: &Value, log: &mut Vec<Value>) -> Result<Result<(), String>, BadArgs> {
    let steps = steps.as_array().ok_or("steps must be a list")?;
    for step in steps {
        let step = step.as_object().ok_or("a step is an object")?;
        if let Some(p) = step.get("note") {
            let (p, id) = pair(p)?;
            note_primitive_acquired(p, id);
        } else if let Some(p) = step.get("drop") {
            let (p, id) = pair(p)?;
            note_primitive_released(p, id);
        } else if let Some(p) = step.get("with") {
            let (p, id) = pair(p)?;
            let _held = crate::state_io::PrimitiveHeld::new(p, id);
            let body = step.get("body").cloned().unwrap_or(json!([]));
            if let Err(raised) = run_steps(&body, log)? {
                return Ok(Err(raised));
            }
        } else if let Some(text) = step.get("raise") {
            let text = text.as_str().ok_or("raise takes a string")?;
            return Ok(Err(text.to_owned()));
        } else if step.contains_key("snap") {
            log.push(held());
        } else {
            return Err("unknown step".to_owned());
        }
    }
    Ok(Ok(()))
}

fn dumped(state: &Value) -> Result<Value, Error> {
    Ok(Value::String(dumps_indent2(state)?))
}

/// Run the op `pure_state.<name>` of this slice, or hand it on to `pure_state_ops10`.
pub(crate) fn call(name: &str, c: &Call) -> Result<Option<Frame>, BadArgs> {
    let (a0, a1, a2, a3, a4) = (Some(0), Some(1), Some(2), Some(3), Some(4));
    let frame = match name {
        "_primitive_held" => {
            let mut log = Vec::new();
            let raised = run_steps(c.value(a0, "steps")?, &mut log)?.err();
            json_frame(&json!({"log": log, "raised": raised, "after": held()}))
        }
        "transition_checkpoint_in_progress" => error_outcome(
            ct::transition_checkpoint_in_progress(
                c.value(a0, "state")?,
                c.string(a1, "work_item_id")?,
                c.string(a2, "checkpoint_id")?,
                c.string(a3, "start_commit")?,
                c.string(a4, "now")?,
            )
            .and_then(|s| dumped(&s)),
            |v| str_frame(v.as_str().expect("dumped is a str")),
        ),
        "complete_checkpoint" => {
            let state = c.value(a0, "state")?;
            let work_item_id = c.string(a1, "work_item_id")?;
            let checkpoint_id = c.string(a2, "checkpoint_id")?;
            let registry = c.value(a3, "registry")?;
            let now = c.string(a4, "now")?;
            let root = match c.get(None, "repo_root") {
                None => ".",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => return Err("argument repo_root must be a string".to_owned()),
            };
            let git = SystemGit::default();
            let python = SystemGit::with_program(crate::git_transitions::system_python_program());
            let framed = crate::git_transitions_5c_ops::in_fixed_tmp(|temp| {
                let pre_flight = ct::SystemPreFlight {
                    git: &git,
                    python: &python,
                    temp,
                };
                ct::complete_checkpoint(
                    state,
                    work_item_id,
                    checkpoint_id,
                    registry,
                    now,
                    Path::new(root),
                    &pre_flight,
                )
                .and_then(|s| dumped(&s))
            })
            .map_err(|e| e.0)?;
            match framed {
                GitFrame::Json(v) => json_frame(&v),
                other => return Err(format!("unexpected frame {other:?}")),
            }
        }
        "enter_self_reviewing_implementation" => {
            let state = c.value(a0, "state")?;
            match ct::enter_self_reviewing_implementation(
                state,
                c.string(a1, "work_item_id")?,
                c.value(a2, "registry")?,
                c.string(a3, "now")?,
            ) {
                Ok(out) => {
                    let same = matches!(out, Cow::Borrowed(_));
                    match dumped(&out) {
                        Ok(text) => json_frame(&json!({"same": same, "state": text})),
                        Err(e) => error_frame(&e),
                    }
                }
                Err(Error::Workflow(w))
                    if w.class() == "IncompleteCheckpointsForSelfReviewError" =>
                {
                    let id = match w.attr("outstanding_checkpoint_id") {
                        Some(Attr::Json(v)) => v.clone(),
                        _ => Value::Null,
                    };
                    let mut m = Map::new();
                    m.insert(
                        "raised".into(),
                        Value::String(format!("{}: {}", w.class(), w.message())),
                    );
                    m.insert("outstanding_checkpoint_id".into(), id);
                    json_frame(&Value::Object(m))
                }
                Err(e) => error_frame(&e),
            }
        }
        // `name` is as the dispatcher got it (ops8 passes it on unstripped)
        _ => return crate::pure_state_ops10::call(name, c),
    };
    Ok(Some(frame))
}
