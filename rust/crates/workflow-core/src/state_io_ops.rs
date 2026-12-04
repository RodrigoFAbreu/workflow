//! The parity shim's file-IO op (port slice 3d): `stateio.script`, the Rust twin
//! of `rust/parity/cases/_sio/runner.py`. One request runs a list of actions in
//! one process and answers the list of their results; an action that fails
//! contributes `{"error": "Class: message"}` and the script goes on.
//!
//! Determinism seams (D-005), done the same way as the Python runner: lease ids
//! are the counter 1, 2, ... as 32 hex digits ([`SequenceIds`]) and temporary
//! names are the counter 00000001, 00000002, ... ([`FixedRootTemp`]).

use std::path::Path;

use serde_json::{Map, Value};

use crate::claims_io as cl;
use crate::constants::{PLAN_APPROVAL_GUARD_PATH, STATE_LOCK_PATH};
use crate::errors::WorkflowError;
use crate::ids::SequenceIds;
use crate::parity_ops::{BadRequest, Frame};
use crate::plan_guard as pg;
use crate::state_io as sio;
use crate::temp::FixedRootTemp;

type Action<'a> = &'a Map<String, Value>;

fn str_arg<'a>(a: Action<'a>, key: &str) -> Result<&'a str, BadRequest> {
    a.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| BadRequest(format!("stateio.script: action needs a string {key:?}")))
}

fn opt_str<'a>(a: Action<'a>, key: &str) -> Option<&'a str> {
    a.get(key).and_then(Value::as_str)
}

fn raw<'a>(a: Action<'a>, key: &str) -> Result<&'a Value, BadRequest> {
    a.get(key)
        .ok_or_else(|| BadRequest(format!("stateio.script: action needs {key:?}")))
}

fn flag(a: Action<'_>, key: &str) -> bool {
    a.get(key).is_some_and(crate::pyfmt::py_truthy)
}

fn held() -> Value {
    Value::Array(
        sio::held_primitives()
            .into_iter()
            .map(|(p, id)| Value::Array(vec![p.into(), id.into()]))
            .collect(),
    )
}

fn mode_text(path: &Path) -> Result<String, WorkflowError> {
    use std::os::unix::fs::PermissionsExt;
    let m = std::fs::metadata(path).map_err(|e| crate::pyfmt::os::oserror(&e, Some(path), None))?;
    Ok(format!("0o{:o}", m.permissions().mode() & 0o777))
}

fn update(target: &mut Value, with: &Value) -> Result<(), WorkflowError> {
    match (target, with) {
        (Value::Object(t), Value::Object(w)) => {
            for (k, v) in w {
                t.insert(k.clone(), v.clone());
            }
            Ok(())
        }
        (other, _) => Err(WorkflowError::builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'update'",
                crate::pyfmt::py_type_name(other)
            ),
        )),
    }
}

fn corrupt(msg: &str) -> WorkflowError {
    WorkflowError::new("CorruptJsonError", msg)
}

/// What the action returns: its result, or the exception text; `Err(BadRequest)` for a malformed request.
fn run_action(
    root: &Path,
    a: Action<'_>,
    results: &[Value],
    ids: &SequenceIds,
    temp: &FixedRootTemp,
) -> Result<Result<Value, WorkflowError>, BadRequest> {
    let path_of = |key: &str| -> Result<&Path, BadRequest> { Ok(Path::new(str_arg(a, key)?)) };
    let opt_path = |key: &str| opt_str(a, key).map(Path::new);
    let default_guard = Path::new(PLAN_APPROVAL_GUARD_PATH);
    let r: Result<Value, WorkflowError> = match str_arg(a, "do")? {
        "state_lock" => {
            let lock_path = opt_path("lock_path").unwrap_or(Path::new(STATE_LOCK_PATH));
            let nested = flag(a, "nested");
            let mut out = Map::new();
            let res = sio::state_lock(root, lock_path, || {
                out.insert("held".into(), held());
                out.insert(
                    "mode".into(),
                    mode_text(&crate::pyfmt::os::py_join(root, lock_path))?.into(),
                );
                if nested {
                    if let Err(e) = sio::state_lock(root, lock_path, || Ok(())) {
                        out.insert("nested".into(), e.frame_text().into());
                    }
                }
                Ok(())
            });
            res.map(|()| {
                out.insert("after".into(), held());
                Value::Object(out)
            })
        }
        "publish_state_file" => {
            sio::publish_state_file(path_of("path")?, raw(a, "state")?, temp).map(|()| Value::Null)
        }
        "state_transaction" => {
            let spec = raw(a, "spec")?;
            let kind = spec.get("mutate").and_then(Value::as_str).unwrap_or("");
            let value = spec.get("value").cloned().unwrap_or(Value::Null);
            let fail_before = spec.get("before_publish").and_then(Value::as_str) == Some("raise");
            let on_failure = spec
                .get("on_failure")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let marker = crate::pyfmt::os::py_join(root, Path::new("on_failure.marker"));
            let mut opts = sio::TxOptions::default();
            if let Some(p) = opt_path("path") {
                opts.path = p;
            }
            if fail_before {
                opts.before_publish = Some(Box::new(|_| Err(corrupt("before_publish refused"))));
            }
            if let Some(mode) = on_failure {
                opts.on_failure = Some(Box::new(move || {
                    let _ = std::fs::write(&marker, "ran");
                    if mode == "raise" {
                        Err(corrupt("on_failure failed"))
                    } else {
                        Ok(())
                    }
                }));
            }
            let kind = kind.to_owned();
            sio::state_transaction(
                root,
                move |state| match kind.as_str() {
                    "set" => {
                        let mut new = state.clone();
                        update(&mut new, &value)?;
                        Ok(new)
                    }
                    "inplace" => {
                        update(state, &value)?;
                        Ok(state.clone())
                    }
                    "replace" => Ok(value),
                    _ => Err(corrupt("mutator refused")),
                },
                opts,
                temp,
            )
        }
        "guard_probe" => pg::guard_held_by_another_process(
            path_of("guard_file")?,
            str_arg(a, "lease_id")?,
            opt_str(a, "unavailable"),
        )
        .map(Value::Bool),
        "acquire" => {
            let mut args = pg::AcquireArgs::new(
                str_arg(a, "holder_owner_token")?,
                str_arg(a, "step")?,
                str_arg(a, "now")?,
            );
            if let Some(r) = opt_str(a, "role") {
                args.role = r;
            }
            args.authorized_lease_id = opt_str(a, "authorized_lease_id");
            if let Some(p) = opt_path("guard_path") {
                args.guard_path = p;
            }
            if let Some(p) = opt_path("journal_path") {
                args.journal_path = p;
            }
            pg::acquire_plan_approval_guard(root, &args, ids, temp)
        }
        "release" => {
            let lease = match raw(a, "lease")? {
                Value::Number(n) => results
                    .get(n.to_string().parse::<usize>().unwrap_or(usize::MAX))
                    .cloned()
                    .ok_or_else(|| BadRequest("stateio.script: lease index out of range".into()))?,
                v => v.clone(),
            };
            pg::release_plan_approval_guard(root, &lease, opt_path("path").unwrap_or(default_guard))
                .map(|()| Value::Null)
        }
        "publish_guard" => pg::publish_plan_approval_guard(
            root,
            raw(a, "body")?,
            opt_path("path").unwrap_or(default_guard),
            temp,
        )
        .map(|()| Value::Null),
        "advance_progress" => pg::advance_plan_approval_owner_progress(
            root,
            str_arg(a, "owner_token")?,
            str_arg(a, "step")?,
            str_arg(a, "now")?,
            temp,
        ),
        "guarded" => {
            let fail = flag(a, "fail");
            let mut window = pg::GuardedWindow::new(
                str_arg(a, "owner_token")?,
                str_arg(a, "step")?,
                str_arg(a, "now")?,
            );
            if let Some(p) = opt_path("journal_path") {
                window.journal_path = p;
            }
            if let Some(p) = opt_path("guard_path") {
                window.guard_path = p;
            }
            pg::plan_approval_guarded_mutation(root, &window, ids, temp, |lease| {
                if fail {
                    Err(corrupt("body failed"))
                } else {
                    Ok(lease.clone())
                }
            })
        }
        "replace_journal" => pg::replace_plan_approval_journal(
            root,
            raw(a, "journal")?,
            opt_path("path").unwrap_or(Path::new(crate::constants::PLAN_APPROVAL_JOURNAL_PATH)),
            temp,
        )
        .map(|()| Value::Null),
        "identity_lock" => {
            let lock_path = opt_path("lock_path")
                .unwrap_or(Path::new(crate::constants::WORKTREE_IDENTITY_LOCK_PATH));
            let mut out = Map::new();
            cl::identity_document_lock(root, lock_path, || {
                out.insert("held".into(), held());
                Ok(())
            })
            .map(|()| {
                out.insert("after".into(), held());
                Value::Object(out)
            })
        }
        "publish_identity" => {
            cl::publish_worktree_identity(path_of("path")?, raw(a, "document")?, temp)
                .map(|()| Value::Null)
        }
        "identity_observation" => cl::local_identity_observation(
            root,
            opt_path("path").unwrap_or(Path::new(crate::constants::WORKTREE_IDENTITY_PATH)),
        ),
        "read_claim_bytes" => cl::read_claim_bytes(path_of("path")?).map(|r| match r {
            None => Value::Null,
            Some(b) => {
                let mut m = Map::new();
                m.insert("len".into(), Value::from(b.len()));
                m.insert(
                    "text".into(),
                    String::from_utf8_lossy(&b).into_owned().into(),
                );
                Value::Object(m)
            }
        }),
        "describe_unreadable" => {
            Ok(cl::describe_unreadable_record(path_of("path")?).unwrap_or(Value::Null))
        }
        "guard_observation" => cl::guard_observation_id(path_of("path")?).map(Value::String),
        "stage_claim" => cl::stage_claim_payload(
            path_of("path")?,
            raw(a, "record")?,
            flag(a, "allow"),
            false,
            temp,
        )
        .map(|(tmp, _)| read_and_remove(&tmp)),
        "claim_replacing" => {
            cl::publish_claim_replacing(path_of("path")?, raw(a, "record")?, flag(a, "allow"), temp)
                .map(|()| Value::Null)
        }
        "claim_exclusive" => cl::publish_claim_exclusive(
            path_of("path")?,
            raw(a, "record")?,
            opt_str(a, "lock_lease_id"),
            temp,
        )
        .map(|()| Value::Null),
        "stage_gap" => {
            cl::stage_identity_gap_authorization_payload(path_of("path")?, raw(a, "record")?, temp)
                .map(|tmp| read_and_remove(&tmp))
        }
        "gap_exclusive" => cl::publish_identity_gap_authorization_exclusive(
            path_of("path")?,
            raw(a, "record")?,
            temp,
        )
        .map(|()| Value::Null),
        "gap_read" => {
            cl::read_identity_gap_authorization(path_of("path")?).map(|r| r.unwrap_or(Value::Null))
        }
        "remove_worktree" => {
            cl::remove_pinned_worktree(root, path_of("scratch")?);
            Ok(Value::Null)
        }
        "write_feedback" => {
            cl::write_review_feedback_atomically(path_of("path")?, str_arg(a, "text")?, temp)
                .map(|()| Value::Null)
        }
        "gate_evidence" => {
            let fail = flag(a, "fail");
            let new_state = raw(a, "new_state")?.clone();
            let result = raw(a, "result")?.as_object().cloned().unwrap_or_default();
            cl::record_gate_evidence(
                root,
                move |_| {
                    if fail {
                        Err(corrupt("writer refused"))
                    } else {
                        Ok((new_state, result))
                    }
                },
                temp,
            )
            .map(Value::Object)
        }
        "held" => Ok(held()),
        "write_file" => {
            let p = path_of("path")?;
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(p, str_arg(a, "text")?);
            Ok(Value::Null)
        }
        "symlink" => {
            let p = path_of("path")?;
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::os::unix::fs::symlink(str_arg(a, "target")?, p);
            Ok(Value::Null)
        }
        "mode" => mode_text(path_of("path")?).map(Value::String),
        other => {
            return Err(BadRequest(format!(
                "stateio.script: unknown action {other:?}"
            )))
        }
    };
    Ok(r)
}

fn read_and_remove(tmp: &Path) -> Value {
    let text = std::fs::read_to_string(tmp).unwrap_or_default();
    let _ = std::fs::remove_file(tmp);
    Value::String(text)
}

/// One op of the shim. `Ok(None)` is an unknown op.
pub fn dispatch(
    op: &str,
    args: &[Value],
    _kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    if op != "stateio.script" {
        return Ok(None);
    }
    let root = args
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| BadRequest("stateio.script: args[0] must be the repo root".into()))?;
    let actions = args
        .get(1)
        .and_then(Value::as_array)
        .ok_or_else(|| BadRequest("stateio.script: args[1] must be the action list".into()))?;
    let ids = SequenceIds::new();
    let temp = FixedRootTemp::new(".");
    let mut results: Vec<Value> = Vec::new();
    for action in actions {
        let a = action
            .as_object()
            .ok_or_else(|| BadRequest("stateio.script: an action must be an object".into()))?;
        let value = match run_action(Path::new(root), a, &results, &ids, &temp)? {
            Ok(v) => v,
            Err(e) => {
                let mut m = Map::new();
                m.insert("error".into(), e.frame_text().into());
                Value::Object(m)
            }
        };
        results.push(value);
    }
    Ok(Some(Frame::Json(Value::Array(results))))
}
