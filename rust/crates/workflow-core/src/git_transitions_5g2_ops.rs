//! The parity shim's ops for step 5g, part 2 (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5g2`], taking the JSON arguments of the Python wrappers `g5g2_*` in
//! `rust/parity/adapters/parity_wrappers.py` and returning the frame they would print.
//!
//! Every op runs the case's `setup` steps (those of 5b), then answers the 5f frame (`{"result"}`
//! or `{"raised"}` plus the exception's `evidence` and `errors`); `adopt_gate_policy` adds the
//! index and `HEAD` afterwards. Temp names come from a `FixedRootTemp`; the journal's owner token
//! from a `SequenceIds` (the wrapper draws `secrets.token_hex` from the same counter). With
//! `PARITY_KEY_ORDER` set the result and the evidence are their `json.dumps(indent=2)` text.

use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{DEFAULT_STATE_PATH, PLAN_APPROVAL_JOURNAL_PATH};
use crate::gate_policy_history::{Gp, GpCache};
use crate::git::SystemGit;
use crate::git_transitions_5b_ops::{run_setup, KW};
use crate::git_transitions_5c_claims::lifecycle_lock;
use crate::git_transitions_5f_ops::g5f_frame;
use crate::git_transitions_5g2 as g;
use crate::ids::SequenceIds;
use crate::parity_ops::{bad, Args, BadRequest, Frame};
use crate::temp::FixedRootTemp;

fn list<'a>(v: Option<&'a Value>, name: &str) -> Result<&'a [Value], BadRequest> {
    match v {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(_) => bad(format!("{name} must be a list")),
    }
}

fn opt_text<'a>(m: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, BadRequest> {
    match m.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => bad(format!("{name} must be a string or null")),
    }
}

fn opt_value<'a>(m: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    m.get(name).filter(|v| !v.is_null())
}

fn need<'a>(m: &'a Map<String, Value>, name: &str) -> Result<&'a Value, BadRequest> {
    m.get(name)
        .ok_or_else(|| BadRequest(format!("missing keyword {name}")))
}

/// Runs one 5g-part-2 op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let a = Args { op, args, kwargs };
    let cache = GpCache::new();
    let cx = Gp::new(&git, &cache);
    let tmp = FixedRootTemp::new(".");
    let null = Value::Null;
    let fr = match name {
        "verify_plan_approval_commit" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let state_path = match a.opt(KW, "state_path") {
                None | Some(Value::Null) => DEFAULT_STATE_PATH,
                Some(_) => a.string(KW, "state_path")?,
            };
            let out = g::verify_plan_approval_commit(
                cx,
                Path::new(r),
                a.raw(1, "journal")?,
                a.string(2, "commit")?,
                state_path,
            );
            g5f_frame(&git, r, out, false, None)
        }
        "open_plan_approval_journal" => {
            let r = a.string(0, "repo_root")?;
            let Value::Object(kw) = a.raw(1, "kwargs")? else {
                return bad("kwargs must be an object");
            };
            run_setup(&git, &a, r)?;
            let path = opt_text(kw, "path")?.unwrap_or(PLAN_APPROVAL_JOURNAL_PATH);
            let work_item_id = match need(kw, "work_item_id")? {
                Value::String(s) => s.as_str(),
                _ => return bad("work_item_id must be a string"),
            };
            let approval_now = match need(kw, "approval_now")? {
                Value::String(s) => s.as_str(),
                _ => return bad("approval_now must be a string"),
            };
            let ja = g::JournalArgs {
                work_item_id,
                base_commit: need(kw, "base_commit")?,
                pre_state: need(kw, "pre_state")?,
                record: need(kw, "record")?,
                approval_now,
                expected_bundle_id: need(kw, "expected_bundle_id")?,
                expected_review_content_id: need(kw, "expected_review_content_id")?,
                applicable_paths: list(Some(need(kw, "applicable_paths")?), "applicable_paths")?,
                fifth_member_applies: need(kw, "fifth_member_applies")?,
                fifth_member_sha256: need(kw, "fifth_member_sha256")?,
                user_confirmation: need(kw, "user_confirmation")?,
                quiescence_authorization: need(kw, "quiescence_authorization")?,
                path: Path::new(path),
                pre_registry: opt_value(kw, "pre_registry"),
                pre_plan_text: opt_text(kw, "pre_plan_text")?,
                post_registry: opt_value(kw, "post_registry"),
                post_plan_text: opt_text(kw, "post_plan_text")?,
                removal_paths: list(kw.get("removal_paths"), "removal_paths")?,
            };
            let ids = SequenceIds::new();
            let out = g::open_plan_approval_journal(&git, &ids, &tmp, Path::new(r), &ja);
            g5f_frame(&git, r, out, false, None)
        }
        "route_work_item" => {
            let root = match a.opt(KW, "repo_root") {
                None | Some(Value::Null) => None,
                Some(_) => Some(a.string(KW, "repo_root")?),
            };
            let Value::Object(kw) = a.raw(2, "kwargs")? else {
                return bad("kwargs must be an object");
            };
            run_setup(&git, &a, root.unwrap_or("."))?;
            let ra = g::RouteArgs {
                work_item_id: need(kw, "work_item_id")?,
                work_item_type: need(kw, "work_item_type")?,
                work_item_kind: need(kw, "work_item_kind")?,
                plan_path: need(kw, "plan_path")?,
                registry_path: need(kw, "registry_path")?,
                plan_revision: need(kw, "plan_revision")?,
                now: need(kw, "now")?,
                mapping_path: kw.get("mapping_path").unwrap_or(&null),
                base_commit: kw.get("base_commit").unwrap_or(&null),
            };
            let out = g::route_work_item(
                &git,
                a.raw(0, "state")?,
                a.raw(1, "config")?,
                &ra,
                root.map(Path::new),
            );
            g5f_frame(&git, root.unwrap_or("."), out, false, None)
        }
        "request_plan_amendment" => {
            let r = a.string(0, "repo_root")?;
            let wid = a.string(2, "work_item_id")?;
            run_setup(&git, &a, r)?;
            let locked = a.opt(KW, "locked").and_then(Value::as_bool) != Some(false);
            let (state, reason, now) =
                (a.raw(1, "state")?, a.raw(3, "reason")?, a.string(4, "now")?);
            let call = || g::request_plan_amendment(&git, state, wid, reason, Path::new(r), now);
            let out = if locked {
                lifecycle_lock(&git, Path::new(r), wid, call)
            } else {
                call()
            };
            g5f_frame(&git, r, out, false, None)
        }
        "request_plan_amendment_transaction" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = g::request_plan_amendment_transaction(
                &git,
                &tmp,
                Path::new(r),
                a.string(1, "work_item_id")?,
                a.raw(2, "reason")?,
                a.string(3, "now")?,
            );
            let wid = a.string(1, "work_item_id")?;
            let path = crate::git_transitions_5b::amendment_witness_path(&git, Path::new(r), wid)
                .map_err(|e| BadRequest(e.message()))?;
            // `path.read_text() if path.exists() else None`; a failed read raises out of the frame
            let witness = if crate::pyfmt::os::py_exists(&path) {
                match crate::pyfmt::os::read_text(&path) {
                    Ok(text) => Value::String(text),
                    Err(crate::pyfmt::os::ReadTextFail::Decode(e)) => {
                        return Ok(Some(Frame::Exception(format!("UnicodeDecodeError: {e}"))))
                    }
                    Err(crate::pyfmt::os::ReadTextFail::Os(fail)) => {
                        let w = fail.exception(&path);
                        return Ok(Some(Frame::Exception(format!(
                            "{}: {}",
                            w.class(),
                            w.message()
                        ))));
                    }
                }
            } else {
                Value::Null
            };
            let mut extra = Map::new();
            extra.insert("witness".into(), witness);
            g5f_frame(&git, r, out, false, Some(extra))
        }
        "resume_implementation" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = g::resume_implementation(
                &git,
                &tmp,
                Path::new(r),
                a.string(1, "work_item_id")?,
                a.string(2, "now")?,
                a.raw(3, "user_confirmation")?,
            );
            g5f_frame(&git, r, out, false, None)
        }
        "adopt_gate_policy" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let out = g::adopt_gate_policy(
                cx,
                &tmp,
                Path::new(r),
                a.raw(1, "confirmation")?,
                a.raw(2, "now")?,
            );
            g5f_frame(&git, r, out.map(Value::String), true, None)
        }
        _ => return crate::git_transitions_5h_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(fr))
}
