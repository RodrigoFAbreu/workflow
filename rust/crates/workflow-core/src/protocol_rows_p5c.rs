//! Slice P5c's catalogue rows of `workflow_protocol.py` (Workflow 2.29.22, lines 958-1084,
//! 1322-1384 and 1736-1783): the two-stage plan-review rows 10 (a blocking publication status), 11
//! (a current `BLOCK`), 11a (the generation check), 12 (the local review), 13 and 14 (the manual
//! review), 14a and 14b (the automatic plan gate), 15 and 16 (the plan approval gate).
//!
//! Also the `_Context` accessors these rows read, which later slices share: `P()`
//! ([`Context::fresh_content_id`]), `fb()` ([`Context::fb`]), `content_current`,
//! `unrecorded_manual_verdict("plan")`, `generation_refuses("plan")`, `plan_gate`, `effective`,
//! `gate_mode`, `gate_evaluation` and `policy_object`. `_review_gate_row` is ported for the plan
//! gate only: slice P5e adds the technical gate (`technical_gate`) for rows 28a and 28b.

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint::validate_work_item_id;
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_git::assert_local_generation_matches;
use crate::fingerprint_io::{resolve_bundle_dir, resolve_feedback_dir};
use crate::gate_policy_evidence::gate_mode;
use crate::gate_policy_evidence_git::evaluate_gate;
use crate::gate_policy_history::effective_policy;
use crate::git_transitions_5f_policy::{
    plan_approval_gate_status, with_gp, NativeReviewGateStatus,
};
use crate::protocol_constants as k;
use crate::protocol_next::{gate_blocked, withdraw_alt, CallResult, Context, Match, Stop};
use crate::protocol_rows::RowFn;
use crate::pure_state::validate_leaf::{
    normalize_plan_review_stage_key, normalize_plan_review_stages,
};
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::{py_get, py_iter};
use crate::pyfmt::os::{path_text, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_eq, py_lower, py_str_value, py_truthy};
use crate::wferr::Error;

/// The rows of this slice, by id.
pub const ROWS: &[(&str, RowFn)] = &[
    ("10", row_10),
    ("11", row_11),
    ("11a", row_11a),
    ("12", row_12),
    ("13", row_13),
    ("14", row_14),
    ("14a", row_14a),
    ("14b", row_14b),
    ("15", row_15),
    ("16", row_16),
];

const PLAN_GATE: &str = "plan_approval";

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

/// `text = (repo_root / path).read_text()` under `except FileNotFoundError: text = None`: any
/// `FileNotFoundError` (`ENOENT`, from `open()` or from `read()`) is `None`; every other `OSError`
/// and the `UnicodeDecodeError` are raised.
fn feedback_text(read: Result<String, ReadTextFail>, full: &Path) -> Result<Option<String>, Error> {
    match read {
        Ok(text) => Ok(Some(text)),
        Err(ReadTextFail::Os(f)) if f.err.raw_os_error() == Some(2) => Ok(None),
        Err(ReadTextFail::Os(f)) => Err(Error::Workflow(f.exception(full))),
        Err(ReadTextFail::Decode(e)) => Err(Error::builtin("UnicodeDecodeError", e.to_string())),
    }
}

impl Context<'_> {
    fn id_text(&self) -> String {
        py_str_value(&self.work_item_id_value())
    }

    /// `ctx.work_item_id` as the `str` `resolve_feedback_dir` and `resolve_bundle_dir` take.
    /// Python hands them a `None` id (an evaluation with no item) as it is, and the first
    /// statement of each, `validate_work_item_id`, refuses it: `InvalidWorkItemIdError(None)`.
    pub(crate) fn resolver_id(&self) -> Result<&str, WorkflowError> {
        match self.work_item_id.as_deref() {
            Some(id) => Ok(id),
            None => Err(validate_work_item_id(&Value::Null)
                .expect_err("`validate_work_item_id` refuses a value that is not a `str`")),
        }
    }

    /// `ctx.P()`: `publication().value.get("fresh_review_content_id")`.
    pub fn fresh_content_id(&mut self) -> Result<Value, Stop> {
        let publication = self.publication()?.value;
        get(&publication, "fresh_review_content_id")
    }

    /// `ctx.fb()`: the verdict parser over the item's `REVIEW_FEEDBACK.md` (resolved by
    /// `resolve_feedback_dir`), memoized as `{"path", "text", "fields", "present"}`. An absent file
    /// (`FileNotFoundError`, [`feedback_text`]) is `text: null` and no fields; `present` is false
    /// for an absent file or one whose `Work item:` names another item. A `None` id is handed to
    /// `resolve_feedback_dir` as it is ([`Context::resolver_id`]). The one accessor of every slice
    /// (P5b-2, P5c, P5d, P5e).
    pub fn fb(&mut self) -> Result<Value, Stop> {
        Ok(self
            .call(k::_PARSER, None, |ctx| {
                let id = ctx.resolver_id()?;
                let dir = resolve_feedback_dir(ctx.repo_root, id).map_err(Error::Workflow)?;
                let path = py_join(&dir, Path::new(k::REVIEW_FEEDBACK_FILE));
                let full = py_join(ctx.repo_root, &path);
                let text = feedback_text(read_text(&full), &full)?;
                let mut fields = Map::new();
                if let Some(text) = &text {
                    for (name, value) in crate::feedback::parse_review_feedback_header(text) {
                        fields.insert(name.to_owned(), value.map_or(Value::Null, Value::String));
                    }
                }
                let named = fields.get("work_item").cloned().unwrap_or(Value::Null);
                let present = text.is_some() && (named.is_null() || named.as_str() == Some(id));
                let mut out = Map::new();
                out.insert("path".into(), Value::String(path_text(&path)));
                out.insert("text".into(), text.map_or(Value::Null, Value::String));
                out.insert("fields".into(), Value::Object(fields));
                out.insert("present".into(), Value::Bool(present));
                Ok(Value::Object(out))
            })?
            .value)
    }

    /// `ctx.content_current(current_id)`: fb is present and its `review_content_id` equals
    /// `current_id` (not `None`).
    pub fn content_current(&mut self, current_id: &Value) -> Result<bool, Stop> {
        let fb = self.fb()?;
        let fields = get(&fb, "fields")?;
        Ok(py_truthy(&get(&fb, "present")?)
            && !current_id.is_null()
            && py_eq(&get(&fields, "review_content_id")?, current_id))
    }

    /// `ctx.unrecorded_manual_verdict("plan")`: fb is current, its role normalizes to
    /// `MANUAL_EXTERNAL_PLAN_REVIEW`, its status is `APPROVE` or `REVISE`, and the ledger records
    /// no manual stage for the current content.
    pub fn unrecorded_manual_plan_verdict(&mut self) -> Result<bool, Stop> {
        let current_id = self.fresh_content_id()?;
        let raw = get(&self.work_item, "plan_review_stages")?;
        let stages = if py_truthy(&raw) {
            normalize_plan_review_stages(&raw)?
        } else {
            Value::Object(Map::new())
        };
        if !self.content_current(&current_id)? {
            return Ok(false);
        }
        let fields = get(&self.fb()?, "fields")?;
        let role = get(&fields, "reviewer_role")?;
        let manual = key(crate::constants::MANUAL_EXTERNAL_PLAN_REVIEW);
        if role.is_null()
            || normalize_plan_review_stage_key(&role) != manual
            || !in_tuple(&get(&fields, "status")?, &["APPROVE", "REVISE"])
        {
            return Ok(false);
        }
        let recorded = py_eq(&get(&stages, "review_content_id")?, &current_id)
            && !get(&stages, crate::constants::MANUAL_EXTERNAL_PLAN_REVIEW)?.is_null();
        Ok(!recorded)
    }

    /// `ctx.generation_refuses("plan")`: `assert_local_generation_matches` over the plan bundle's
    /// `MANIFEST.md` (memoized under the key `"plan"`). The bundle directory is resolved before
    /// the call, outside it.
    pub fn plan_generation_refuses(&mut self) -> Result<CallResult, Stop> {
        let bundle_dir = resolve_bundle_dir(self.repo_root, self.resolver_id()?, Some("plan"))?;
        let manifest = py_join(
            &py_join(self.repo_root, &bundle_dir),
            Path::new(MANIFEST_FILENAME),
        );
        self.call("assert_local_generation_matches", Some("plan"), |ctx| {
            assert_local_generation_matches(
                ctx.env.git,
                ctx.repo_root,
                &path_text(&manifest),
                false,
            )
            .map(|()| Value::Null)
        })
    }

    /// `ctx.plan_gate()`: `plan_approval_gate_status(repo_root, state, work_item_id)`.
    pub fn plan_gate(&mut self) -> Result<Value, Stop> {
        Ok(self
            .call("plan_approval_gate_status", None, |ctx| {
                plan_approval_gate_status(
                    ctx.env.git,
                    ctx.env.temp,
                    ctx.repo_root,
                    ctx.state,
                    &ctx.work_item_id_value(),
                )
            })?
            .value)
    }

    /// `ctx.effective()`: `effective_policy(repo_root, state)`.
    pub fn effective(&mut self) -> Result<Value, Stop> {
        Ok(self
            .call("effective_policy", None, |ctx| {
                with_gp(ctx.env.git, |cx| {
                    effective_policy(cx, ctx.repo_root, ctx.state, false)
                })
            })?
            .value)
    }

    /// `ctx.gate_mode(gate_id)`: `gate_mode(self.effective(), gate_id, self.gv)`, outside a
    /// condition call.
    pub fn gate_mode(&mut self, gate_id: &str) -> Result<String, Stop> {
        let effective = self.effective()?;
        Ok(gate_mode(&effective, &key(gate_id), &self.gv)?)
    }

    /// `ctx.gate_evaluation(gate_id)`: `evaluate_gate(...)`, memoized under the gate id.
    pub fn gate_evaluation(&mut self, gate_id: &str) -> Result<Value, Stop> {
        Ok(self
            .call("evaluate_gate", Some(gate_id), |ctx| {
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
                        &key(gate_id),
                    )
                })
            })?
            .value)
    }

    /// `ctx.policy_object(gate_id, mode)`: `{source, digest, gate, mode}` of the effective
    /// policy, plus `gate_lowering` while the newest adoption lowered a gate.
    pub fn policy_object(&mut self, gate_id: &str, mode: &str) -> Result<Value, Stop> {
        let effective = self.effective()?;
        let mut policy = Map::new();
        policy.insert("source".into(), py_getitem(&effective, &key("source"))?);
        policy.insert("digest".into(), py_getitem(&effective, &key("digest"))?);
        policy.insert("gate".into(), key(gate_id));
        policy.insert("mode".into(), key(mode));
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
}

fn row_10(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let publication = ctx.publication()?.value;
    let status = py_getitem(&publication, &key("status"))?;
    if !in_tuple(&status, k::_PUBLICATION_BLOCKING_STATUSES) {
        return Ok(None);
    }
    // a blocking status is one of the three `str`s; the native function's `detail` and `remedy`
    // are `str`s too
    let status_text = py_str_value(&status);
    let detail = get(&publication, "detail")?;
    let text = if py_truthy(&detail) {
        py_str_value(&detail)
    } else {
        status_text.clone()
    };
    let remedy = match py_getitem(&publication, &key("remedy"))? {
        Value::Null => None,
        other => Some(py_str_value(&other)),
    };
    Ok(Some(
        Match::new(&py_lower(&status_text), text, remedy).with_alternatives(vec![withdraw_alt()]),
    ))
}

fn row_11(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let current = ctx.fresh_content_id()?;
    if ctx.content_current(&current)? {
        let fields = get(&ctx.fb()?, "fields")?;
        if py_eq(&get(&fields, "status")?, &key("BLOCK")) {
            return Ok(Some(
                Match::new(
                    "review_blocked",
                    "a current BLOCK verdict: explicit user resolution required",
                    None,
                )
                .with_alternatives(vec![withdraw_alt()]),
            ));
        }
    }
    Ok(None)
}

fn row_11a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if ctx.phase.as_str() == Some("AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW")
        && !ctx.unrecorded_manual_plan_verdict()?
    {
        return Ok(None);
    }
    let result = ctx.plan_generation_refuses()?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let id = ctx.id_text();
    let remedy = format!(
        "run from the generating worktree, or regenerate the plan bundle at the current HEAD \
         (./scripts/prepare-ai-review.sh {} plan {id}; a wrapper-only regeneration keeps the \
         binding); or withdraw with /milestone-plan {id}",
        py_str_value(&ctx.base_commit()?)
    );
    Ok(Some(
        Match::new("bundle_generation_mismatch", error.message(), Some(remedy))
            .with_alternatives(vec![withdraw_alt()]),
    ))
}

fn row_12(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "local_review_due",
        "the bound plan bundle awaits its local model review",
        None,
    )))
}

fn row_13(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if ctx.unrecorded_manual_plan_verdict()? {
        return Ok(Some(Match::new(
            "manual_verdict_unrecorded",
            "a manual external verdict for the current content is unrecorded",
            None,
        )));
    }
    Ok(None)
}

fn row_14(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let mut m = Match::new(
        "awaiting_external_review",
        "awaiting the manual external plan-review verdict",
        None,
    );
    m.satisfied_by = key("plan_review_verdict");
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

/// `_review_gate_unmet_remedy(ctx, "plan_approval", evaluation)`.
fn plan_gate_unmet_remedy(ctx: &Context, unmet: &[Value]) -> Result<String, Stop> {
    let id = ctx.id_text();
    let toggle = format!(
        "turn the plan gate human (\"human_approval\": true in docs/ai-workflow/GATE_POLICY.json, \
         immediate) and run /approve-review plan {id}"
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
        "{toggle}; or withdraw with /milestone-plan {id}, regenerate the bundle and repeat both \
         review stages (the withdrawn content is consumed). Adopting a policy is for before the \
         bundle is generated: its commit moves HEAD past the open bundle"
    ))
}

/// `_review_gate_row(ctx, "plan_approval", satisfiable=...)`: no match unless the plan gate is
/// automatic, its wrapper reachable and the evaluation's `satisfiable` the row's.
fn plan_gate_row(ctx: &mut Context, satisfiable: bool) -> Result<Option<Match>, Stop> {
    if ctx.gate_mode(PLAN_GATE)? != "automatic" {
        return Ok(None);
    }
    let gate = ctx.plan_gate()?;
    if !py_truthy(&py_getitem(&gate, &key("reachable"))?) {
        return Ok(None);
    }
    let evaluation = ctx.gate_evaluation(PLAN_GATE)?;
    if !py_eq(
        &py_getitem(&evaluation, &key("satisfiable"))?,
        &Value::Bool(satisfiable),
    ) {
        return Ok(None);
    }
    let policy = ctx.policy_object(PLAN_GATE, "automatic")?;
    let mut m = if satisfiable {
        Match::new(
            "policy_satisfiable",
            "the plan approval gate is automatic and every requirement is met",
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
        let remedy = plan_gate_unmet_remedy(ctx, &unmet)?;
        Match::new(
            "gate_evidence_unmet",
            format!(
                "the automatic plan approval gate is not satisfiable: {}",
                parts.join("; ")
            ),
            Some(remedy),
        )
    };
    m.policy = Some(policy);
    Ok(Some(m))
}

fn row_14a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    plan_gate_row(ctx, true)
}

fn row_14b(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    plan_gate_row(ctx, false)
}

fn row_15(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let gate = ctx.plan_gate()?;
    if py_truthy(&py_getitem(&gate, &key("reachable"))?) {
        return Ok(Some(Match::new(
            "approval_gate_reachable",
            "the plan approval gate is reachable",
            None,
        )));
    }
    Ok(None)
}

fn row_16(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let gate = ctx.plan_gate()?;
    let cause = py_getitem(&gate, &key("cause"))?;
    let remedy = format!(
        "resolve {}, or withdraw with /milestone-plan {}",
        py_str_value(&cause),
        ctx.id_text()
    );
    let mut m = gate_blocked(&gate)?;
    m.remedy = Some(remedy);
    m.alternatives = vec![withdraw_alt()];
    Ok(Some(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyfmt::os::ReadFail;

    fn os(errno: i32, at_open: bool) -> Result<String, ReadTextFail> {
        Err(ReadTextFail::Os(ReadFail {
            err: std::io::Error::from_raw_os_error(errno),
            at_open,
        }))
    }

    #[test]
    fn feedback_text_is_none_for_a_file_not_found_at_open_or_at_read() {
        let full = Path::new("/r/REVIEW_FEEDBACK.md");
        assert_eq!(
            feedback_text(Ok("x".into()), full).unwrap(),
            Some("x".into())
        );
        // `open()` and `read()` both raise `FileNotFoundError` for `ENOENT`
        assert_eq!(feedback_text(os(2, true), full).unwrap(), None);
        assert_eq!(feedback_text(os(2, false), full).unwrap(), None);
        // any other `OSError` is raised, with the filename only for `open()`
        let e = feedback_text(os(13, true), full).unwrap_err();
        assert_eq!(e.class_name(), "PermissionError");
        assert_eq!(
            e.message(),
            "[Errno 13] Permission denied: '/r/REVIEW_FEEDBACK.md'"
        );
        let e = feedback_text(os(5, false), full).unwrap_err();
        assert_eq!(e.class_name(), "OSError");
        assert_eq!(e.message(), "[Errno 5] Input/output error");
    }
}
