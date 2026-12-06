//! The parity shim's ops for step 5e (`git.<function>`): one op per ported function of
//! [`crate::git_transitions_5e`], [`crate::git_transitions_5e_lifecycle`] and
//! [`crate::git_transitions_5e_claims`], taking the JSON arguments of the Python wrappers
//! `g5e_*` in `rust/parity/adapters/parity_wrappers.py` and returning the frame they would print.
//!
//! The setup steps, the claims listing and the held primitives are those of 5b and 5d. Every op
//! answers `{"result", "claims", "held"}` (the claims directory and the held primitives
//! afterwards), or, for a failure, `{"raised", "claims", "held"}` plus the `evidence` and
//! `ownership_evidence` the exception carries. Values the JSON of a case cannot build are the
//! string markers the wrappers also expand: `"@probe"` is the live `_probe_worktrees`,
//! `"@witness"` the live `read_amendment_witness`, `"@here"` this worktree's probed record and
//! `"@evidence"` the live `takeover_evidence`; `evidence_set` and `evidence_del` edit it, and
//! `"@literal:takeover"`, `"@literal:guard-release"` and `"@literal:recovery"` stand for the
//! literal derived from the edited evidence. Temp names come from a `FixedRootTemp`, random ids
//! from the system source.

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::Attr;
use crate::git::{GitRunner, SystemGit};
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5b_ops::{claims_listing, run_setup, subst, KW};
use crate::git_transitions_5c_claims as c;
use crate::git_transitions_5d as d;
use crate::git_transitions_5e as e5;
use crate::git_transitions_5e_claims as cl;
use crate::git_transitions_5e_lifecycle as lc;
use crate::ids::SystemIds;
use crate::parity_ops::{bad, frame, Args, BadRequest, Frame};
use crate::pure_state::authorization::{
    abandoned_guard_recovery_authorization_literal, takeover_authorization_literal,
};
use crate::pure_state::literals::guard_release_authorization_literal;
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::{py_str_value, py_truthy};
use crate::temp::FixedRootTemp;
use crate::wferr::Error;

fn held_value() -> Value {
    Value::Array(
        crate::state_io::held_primitives()
            .into_iter()
            .map(|(p, id)| Value::Array(vec![Value::String(p), Value::String(id)]))
            .collect(),
    )
}

fn raised_text(e: &Error) -> String {
    format!("{}: {}", e.class_name(), e.message())
}

/// `{"result", "claims", "held"}`, or the failure with what the exception carries.
fn wframe(root: &str, result: Result<Value, Error>) -> Frame {
    let mut m = Map::new();
    match result {
        Ok(v) => {
            m.insert("result".into(), v);
        }
        Err(e) => {
            m.insert("raised".into(), Value::String(raised_text(&e)));
            if let Error::Workflow(w) = &e {
                if let Some(Attr::Json(evidence)) = w.attr("evidence") {
                    m.insert("evidence".into(), evidence.clone());
                }
            }
            if let Some(evidence) = cl::ownership_evidence_of(&e) {
                m.insert("ownership_evidence".into(), evidence);
            }
        }
    }
    m.insert("claims".into(), claims_listing(root));
    m.insert("held".into(), held_value());
    Frame::Json(Value::Object(m))
}

macro_rules! wid {
    ($a:expr, $i:expr, $root:expr) => {
        match b::encode_arg($a.raw($i, "work_item_id")?) {
            Ok(s) => s,
            Err(e) => return Ok(Some(wframe($root, Err(e)))),
        }
    };
}

macro_rules! tri {
    ($e:expr, $root:expr) => {
        match $e? {
            Ok(v) => v,
            Err(e) => return Ok(Some(wframe($root, Err(e)))),
        }
    };
}

/// `"@probe"` is the live probe, anything else the case's own (expanded) probe.
fn probe_arg(
    git: &dyn GitRunner,
    a: &Args<'_>,
    i: usize,
    root: &str,
) -> Result<Result<Value, Error>, BadRequest> {
    match a.raw(i, "probe")? {
        Value::String(s) if s == "@probe" => Ok(b::probe_worktrees(git, Path::new(root))),
        other => Ok(Ok(subst(git, other, root)?)),
    }
}

/// `"@witness"` is the live witness (`null` when absent).
fn witness_arg(
    git: &dyn GitRunner,
    a: &Args<'_>,
    i: usize,
    name: &str,
    root: &str,
    id: &str,
) -> Result<Result<Value, Error>, BadRequest> {
    match a.raw(i, name)? {
        Value::String(s) if s == "@witness" => {
            Ok(d::read_amendment_witness(git, Path::new(root), id)
                .map(|w| w.unwrap_or(Value::Null)))
        }
        other => Ok(Ok(subst(git, other, root)?)),
    }
}

/// The takeover evidence of a case: `"@evidence"` (live) edited by `evidence_set` and
/// `evidence_del`, or the case's own dict.
fn evidence_arg(
    git: &dyn GitRunner,
    a: &Args<'_>,
    i: usize,
    root: &str,
    id: &Value,
) -> Result<Result<Option<Value>, Error>, BadRequest> {
    let mut evidence = match a.opt(i, "evidence") {
        None | Some(Value::Null) => return Ok(Ok(None)),
        Some(Value::String(s)) if s == "@evidence" => {
            match b::encode_arg(id)
                .and_then(|text| d::takeover_evidence(git, Path::new(root), text))
            {
                Ok(v) => v,
                Err(e) => return Ok(Err(e)),
            }
        }
        Some(other) => subst(git, other, root)?,
    };
    if let (Some(Value::Object(set)), Value::Object(m)) = (a.opt(KW, "evidence_set"), &mut evidence)
    {
        for (k, v) in set {
            m.insert(k.clone(), subst(git, v, root)?);
        }
    }
    if let (Some(Value::Array(del)), Value::Object(m)) = (a.opt(KW, "evidence_del"), &mut evidence)
    {
        for k in del.iter().filter_map(Value::as_str) {
            m.shift_remove(k);
        }
    }
    Ok(Ok(Some(evidence)))
}

/// A `"@literal:KIND"` marker, or the value itself.
fn literal_arg(
    v: Option<&Value>,
    id: &Value,
    cid: &str,
    evidence: Option<&Value>,
) -> Result<Value, BadRequest> {
    let Some(v) = v else { return Ok(Value::Null) };
    let Value::String(s) = v else {
        return Ok(v.clone());
    };
    let Some(kind) = s.strip_prefix("@literal:") else {
        return Ok(v.clone());
    };
    let evidence = evidence.ok_or_else(|| BadRequest("@literal needs evidence".into()))?;
    let made = match kind {
        "takeover" => takeover_authorization_literal(id, evidence, &lc::sv(cid)),
        "guard-release" => guard_release_authorization_literal(
            py_subscript(evidence, "guard").map_err(|e| BadRequest(e.to_string()))?,
        ),
        "recovery" => abandoned_guard_recovery_authorization_literal(id, evidence),
        other => return bad(format!("unknown literal marker {other}")),
    };
    Ok(Value::String(made.map_err(|e| BadRequest(e.to_string()))?))
}

fn truthy_kw(a: &Args<'_>, name: &str, default: bool) -> bool {
    match a.opt(KW, name) {
        Some(v) => py_truthy(v),
        None => default,
    }
}

fn sorted_triples(items: &[(i64, String, Value)]) -> Value {
    let mut rows: Vec<Value> = items
        .iter()
        .map(|(i, d, b)| Value::Array(vec![Value::from(*i), lc::sv(d), b.clone()]))
        .collect();
    rows.sort_by_key(|v| v.to_string());
    Value::Array(rows)
}

/// Runs one 5e op. `Ok(None)` is an unknown op (the caller tries the next module).
pub fn dispatch(
    op: &str,
    args: &[Value],
    kwargs: &Map<String, Value>,
) -> Result<Option<Frame>, BadRequest> {
    let Some(name) = op.strip_prefix("git.") else {
        return crate::state_io_ops::dispatch(op, args, kwargs);
    };
    let git = SystemGit::default();
    let ids = SystemIds;
    let python = SystemGit::with_program(t::system_python_program());
    let a = Args { op, args, kwargs };
    let root_str = |i| a.string(i, "repo_root");
    let root = |i| root_str(i).map(Path::new);
    let text = |i, n: &str| a.string(i, n);
    let fixed = || FixedRootTemp::new(".");
    let f = match name {
        "parse_reconciliation_table" => {
            let plan = a
                .optional_string(2, "plan_path")?
                .unwrap_or(crate::pure_state::reconciliation::DEFAULT_PLAN_PATH);
            frame(
                e5::parse_reconciliation_table(&git, root(0)?, text(1, "commit")?, plan),
                |table| {
                    Frame::Json(Value::Object(
                        table
                            .into_iter()
                            .map(|(item, row)| {
                                (
                                    py_str_value(&item.to_value()),
                                    serde_json::json!({
                                        "status": row.status, "owner": row.owner, "topic": row.topic
                                    }),
                                )
                            })
                            .collect(),
                    ))
                },
            )
        }
        "pre_flight_wfo_ledger_coverage" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            let id = a.raw(1, "work_item_id")?;
            crate::git_transitions_5c_ops::in_fixed_tmp(|temp| {
                e5::pre_flight_wfo_ledger_coverage(&git, &python, temp, r, id).map(Value::Array)
            })?
        }
        "write_findings_record_cli" => {
            if let Some(dir) = a.optional_string(KW, "chdir")? {
                std::env::set_current_dir(dir).map_err(|e| BadRequest(format!("chdir: {e}")))?;
            }
            run_setup(&git, &a, ".")?;
            let cwd = std::env::current_dir().map_err(|e| BadRequest(format!("cwd: {e}")))?;
            frame(
                e5::write_findings_record_cli(&git, &cwd, a.raw(0, "work_item_id")?),
                |(code, out)| Frame::Json(serde_json::json!({"code": code, "stdout": out})),
            )
        }
        "verify_checkpoint_reachability_conformance" => {
            run_setup(&git, &a, root_str(0)?)?;
            frame(
                e5::verify_checkpoint_reachability_conformance(
                    &git,
                    root(0)?,
                    text(1, "commit")?,
                    a.raw(2, "work_item_id")?,
                ),
                Frame::Json,
            )
        }
        "verify_wfo_ledger_coverage" => {
            run_setup(&git, &a, root_str(0)?)?;
            let r = root(0)?;
            let commit = text(1, "commit")?;
            crate::git_transitions_5c_ops::in_fixed_tmp(|temp| {
                e5::verify_wfo_ledger_coverage(&git, &python, temp, r, commit)
            })?
        }
        "resolving_commits_trailers" => {
            run_setup(&git, &a, ".")?;
            let seq = match a.raw(2, "seq")? {
                Value::Number(n) => n.as_i64().ok_or_else(|| BadRequest("seq".into()))?,
                _ => return bad("resolving_commits_trailers: seq must be an int"),
            };
            frame(
                lc::resolving_commits_trailers(
                    &git,
                    root(0)?,
                    text(1, "head")?,
                    seq,
                    text(3, "work_item_id")?,
                ),
                |set| Frame::Json(Value::Array(set.iter().map(|s| lc::sv(s)).collect())),
            )
        }
        "open_witness_liveness" | "resolution_visible_anywhere" | "lagging_checks" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let witness = tri!(witness_arg(&git, &a, 2, "witness", r, id), r);
            let probe = tri!(probe_arg(&git, &a, 3, r), r);
            let result = match name {
                "open_witness_liveness" => {
                    lc::open_witness_liveness(&git, root(0)?, id, &witness, &probe)
                        .map(|(v, d)| Value::Array(vec![lc::sv(&v), lc::sv(&d)]))
                }
                "resolution_visible_anywhere" => {
                    lc::resolution_visible_anywhere(&git, root(0)?, id, &witness, &probe).map(
                        |(found, unreadable)| {
                            Value::Array(vec![
                                Value::Array(
                                    found
                                        .into_iter()
                                        .map(|(s, e, sha)| {
                                            Value::Array(vec![
                                                lc::sv(&s),
                                                e,
                                                sha.map_or(Value::Null, |x| lc::sv(&x)),
                                            ])
                                        })
                                        .collect(),
                                ),
                                Value::Array(unreadable.iter().map(|u| lc::sv(u)).collect()),
                            ])
                        },
                    )
                }
                _ => {
                    let derivable: Vec<(i64, String, Value)> = match a.opt(KW, "derivable") {
                        Some(Value::Array(rows)) => rows
                            .iter()
                            .filter_map(|r| {
                                let r = r.as_array()?;
                                Some((
                                    r.first()?.as_i64()?,
                                    r.get(1)?.as_str()?.to_owned(),
                                    r.get(2)?.clone(),
                                ))
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    lc::lagging_checks(
                        &git,
                        id,
                        if witness.is_null() {
                            None
                        } else {
                            Some(&witness)
                        },
                        &probe,
                        &derivable,
                    )
                    .map(|()| Value::Null)
                }
            };
            wframe(r, result)
        }
        "bootstrap_derivable_entries" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let probe = tri!(probe_arg(&git, &a, 2, r), r);
            let here = match a.opt(3, "here") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s == "@here" => {
                    let top = t::git_identity(&git, root(0)?)
                        .map_err(|e| BadRequest(e.to_string()))?
                        .2;
                    let gd = t::worktree_git_dir(&git, root(0)?)
                        .map_err(|e| BadRequest(e.to_string()))?;
                    t::find_probed_worktree(&git, &probe, &lc::sv(&top), &lc::sv(&gd))
                        .map_err(|e| BadRequest(e.to_string()))?
                }
                Some(other) => Some(subst(&git, other, r)?),
            };
            wframe(
                r,
                lc::bootstrap_derivable_entries(&git, &probe, here.as_ref(), id)
                    .map(|v| sorted_triples(&v)),
            )
        }
        "bootstrap_amendment_witness" | "evaluate_lifecycle" | "enforce_claim_lifecycle" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let tmp = fixed();
            let journal = match a.opt(KW, "journal") {
                None | Some(Value::Null) => None,
                Some(v) => Some(subst(&git, v, r)?),
            };
            let work = || -> Result<Value, Error> {
                match name {
                    "bootstrap_amendment_witness" => {
                        let probe = probe_arg(&git, &a, 2, r)
                            .map_err(|e| Error::builtin("RuntimeError", e.0))??;
                        lc::bootstrap_amendment_witness(&git, &tmp, root(0).unwrap(), id, &probe)
                    }
                    "evaluate_lifecycle" => {
                        let side = a
                            .string(2, "side")
                            .map_err(|e| Error::builtin("RuntimeError", e.0))?;
                        lc::evaluate_lifecycle(
                            &git,
                            &tmp,
                            root(0).unwrap(),
                            id,
                            side,
                            journal.as_ref(),
                        )
                        .map(|(w, p)| Value::Array(vec![w, p]))
                    }
                    _ => lc::enforce_claim_lifecycle(&git, &tmp, root(0).unwrap(), id)
                        .map(|()| Value::Null),
                }
            };
            let result = if truthy_kw(&a, "locked", true) {
                c::lifecycle_lock(&git, root(0)?, id, work)
            } else {
                work()
            };
            wframe(r, result)
        }
        "assert_amendment_resolution_held" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = a.raw(1, "work_item_id")?;
            let journal = subst(&git, a.raw(2, "journal")?, r)?;
            wframe(
                r,
                lc::assert_amendment_resolution_held(&git, root(0)?, id, &journal),
            )
        }
        "reserve_amendment_resolution" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = a.raw(1, "work_item_id")?;
            let journal = subst(&git, a.raw(2, "journal")?, r)?;
            let tmp = fixed();
            wframe(
                r,
                lc::reserve_amendment_resolution(
                    &git,
                    &tmp,
                    root(0)?,
                    id,
                    &journal,
                    text(3, "now")?,
                )
                .map(|v| v.unwrap_or(Value::Null)),
            )
        }
        "advance_amendment_witness" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = a.raw(1, "work_item_id")?;
            let journal = match a.opt(2, "journal") {
                None | Some(Value::Null) => None,
                Some(v) => Some(subst(&git, v, r)?),
            };
            let tmp = fixed();
            wframe(
                r,
                lc::advance_amendment_witness(
                    &git,
                    &tmp,
                    root(0)?,
                    id,
                    journal.as_ref(),
                    a.optional_string(3, "commit")?,
                ),
            )
        }
        "release_amendment_resolution" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let tmp = fixed();
            wframe(
                r,
                lc::release_amendment_resolution(
                    &git,
                    &tmp,
                    root(0)?,
                    id,
                    a.raw(2, "journal_tokens")?,
                )
                .map(|v| v.unwrap_or(Value::Null)),
            )
        }
        "clear_witness" | "clear_amendment_witness" | "clear_amendment_resolution" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let tmp = fixed();
            let auth = match a.raw(2, "user_authorization")? {
                Value::String(s) if s.starts_with("@clear-literal:") => {
                    let digest = b::witness_sha256(&git, root(0)?, id)
                        .map_err(|e| BadRequest(format!("@clear-literal: {}", raised_text(&e))))?;
                    let literal = if s.ends_with("witness") {
                        crate::pure_state::amendment::amendment_witness_clear_literal(
                            &lc::sv(id),
                            &lc::sv(&digest),
                        )
                    } else {
                        crate::pure_state::amendment::amendment_resolution_clear_literal(
                            &lc::sv(id),
                            &lc::sv(&digest),
                        )
                    };
                    Value::String(literal)
                }
                other => subst(&git, other, r)?,
            };
            let result = match name {
                "clear_amendment_witness" => {
                    lc::clear_amendment_witness(&git, &tmp, root(0)?, id, &auth)
                }
                "clear_amendment_resolution" => {
                    lc::clear_amendment_resolution(&git, &tmp, root(0)?, id, &auth)
                }
                _ => {
                    let which = match a.string(4, "literal")? {
                        "witness" => lc::Clear::Witness,
                        _ => lc::Clear::Resolution,
                    };
                    lc::clear_witness(
                        &git,
                        &tmp,
                        root(0)?,
                        id,
                        &auth,
                        a.string(3, "expected_status")?,
                        which,
                    )
                }
            };
            wframe(r, result)
        }
        "claim_checkpoint" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let tmp = fixed();
            wframe(
                r,
                cl::claim_checkpoint(
                    &git,
                    &tmp,
                    &ids,
                    root(0)?,
                    id,
                    text(2, "checkpoint_id")?,
                    text(3, "now")?,
                ),
            )
        }
        "adopt_claim" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let tmp = fixed();
            wframe(
                r,
                cl::adopt_claim(
                    &git,
                    &tmp,
                    &ids,
                    root(0)?,
                    a.raw(1, "work_item_id")?,
                    text(2, "checkpoint_id")?,
                    text(3, "now")?,
                    a.optional_string(4, "state_rel_path")?,
                ),
            )
        }
        "release_checkpoint_start" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 1, r);
            let tmp = fixed();
            wframe(
                r,
                cl::release_checkpoint_start(
                    &git,
                    &tmp,
                    &ids,
                    root(0)?,
                    id,
                    text(2, "checkpoint_id")?,
                    text(3, "now")?,
                    a.optional_string(4, "confirmed_claim_ref")?,
                )
                .map(|()| Value::Null),
            )
        }
        "release_checkpoint_start_confirmed" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = a.raw(1, "work_item_id")?;
            let tmp = fixed();
            wframe(
                r,
                cl::release_checkpoint_start_confirmed(
                    &git,
                    &tmp,
                    &ids,
                    root(0)?,
                    id,
                    text(2, "checkpoint_id")?,
                    a.raw(3, "user_confirmation")?,
                    text(4, "now")?,
                ),
            )
        }
        "take_over_claim" | "take_over_claim_window" | "recover_abandoned_destructive_guard" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = a.raw(1, "work_item_id")?;
            let cid = text(2, "checkpoint_id")?;
            let now = text(3, "now")?;
            let tmp = fixed();
            let evidence = tri!(
                evidence_arg(
                    &git,
                    &a,
                    if name == "take_over_claim_window" {
                        4
                    } else {
                        5
                    },
                    r,
                    id
                ),
                r
            );
            let result = match name {
                "take_over_claim_window" => {
                    let id = tri!(Ok(b::encode_arg(id).map(|s| s.to_owned())), r);
                    let id = id.as_str();
                    let observed = subst(&git, a.raw(5, "observed_oid")?, r)?;
                    let guard = subst(&git, a.raw(6, "guard")?, r)?;
                    cl::take_over_claim_window(
                        &git,
                        &tmp,
                        &ids,
                        root(0)?,
                        id,
                        cid,
                        now,
                        evidence.as_ref().unwrap_or(&Value::Null),
                        &observed,
                        &guard,
                    )
                }
                "recover_abandoned_destructive_guard" => {
                    let auth =
                        literal_arg(a.opt(4, "user_authorization"), id, cid, evidence.as_ref())?;
                    cl::recover_abandoned_destructive_guard(
                        &git,
                        &tmp,
                        &ids,
                        root(0)?,
                        id,
                        cid,
                        now,
                        &auth,
                        evidence.as_ref(),
                    )
                }
                _ => {
                    let auth =
                        literal_arg(a.opt(4, "user_authorization"), id, cid, evidence.as_ref())?;
                    let guard_auth = literal_arg(
                        a.opt(6, "guard_release_authorization"),
                        id,
                        cid,
                        evidence.as_ref(),
                    )?;
                    cl::take_over_claim(
                        &git,
                        &tmp,
                        &ids,
                        root(0)?,
                        id,
                        cid,
                        now,
                        &auth,
                        evidence.as_ref(),
                        &guard_auth,
                    )
                }
            };
            wframe(r, result)
        }
        "resolve_checkpoint_ownership" => {
            let r = root_str(0)?;
            run_setup(&git, &a, r)?;
            let id = wid!(a, 2, r);
            let tmp = fixed();
            let work_item = subst(&git, a.raw(1, "work_item")?, r)?;
            wframe(
                r,
                cl::resolve_checkpoint_ownership(
                    &git,
                    &tmp,
                    &ids,
                    root(0)?,
                    &work_item,
                    id,
                    a.raw(3, "selected_id")?,
                    text(4, "now")?,
                )
                .map(|(outcome, cid, token)| Value::Array(vec![lc::sv(outcome), cid, token])),
            )
        }
        _ => return crate::git_transitions_5f_ops::dispatch(op, args, kwargs),
    };
    Ok(Some(f))
}
