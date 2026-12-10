//! Slice P5e's catalogue rows of `workflow_protocol.py` (Workflow 2.29.22, lines 958-1084,
//! 1447-1551 and 1736-1783): the `IMPLEMENTING` and self-review rows 22 (the entry condition), 23
//! (a checkpoint outstanding) and 24 (self-review), and the `"2.2"` implementation-review rows 25
//! (a current `BLOCK`), 25a (the generation check), 25b (the bundle check), 26 (the local review),
//! 27 and 28 (the manual review), 28a and 28b (the automatic technical gate), 29 and 30 (the
//! technical approval gate). Row 30a belongs to slice P5d.
//!
//! The `_Context` terms these rows read are free functions of this module, named after Python's
//! accessors: `fb()`, `content_current`, `I()` ([`current_i`]), `unrecorded_manual_verdict(
//! "implementation")`, `generation_refuses("implementation")`, `technical_gate`, `effective`,
//! `gate_mode`, `gate_evaluation` and `policy_object`, and `_registry_completion`. Slice P5c ports
//! the plan-stage terms (and `fb`, `content_current`, `effective`, `gate_evaluation` and
//! `policy_object`, which both slices read) as `Context` methods; every one goes through
//! [`Context::call`], so the memo is shared whichever slice's term made the call.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::constants::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW as MANUAL;
use crate::fingerprint::artifacts_path_for_work_item;
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_git::assert_local_generation_matches;
use crate::fingerprint_io::{resolve_bundle_dir, resolve_feedback_dir};
use crate::gate_policy_evidence::gate_mode;
use crate::gate_policy_evidence_git::evaluate_gate;
use crate::gate_policy_history::effective_policy;
use crate::git_transitions_5f::implementing_entry_status;
use crate::git_transitions_5f_policy::{
    technical_approval_gate_status, with_gp, NativeReviewGateStatus,
};
use crate::protocol_constants as k;
use crate::protocol_next::{alt, gate_blocked, CallResult, Context, Match, Stop};
use crate::protocol_rows::RowFn;
use crate::pure_state::approval::approval_review_content_id;
use crate::pure_state::checkpoint::select_next_checkpoint;
use crate::pure_state::completion::registry_completion_status;
use crate::pure_state::review_bundles::{
    verify_implementation_review_bundle, ReviewIo, WorktreeContent,
};
use crate::pure_state::validate_leaf::{
    normalize_implementation_review_stage_key, normalize_implementation_review_stages,
};
use crate::pyconst::Lit;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::{py_get, py_iter};
use crate::pyfmt::os::{path_text, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_eq, py_repr_value, py_str_value, py_truthy};
use crate::wferr::Error;

/// The rows of this slice, by id.
pub const ROWS: &[(&str, RowFn)] = &[
    ("22", row_22),
    ("23", row_23),
    ("24", row_24),
    ("25", row_25),
    ("25a", row_25a),
    ("25b", row_25b),
    ("26", row_26),
    ("27", row_27),
    ("28", row_28),
    ("28a", row_28a),
    ("28b", row_28b),
    ("29", row_29),
    ("30", row_30),
];

const GATE: &str = "technical_approval";

fn key(name: &str) -> Value {
    Value::String(name.to_owned())
}

/// `d.get(name)` with `None` for an absent key.
fn get(d: &Value, name: &str) -> Result<Value, Stop> {
    Ok(py_get(d, name)?.cloned().unwrap_or(Value::Null))
}

/// `value in (a, b, ...)` over a tuple of `str`: equality, no hashing.
fn in_tuple(value: &Value, items: &[&str]) -> bool {
    items.iter().any(|s| py_eq(value, &key(s)))
}

fn id_text(ctx: &Context) -> String {
    py_str_value(&ctx.work_item_id_value())
}

/// `ctx.fb()`: the verdict parser over the item's `REVIEW_FEEDBACK.md` (resolved by
/// `resolve_feedback_dir`), memoized as `{"path", "text", "fields", "present"}`; an absent file
/// (`FileNotFoundError`) is `text: null` and no fields, and `present` is false for an absent file
/// or one whose `Work item:` names another item.
fn fb(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call(k::_PARSER, None, |ctx| {
            let id = ctx.work_item_id.as_deref().unwrap_or_default();
            let dir = resolve_feedback_dir(ctx.repo_root, id).map_err(Error::Workflow)?;
            let path = py_join(&dir, Path::new(k::REVIEW_FEEDBACK_FILE));
            let full = py_join(ctx.repo_root, &path);
            let text = match read_text(&full) {
                Ok(text) => Some(text),
                Err(ReadTextFail::Os(f)) if f.at_open && f.err.raw_os_error() == Some(2) => None,
                Err(ReadTextFail::Os(f)) => return Err(Error::Workflow(f.exception(&full))),
                Err(ReadTextFail::Decode(e)) => {
                    return Err(Error::builtin("UnicodeDecodeError", e.to_string()))
                }
            };
            let mut fields = Map::new();
            if let Some(text) = &text {
                for (name, value) in crate::feedback::parse_review_feedback_header(text) {
                    fields.insert(name.to_owned(), value.map_or(Value::Null, Value::String));
                }
            }
            let named = fields.get("work_item").cloned().unwrap_or(Value::Null);
            let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));
            Ok(json!({
                "path": path_text(&path),
                "text": text,
                "fields": fields,
                "present": present,
            }))
        })?
        .value)
}

/// `ctx.content_current(current_id)`: fb is present and its `review_content_id` equals
/// `current_id` (not `None`).
fn content_current(ctx: &mut Context, current_id: &Value) -> Result<bool, Stop> {
    let fb = fb(ctx)?;
    let fields = get(&fb, "fields")?;
    Ok(py_truthy(&get(&fb, "present")?)
        && !current_id.is_null()
        && py_eq(&get(&fields, "review_content_id")?, current_id))
}

/// `ctx.I()`: the implementation-stage `review_content_id` at `HEAD` (`approval_review_content_id`;
/// the item's `base_commit` and `work_item_type` are subscripted inside the call).
fn current_i(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call(k::_I, None, |ctx| {
            let base = ctx.base_commit()?;
            let work_item_type = py_getitem(&ctx.work_item, &key("work_item_type"))?;
            let id = ctx.work_item_id.as_deref().unwrap_or_default();
            let artifacts = artifacts_path_for_work_item(id)?;
            approval_review_content_id(
                ctx.env.git,
                ctx.repo_root,
                &key("implementation"),
                &base,
                &work_item_type,
                &ctx.work_item_id_value(),
                "HEAD",
                &artifacts,
            )
            .map(Value::String)
        })?
        .value)
}

/// `ctx.unrecorded_manual_verdict("implementation")`: fb is current, its role normalizes to
/// `MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW`, its status is `APPROVE` or `REVISE`, and the ledger
/// records no manual stage for the current content. **I** first, then the ledger (normalized
/// outside any call), then fb.
fn unrecorded_manual_verdict(ctx: &mut Context) -> Result<bool, Stop> {
    let current_id = current_i(ctx)?;
    let raw = get(&ctx.work_item, "implementation_review_stages")?;
    let stages = if py_truthy(&raw) {
        normalize_implementation_review_stages(&raw)?
    } else {
        Value::Object(Map::new())
    };
    if !content_current(ctx, &current_id)? {
        return Ok(false);
    }
    let fields = get(&fb(ctx)?, "fields")?;
    let role = get(&fields, "reviewer_role")?;
    if role.is_null()
        || !py_eq(
            &normalize_implementation_review_stage_key(&role),
            &key(MANUAL),
        )
        || !in_tuple(&get(&fields, "status")?, &["APPROVE", "REVISE"])
    {
        return Ok(false);
    }
    let recorded =
        py_eq(&get(&stages, "review_content_id")?, &current_id) && !get(&stages, MANUAL)?.is_null();
    Ok(!recorded)
}

/// `ctx.generation_refuses("implementation")`: `assert_local_generation_matches` over the
/// implementation bundle's `MANIFEST.md` (memoized under the key `"implementation"`); the bundle
/// directory is resolved before the call, outside it.
fn generation_refuses(ctx: &mut Context) -> Result<CallResult, Stop> {
    let id = ctx.work_item_id.clone().unwrap_or_default();
    let bundle_dir = resolve_bundle_dir(ctx.repo_root, &id, None)?;
    let manifest = py_join(
        &py_join(ctx.repo_root, &bundle_dir),
        Path::new(MANIFEST_FILENAME),
    );
    ctx.call(
        "assert_local_generation_matches",
        Some("implementation"),
        |ctx| {
            assert_local_generation_matches(
                ctx.env.git,
                ctx.repo_root,
                &path_text(&manifest),
                false,
            )
            .map(|()| Value::Null)
        },
    )
}

/// `ctx.technical_gate()`: `technical_approval_gate_status(repo_root, state, work_item_id)`. Slice
/// P5d's rows 33, 34 and 35 read it too.
pub(crate) fn technical_gate(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call("technical_approval_gate_status", None, |ctx| {
            technical_approval_gate_status(
                ctx.env.git,
                ctx.repo_root,
                ctx.state,
                &ctx.work_item_id_value(),
            )
        })?
        .value)
}

/// `ctx.effective()`: `effective_policy(repo_root, state)`.
fn effective(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call("effective_policy", None, |ctx| {
            with_gp(ctx.env.git, |cx| {
                effective_policy(cx, ctx.repo_root, ctx.state, false)
            })
        })?
        .value)
}

/// `ctx.gate_evaluation("technical_approval")`: `evaluate_gate(...)`, memoized under the gate id.
fn gate_evaluation(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call("evaluate_gate", Some(GATE), |ctx| {
            let seam = NativeReviewGateStatus {
                git: ctx.env.git,
                temp: ctx.env.temp,
            };
            with_gp(ctx.env.git, |cx| {
                evaluate_gate(
                    cx,
                    &seam,
                    ctx.repo_root,
                    ctx.state,
                    &ctx.work_item_id_value(),
                    &key(GATE),
                )
            })
        })?
        .value)
}

/// `ctx.policy_object("technical_approval", "automatic")`: `{source, digest, gate, mode}` of the
/// effective policy, plus `gate_lowering` while the newest adoption lowered a gate.
fn policy_object(ctx: &mut Context) -> Result<Value, Stop> {
    let effective = effective(ctx)?;
    let mut policy = Map::new();
    policy.insert("source".into(), py_getitem(&effective, &key("source"))?);
    policy.insert("digest".into(), py_getitem(&effective, &key("digest"))?);
    policy.insert("gate".into(), key(GATE));
    policy.insert("mode".into(), key("automatic"));
    let lowering = get(&effective, "gate_lowering")?;
    if py_truthy(&lowering) {
        let mut l = Map::new();
        l.insert("sha256".into(), py_getitem(&lowering, &key("sha256"))?);
        l.insert(
            "adopted_at".into(),
            py_getitem(&lowering, &key("adopted_at"))?,
        );
        let lowered = py_getitem(&lowering, &key("lowered"))?;
        l.insert("lowered".into(), Value::Array(py_iter(&lowered)?));
        policy.insert("gate_lowering".into(), Value::Object(l));
    }
    Ok(Value::Object(policy))
}

/// `_IMPLEMENTING_ENTRY_REMEDIES[cause].format(id=work_item_id)`: a cause outside the table is
/// the dict's `KeyError`.
fn entry_remedy(cause: &Value, id: &str) -> Result<String, Stop> {
    let Lit::Map(entries) = k::_IMPLEMENTING_ENTRY_REMEDIES else {
        unreachable!("_IMPLEMENTING_ENTRY_REMEDIES is a dict")
    };
    for (name, remedy) in entries {
        if let (Lit::Str(name), Lit::Str(remedy)) = (name, remedy) {
            if cause.as_str() == Some(name) {
                return Ok(remedy.replace("{id}", id));
            }
        }
    }
    Err(Error::builtin("KeyError", py_repr_value(cause)).into())
}

fn row_22(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let status = ctx
        .call("implementing_entry_status", None, |ctx| {
            let base = ctx.base_commit()?;
            implementing_entry_status(ctx.env.git, ctx.repo_root, &ctx.work_item, &base, "HEAD")
        })?
        .value;
    if py_truthy(&py_getitem(&status, &key("reachable"))?) {
        return Ok(None);
    }
    let cause = py_getitem(&status, &key("cause"))?;
    let remedy = entry_remedy(&cause, &id_text(ctx))?;
    let mut m = Match::new(
        "",
        format!(
            "the IMPLEMENTING entry condition fails: {}",
            py_str_value(&cause)
        ),
        Some(remedy),
    );
    m.code = cause;
    Ok(Some(m))
}

/// `_registry_completion(ctx)`: `(True, None)` for a registry-less item, else
/// `registry_completion_status(work_item, registry)`, memoized as the list `[terminal,
/// outstanding]` (the snapshot reads index 0).
fn registry_completion(ctx: &mut Context) -> Result<Value, Stop> {
    Ok(ctx
        .call("registry_completion_status", None, |ctx| {
            let registry = ctx.registry()?;
            if registry.is_null() {
                return Ok(json!([true, null]));
            }
            let (terminal, outstanding) = registry_completion_status(&ctx.work_item, &registry)?;
            Ok(json!([terminal, outstanding]))
        })?
        .value)
}

fn row_23(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if ctx.phase.as_str() != Some("IMPLEMENTING") {
        return Ok(None);
    }
    let completion = registry_completion(ctx)?;
    if py_truthy(&py_getitem(&completion, &Value::from(0))?) {
        return Ok(None);
    }
    let checkpoint_id = ctx
        .call("select_next_checkpoint", None, |ctx| {
            let registry = ctx.registry()?;
            Ok(select_next_checkpoint(&ctx.work_item, &registry)?.unwrap_or(Value::Null))
        })?
        .value;
    let mut m = Match::new(
        "checkpoint_outstanding",
        format!("checkpoint {} is next", py_str_value(&checkpoint_id)),
        None,
    );
    m.arguments.insert("checkpoint_id".into(), checkpoint_id);
    Ok(Some(m))
}

fn row_24(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "self_review_due",
        "every checkpoint is complete; self-review and the bundle are next",
        None,
    )))
}

fn row_25(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let current = current_i(ctx)?;
    if content_current(ctx, &current)?
        && py_eq(&get(&get(&fb(ctx)?, "fields")?, "status")?, &key("BLOCK"))
    {
        return Ok(Some(Match::new(
            "review_blocked",
            "a current BLOCK verdict: explicit user resolution required",
            None,
        )));
    }
    Ok(None)
}

fn row_25a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if ctx.phase.as_str() == Some("AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW")
        && !unrecorded_manual_verdict(ctx)?
    {
        return Ok(None);
    }
    let Some(error) = generation_refuses(ctx)?.error else {
        return Ok(None);
    };
    let remedy = format!(
        "run from the generating worktree; for an excluded-only commit past generation_head, \
         /recover-implementation-provenance {}",
        id_text(ctx)
    );
    Ok(Some(
        Match::new("bundle_generation_mismatch", error.message(), Some(remedy))
            .with_alternatives(vec![alt("implementation.recover_provenance")]),
    ))
}

/// The remedy of rows 25b and 30 for an unverified bundle.
fn regenerate_remedy(ctx: &Context) -> Result<String, Stop> {
    Ok(format!(
        "regenerate the implementation bundle ({})",
        ctx.regenerate_implementation_command()?
    ))
}

fn row_25b(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let result = ctx.call("verify_implementation_review_bundle", None, |ctx| {
        let content = WorktreeContent { git: ctx.env.git };
        let io = ReviewIo {
            content: &content,
            temp: ctx.env.temp,
        };
        let id = ctx.work_item_id.as_deref().unwrap_or_default();
        verify_implementation_review_bundle(ctx.repo_root, id, Some(ctx.state), &io)
    })?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let remedy = regenerate_remedy(ctx)?;
    Ok(Some(Match::new(
        "bundle_unverified",
        error.message(),
        Some(remedy),
    )))
}

fn row_26(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "local_review_due",
        "the implementation bundle awaits its local model review",
        None,
    )))
}

fn row_27(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if unrecorded_manual_verdict(ctx)? {
        return Ok(Some(Match::new(
            "manual_verdict_unrecorded",
            "a manual external verdict for the current content is unrecorded",
            None,
        )));
    }
    Ok(None)
}

fn row_28(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let mut m = Match::new(
        "awaiting_external_review",
        "awaiting the manual external implementation-review verdict",
        None,
    );
    m.satisfied_by = key("implementation_review_verdict");
    Ok(Some(m))
}

/// `_unmet(evaluation)`: the requirements whose `met` is falsy.
fn unmet(evaluation: &Value) -> Result<Vec<Value>, Stop> {
    let mut out = Vec::new();
    for r in py_iter(&py_getitem(evaluation, &key("requirements"))?)? {
        if !py_truthy(&py_getitem(&r, &key("met"))?) {
            out.push(r);
        }
    }
    Ok(out)
}

/// `_review_gate_unmet_remedy(ctx, "technical_approval", evaluation)`.
fn unmet_remedy(ctx: &Context, unmet: &[Value]) -> Result<String, Stop> {
    let id = id_text(ctx);
    let toggle = format!(
        "turn the implementation gate human (\"human_approval\": true in \
         docs/ai-workflow/GATE_POLICY.json, immediate) and run /approve-review implementation {id}"
    );
    let mut at_ingest = false;
    for r in unmet {
        at_ingest |= in_tuple(
            &py_getitem(r, &key("id"))?,
            k::_RECORDED_AT_INGEST_REQUIREMENTS,
        );
    }
    if !at_ingest {
        return Ok(format!("fix the unmet evidence, or {toggle}"));
    }
    Ok(format!(
        "{toggle}; or withdraw with /apply-implementation-review {id}, regenerate the bundle and \
         repeat both review stages (the withdrawn content is consumed). Adopting a policy is for \
         before the bundle is generated: its commit moves HEAD past the open bundle"
    ))
}

/// `_review_gate_row(ctx, "technical_approval", satisfiable=...)`: no match unless the technical
/// gate is automatic, its wrapper reachable and the evaluation's `satisfiable` the row's.
fn gate_row(ctx: &mut Context, satisfiable: bool) -> Result<Option<Match>, Stop> {
    let effective = effective(ctx)?;
    if gate_mode(&effective, &key(GATE), &ctx.gv)? != "automatic" {
        return Ok(None);
    }
    let gate = technical_gate(ctx)?;
    if !py_truthy(&py_getitem(&gate, &key("reachable"))?) {
        return Ok(None);
    }
    let evaluation = gate_evaluation(ctx)?;
    if !py_eq(
        &py_getitem(&evaluation, &key("satisfiable"))?,
        &Value::Bool(satisfiable),
    ) {
        return Ok(None);
    }
    let policy = policy_object(ctx)?;
    let mut m = if satisfiable {
        Match::new(
            "policy_satisfiable",
            "the technical approval gate is automatic and every requirement is met",
            None,
        )
    } else {
        let unmet = unmet(&evaluation)?;
        let mut parts = Vec::new();
        for r in &unmet {
            parts.push(format!(
                "{}: {}",
                py_str_value(&py_getitem(r, &key("id"))?),
                py_str_value(&py_getitem(r, &key("detail"))?)
            ));
        }
        let remedy = unmet_remedy(ctx, &unmet)?;
        Match::new(
            "gate_evidence_unmet",
            format!(
                "the automatic technical approval gate is not satisfiable: {}",
                parts.join("; ")
            ),
            Some(remedy),
        )
    };
    m.policy = Some(policy);
    Ok(Some(m))
}

fn row_28a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    gate_row(ctx, true)
}

fn row_28b(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    gate_row(ctx, false)
}

fn row_29(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let gate = technical_gate(ctx)?;
    if py_truthy(&py_getitem(&gate, &key("reachable"))?) {
        return Ok(Some(Match::new(
            "approval_gate_reachable",
            "the technical approval gate is reachable",
            None,
        )));
    }
    Ok(None)
}

fn row_30(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let gate = technical_gate(ctx)?;
    let cause = py_getitem(&gate, &key("cause"))?;
    let id = id_text(ctx);
    let (remedy, alternatives) = if py_eq(&cause, &key("bundle_unverified")) {
        (regenerate_remedy(ctx)?, Vec::new())
    } else if in_tuple(
        &cause,
        &[
            "bundle_generation_mismatch",
            "implementation_provenance_stale",
        ],
    ) {
        (
            format!(
                "for an excluded-only commit past generation_head, \
                 /recover-implementation-provenance {id}"
            ),
            vec![alt("implementation.recover_provenance")],
        )
    } else if in_tuple(&cause, &["review_blocked", "review_block_pinned"]) {
        (
            format!("the late-fix re-entry: /apply-implementation-review {id}"),
            vec![alt("implementation.apply_review")],
        )
    } else {
        (format!("resolve {}", py_str_value(&cause)), Vec::new())
    };
    let mut m = gate_blocked(&gate)?;
    m.remedy = Some(remedy);
    m.alternatives = alternatives;
    Ok(Some(m))
}
