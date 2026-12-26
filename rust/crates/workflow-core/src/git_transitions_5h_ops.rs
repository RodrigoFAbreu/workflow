//! The parity shim's ops for step 5h (`git.<function>`): one op per function of
//! [`crate::git_transitions_5h`] and of the guard pieces of [`crate::plan_guard`] and
//! [`crate::state_io`] the step covers, taking the JSON arguments of the Python wrappers `g5h_*`
//! in `rust/parity/adapters/parity_wrappers.py` and returning the frame they would print.
//!
//! The guard and takeover ops run the case's `setup` steps (those of 5b and 5d), publish the
//! `publish` guard bodies (held by this process), then answer the 5f frame plus `held` (the
//! held primitives) and `ours` (the lease ids of this process's holder locks). Temp names come
//! from a `FixedRootTemp`, lease ids and the rotated token from a `SequenceIds` (the wrappers
//! draw `secrets.token_hex` from the same counter).

use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{DEFAULT_STATE_PATH, PLAN_APPROVAL_GUARD_PATH, PLAN_APPROVAL_JOURNAL_PATH};
use crate::git::{GitRunner, SystemGit};
use crate::git_transitions_5b_ops::{run_setup, subst, KW};
use crate::git_transitions_5f_ops::g5f_frame;
use crate::git_transitions_5h as h;
use crate::ids::{IdSource, SequenceIds};
use crate::parity_ops::{bad, Args, BadRequest, Frame};
use crate::plan_guard as pg;
use crate::state_io;
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

fn opt_path<'a>(a: &Args<'a>, name: &str) -> Result<Option<&'a str>, BadRequest> {
    a.optional_string(KW, name)
}

fn str_frame(r: Result<String, Error>) -> Frame {
    match r {
        Ok(s) => Frame::Str(s),
        Err(e) => Frame::Exception(format!("{}: {}", e.class_name(), e.message())),
    }
}

/// `{"held": [[primitive, identity], ...], "ours": sorted(_guard_holder_locks)}`.
fn state_extra() -> Map<String, Value> {
    let mut m = Map::new();
    let held = state_io::held_primitives()
        .into_iter()
        .map(|(p, i)| Value::Array(vec![Value::String(p), Value::String(i)]))
        .collect();
    m.insert("held".into(), Value::Array(held));
    let ours = state_io::guard_lock_ids()
        .into_iter()
        .map(Value::String)
        .collect();
    m.insert("ours".into(), Value::Array(ours));
    m
}

/// Publishes the `publish` bodies (`_publish_plan_approval_guard` at the default guard path).
fn publish(
    git: &dyn GitRunner,
    a: &Args<'_>,
    root: &str,
    temp: &FixedRootTemp,
) -> Result<Result<(), Error>, BadRequest> {
    let bodies = match a.opt(KW, "publish") {
        None | Some(Value::Null) => return Ok(Ok(())),
        Some(Value::Array(b)) => b,
        Some(_) => return bad(format!("{}: publish must be a list", a.op)),
    };
    for body in bodies {
        let body = subst(git, body, root)?;
        if let Err(e) = pg::publish_plan_approval_guard(
            Path::new(root),
            &body,
            Path::new(PLAN_APPROVAL_GUARD_PATH),
            temp,
        ) {
            return Ok(Err(e.into()));
        }
    }
    Ok(Ok(()))
}

/// The 5h frame: `setup`, `publish`, the call, then the 5f frame plus `held` and `ours`.
fn guard_frame<T>(
    git: &dyn GitRunner,
    a: &Args<'_>,
    root: &str,
    temp: &FixedRootTemp,
    call: impl FnOnce() -> Result<T, Error>,
    to_value: impl FnOnce(T) -> Value,
) -> Result<Frame, BadRequest> {
    run_setup(git, a, root)?;
    let out = match publish(git, a, root, temp)? {
        Ok(()) => call().map(to_value),
        Err(e) => Err(e),
    };
    Ok(g5f_frame(git, root, out, false, Some(state_extra())))
}

/// `"@evidence"` (gathered, then edited by `evidence_set` / `evidence_del`), a literal value, or
/// `None`.
fn resolve_evidence(
    git: &dyn GitRunner,
    a: &Args<'_>,
    root: &str,
    journal_path: &Path,
    guard_path: &Path,
) -> Result<Result<Option<Value>, Error>, BadRequest> {
    let mut value = match a.opt(KW, "evidence") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "@evidence" => {
            match h::plan_approval_takeover_evidence(git, Path::new(root), journal_path, guard_path)
            {
                Ok(v) => Some(v),
                Err(e) => return Ok(Err(e)),
            }
        }
        Some(v) => Some(subst(git, v, root)?),
    };
    if let Some(v) = value.as_mut() {
        if let Some(Value::Object(set)) = a.opt(KW, "evidence_set") {
            let Value::Object(m) = v else {
                return bad(format!("{}: evidence_set needs a dict evidence", a.op));
            };
            for (k, item) in set {
                m.insert(k.clone(), subst(git, item, root)?);
            }
        }
        if let Some(Value::Array(del)) = a.opt(KW, "evidence_del") {
            let Value::Object(m) = v else {
                return bad(format!("{}: evidence_del needs a dict evidence", a.op));
            };
            for k in del.iter().filter_map(Value::as_str) {
                m.shift_remove(k);
            }
        }
    }
    Ok(Ok(value))
}

/// Runs one 5h op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::git_transitions_5g3_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let a = Args { op, args, kwargs };
    let tmp = FixedRootTemp::new(".");
    let fr = match name {
        "plan_approval_guard_path" => {
            let path = opt_path(&a, "path")?.unwrap_or(PLAN_APPROVAL_GUARD_PATH);
            Frame::Str(crate::pyfmt::os::path_text(&pg::plan_approval_guard_path(
                Path::new(a.string(0, "repo_root")?),
                Path::new(path),
            )))
        }
        "release_plan_approval_guard_locked" => {
            let r = a.string(0, "repo_root")?;
            let path = opt_path(&a, "path")?.unwrap_or(PLAN_APPROVAL_GUARD_PATH);
            let lease = a.raw(1, "lease_id")?;
            guard_frame(
                &git,
                &a,
                r,
                &tmp,
                || {
                    pg::release_locked(Path::new(r), Some(lease), Path::new(path))
                        .map_err(Error::from)
                },
                |()| Value::Null,
            )?
        }
        "forget_inherited_guard_locks" => {
            let r = a.string(0, "repo_root")?;
            let forget = a.opt(KW, "forget").and_then(Value::as_bool) != Some(false);
            let probe = a.optional_string(KW, "probe")?.unwrap_or("other-lease");
            guard_frame(
                &git,
                &a,
                r,
                &tmp,
                || {
                    if forget {
                        state_io::forget_inherited_guard_locks();
                    }
                    let guard = pg::plan_approval_guard_path(
                        Path::new(r),
                        Path::new(PLAN_APPROVAL_GUARD_PATH),
                    );
                    pg::guard_held_by_another_process(
                        &guard,
                        probe,
                        Some("PlanApprovalGuardUnavailableError"),
                    )
                    .map_err(Error::from)
                },
                Value::Bool,
            )?
        }
        "plan_approval_takeover_authorization_literal" => str_frame(
            h::plan_approval_takeover_authorization_literal(a.raw(0, "evidence")?)
                .map_err(Error::from),
        ),
        "plan_approval_guard_release_authorization_literal" => str_frame(
            pg::plan_approval_guard_release_authorization_literal(a.raw(0, "guard")?)
                .map_err(Error::from),
        ),
        "classify_plan_approval_materialize_target" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let state_path = opt_path(&a, "state_path")?.unwrap_or(DEFAULT_STATE_PATH);
            str_frame(
                h::classify_plan_approval_materialize_target(
                    Path::new(r),
                    a.raw(1, "work_item_id")?,
                    a.raw(2, "pre_state")?,
                    a.raw(3, "post_state")?,
                    Path::new(state_path),
                )
                .map(str::to_owned),
            )
        }
        "plan_approval_state_matches_pre_transaction" => {
            let r = a.string(0, "repo_root")?;
            run_setup(&git, &a, r)?;
            let state_path = opt_path(&a, "state_path")?.unwrap_or(DEFAULT_STATE_PATH);
            match h::plan_approval_state_matches_pre_transaction(
                Path::new(r),
                a.raw(1, "expected")?,
                Path::new(state_path),
            ) {
                Ok(b) => Frame::Json(Value::Bool(b)),
                Err(e) => Frame::Exception(format!("{}: {}", e.class_name(), e.message())),
            }
        }
        "classify_post_commit_verification_failure" => {
            let mut out = Vec::new();
            for name in a.strings(0, "classes")? {
                let known =
                    crate::errors::is_workflow_class(name) || crate::errors::is_builtin_class(name);
                if !known {
                    return Ok(Some(Frame::Exception(format!(
                        "ValueError: unknown exception class {}",
                        crate::pyfmt::py_repr_str(name)
                    ))));
                }
                let exc = match crate::exception_table::BUILTIN_EXCEPTION_CLASSES
                    .iter()
                    .find(|(n, _, _)| *n == name)
                {
                    Some((builtin, _, _)) => Error::builtin(builtin, ""),
                    None => Error::workflow(name, ""),
                };
                out.push(Value::Array(vec![
                    Value::String(name.to_owned()),
                    Value::String(h::classify_post_commit_verification_failure(&exc).to_owned()),
                ]));
            }
            Frame::Json(Value::Array(out))
        }
        "acquire_plan_approval_guard_locked" => {
            let r = a.string(0, "repo_root")?;
            let holder = a.raw(1, "holder_owner_token")?;
            let step = a.string(2, "step")?;
            let role = a.optional_string(KW, "role")?.unwrap_or("owner");
            let authorized = a.opt(KW, "authorized_lease_id");
            let now = a
                .optional_string(KW, "now")?
                .unwrap_or("2026-01-02T03:04:05Z");
            let guard_path = opt_path(&a, "guard_path")?.unwrap_or(PLAN_APPROVAL_GUARD_PATH);
            let journal_path = opt_path(&a, "journal_path")?.unwrap_or(PLAN_APPROVAL_JOURNAL_PATH);
            let ids = SequenceIds::new();
            guard_frame(
                &git,
                &a,
                r,
                &tmp,
                || {
                    let step_class = pg::plan_approval_step_class(step)?;
                    let mut body = Map::new();
                    body.insert("lease_id".into(), Value::String(ids.next_hex()?));
                    body.insert("holder_owner_token".into(), holder.clone());
                    body.insert("stage".into(), Value::String("plan".into()));
                    body.insert("step".into(), Value::String(step.into()));
                    body.insert("step_class".into(), Value::String(step_class.into()));
                    body.insert("acquired_at".into(), Value::String(now.into()));
                    let values = pg::AcquireValues {
                        holder_owner_token: holder,
                        step,
                        now,
                        role,
                        authorized_lease_id: authorized,
                        guard_path: Path::new(guard_path),
                        journal_path: Path::new(journal_path),
                    };
                    pg::acquire_plan_approval_guard_locked(
                        Path::new(r),
                        &Value::Object(body),
                        &values,
                        &tmp,
                    )
                    .map_err(Error::from)
                },
                |v| v,
            )?
        }
        "plan_approval_takeover_evidence" => {
            let r = a.string(0, "repo_root")?;
            let journal_path = opt_path(&a, "journal_path")?.unwrap_or(PLAN_APPROVAL_JOURNAL_PATH);
            let guard_path = opt_path(&a, "guard_path")?.unwrap_or(PLAN_APPROVAL_GUARD_PATH);
            guard_frame(
                &git,
                &a,
                r,
                &tmp,
                || {
                    h::plan_approval_takeover_evidence(
                        &git,
                        Path::new(r),
                        Path::new(journal_path),
                        Path::new(guard_path),
                    )
                },
                |v| v,
            )?
        }
        "take_over_plan_approval_transaction" => {
            let r = a.string(0, "repo_root")?;
            let work_item_id = a.string(1, "work_item_id")?;
            let now = a.string(2, "now")?;
            let user = a.raw(3, "user_authorization")?;
            let release = a
                .opt(KW, "guard_release_authorization")
                .unwrap_or(&Value::Null);
            let journal_path =
                Path::new(opt_path(&a, "journal_path")?.unwrap_or(PLAN_APPROVAL_JOURNAL_PATH));
            let guard_path =
                Path::new(opt_path(&a, "guard_path")?.unwrap_or(PLAN_APPROVAL_GUARD_PATH));
            run_setup(&git, &a, r)?;
            let literal = Value::String("@literal".into());
            let out = match publish(&git, &a, r, &tmp)? {
                Err(e) => Err(e),
                Ok(()) => match resolve_evidence(&git, &a, r, journal_path, guard_path)? {
                    Err(e) => Err(e),
                    Ok(evidence) => takeover_call(
                        &git,
                        r,
                        work_item_id,
                        now,
                        user,
                        release,
                        &literal,
                        evidence.as_ref(),
                        journal_path,
                        guard_path,
                        &tmp,
                    ),
                },
            };
            g5f_frame(&git, r, out.map(Value::String), false, Some(state_extra()))
        }
        _ => return crate::git_transitions_5g3_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(fr))
}

/// The wrapper's `call()`: the `"@literal"` authorizations derived from the evidence (gathered
/// when none is given), then the takeover with a fresh `SequenceIds`.
#[allow(clippy::too_many_arguments)]
fn takeover_call(
    git: &dyn GitRunner,
    r: &str,
    work_item_id: &str,
    now: &str,
    user: &Value,
    release: &Value,
    literal: &Value,
    evidence: Option<&Value>,
    journal_path: &Path,
    guard_path: &Path,
    tmp: &FixedRootTemp,
) -> Result<String, Error> {
    let gathered;
    let seen = match evidence {
        Some(v) => Some(v),
        None if user == literal || release == literal => {
            gathered =
                h::plan_approval_takeover_evidence(git, Path::new(r), journal_path, guard_path)?;
            Some(&gathered)
        }
        None => None,
    };
    let user_value = if user == literal {
        Value::String(h::plan_approval_takeover_authorization_literal(
            seen.unwrap_or(&Value::Null),
        )?)
    } else {
        user.clone()
    };
    let release_value = if release == literal {
        let guard = crate::pyfmt::ops::py_subscript(seen.unwrap_or(&Value::Null), "guard")?;
        Value::String(pg::plan_approval_guard_release_authorization_literal(
            guard,
        )?)
    } else {
        release.clone()
    };
    let ids = SequenceIds::new();
    h::take_over_plan_approval_transaction(
        git,
        &ids,
        tmp,
        Path::new(r),
        &h::TakeoverArgs {
            work_item_id,
            now,
            user_authorization: &user_value,
            evidence,
            guard_release_authorization: &release_value,
            journal_path,
            guard_path,
        },
    )
}
