//! The parity shim's ops for step 5g (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5g`], taking the JSON arguments of the Python wrappers `g5g_*` in
//! `rust/parity/adapters/parity_wrappers.py` and returning the frame they would print.
//!
//! Every op runs the case's `setup` steps (those of 5b) first. The closure answers the 5f frame
//! (`{"result"}` or `{"raised"}`); the obligation functions answer 5c's `{result|raised, tmp}`
//! frame of a private temp root (the isolated verifier's scratch directories). The interpreter
//! of the isolated verifier is the first `python3` of `PATH`, as in 5c. The closure's warnings
//! go to stderr through [`StderrWarnings`] with the process's working directory, as the default
//! `showwarning` of the Python side. An exception with a `code` attribute is answered as the
//! result `{raised, code}`. With `PARITY_KEY_ORDER` set a result is its
//! `json.dumps(indent=2)` text.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::git::SystemGit;
use crate::git_transitions as t;
use crate::git_transitions_5b_ops::run_setup;
use crate::git_transitions_5c_ops::in_fixed_tmp;
use crate::git_transitions_5g::{self as g, ObligationSeams, ObligationVerdict};
use crate::linecache::StderrWarnings;
use crate::parity_ops::{Args, BadRequest, Frame};
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

fn key_order(v: Value) -> Value {
    if std::env::var_os("PARITY_KEY_ORDER").is_some() {
        Value::String(crate::pyfmt::dumps::dumps_indent2(&v).unwrap_or_default())
    } else {
        v
    }
}

fn verdicts(list: Vec<(Value, ObligationVerdict)>) -> Value {
    Value::Array(
        list.into_iter()
            .map(|(oid, v)| json!([oid, v.as_dict()]))
            .collect(),
    )
}

/// `_g5g_tmp`'s answer for an exception with a `code` attribute: the result `{raised, code}`.
fn coded(e: Error) -> Result<Value, Error> {
    let code = match &e {
        Error::Workflow(w) => match w.attr("code") {
            Some(crate::errors::Attr::Str(c)) => Some(c.clone()),
            _ => None,
        },
        _ => None,
    };
    match code {
        Some(code) => Ok(json!({
            "raised": format!("{}: {}", e.class_name(), e.message()),
            "code": code,
        })),
        None => Err(e),
    }
}

/// The 5f frame (`_g5f_frame` without observation).
fn plain_frame(result: Result<Value, Error>) -> Frame {
    let mut m = Map::new();
    match result {
        Ok(v) => {
            m.insert("result".into(), key_order(v));
        }
        Err(e) => {
            m.insert(
                "raised".into(),
                Value::String(format!("{}: {}", e.class_name(), e.message())),
            );
        }
    }
    Frame::Json(Value::Object(m))
}

/// Runs one 5g op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::git_transitions_5g2_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let python = SystemGit::with_program(t::system_python_program());
    let warn = StderrWarnings::for_process();
    let a = Args { op, args, kwargs };
    let in_tmp = |r: &str,
                  call: &dyn Fn(ObligationSeams<'_>) -> Result<Value, Error>|
     -> Result<Frame, BadRequest> {
        run_setup(&git, &a, r)?;
        in_fixed_tmp(|temp| {
            call(ObligationSeams {
                git: &git,
                python: &python,
                temp,
                warn: &warn,
            })
            .or_else(coded)
            .map(key_order)
        })
    };
    let fr = match name {
        "static_import_closure" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let temp = FixedRootTemp::new(".");
            let seams = ObligationSeams {
                git: &git,
                python: &python,
                temp: &temp,
                warn: &warn,
            };
            let out = g::static_import_closure(
                seams,
                Path::new(r),
                a.string(1, "commit")?,
                a.string(2, "entry_path")?,
                a.string(3, "source_root")?,
            )
            .map(|paths| json!(paths));
            plain_frame(out)
        }
        "resolve_one_obligation" => {
            let r = a.string(0, "repo_root")?;
            let (work_item, oid) = (a.raw(1, "work_item")?, a.raw(2, "obligation_id")?);
            let commit = a.string(3, "commit")?;
            in_tmp(r, &|s| {
                g::resolve_one_obligation(s, Path::new(r), work_item, oid, commit)
                    .map(|v| v.as_dict())
            })?
        }
        "resolve_completion_obligations" => {
            let r = a.string(0, "repo_root")?;
            let work_item = a.raw(1, "work_item")?;
            let expected = match a.opt(2, "expected_commit") {
                None | Some(Value::Null) => None,
                Some(_) => Some(a.string(2, "expected_commit")?),
            };
            in_tmp(r, &|s| {
                g::resolve_completion_obligations(s, Path::new(r), work_item, expected)
                    .map(verdicts)
            })?
        }
        "completion_obligations_satisfied" => {
            let r = a.string(0, "repo_root")?;
            let work_item = a.raw(1, "work_item")?;
            in_tmp(r, &|s| {
                g::completion_obligations_satisfied(s, Path::new(r), work_item)
                    .map(|(ok, ids)| json!([ok, ids]))
            })?
        }
        "work_item_completion_status" => {
            let r = a.string(0, "repo_root")?;
            let work_item = a.raw(1, "work_item")?;
            in_tmp(r, &|s| {
                g::work_item_completion_status(s, Path::new(r), work_item)
                    .map(|(ok, cp, ids)| json!([ok, cp, ids]))
            })?
        }
        "complete_work_item" => {
            let state = a.raw(0, "state")?;
            let (id, now) = (a.string(1, "work_item_id")?, a.string(2, "now")?);
            let r = match a.opt(3, "repo_root") {
                None => ".",
                Some(_) => a.string(3, "repo_root")?,
            };
            in_tmp(r, &|s| {
                g::complete_work_item(s, state, id, now, Path::new(r))
            })?
        }
        _ => return crate::git_transitions_5g2_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(fr))
}
