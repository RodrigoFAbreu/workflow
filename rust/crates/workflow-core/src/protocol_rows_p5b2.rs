//! Slice P5b-2's catalogue rows of `workflow_protocol.py` (Workflow 2.29.22): the `REVISING_PLAN`
//! rows 7a (the reviewed bundle cannot be verified), 8 (a REVISE to apply), 8a (a REVISE that binds
//! to no round) and 9 (no applicable REVISE), lines 1268-1319, with their shared evaluation
//! `_apply_plan_round` (line 1245) and the `_Context.fb` accessor (line 958).
//!
//! Every condition call is native: `plan_review_publication_status` (through P5a's
//! [`Context::publication`]), `parse_review_feedback_header` (behind `fb`, with
//! `resolve_feedback_dir`), and the apply binding of slice P5b-1
//! (`assert_apply_plan_review_feedback`, `assert_apply_review_feedback_binding`). Nothing writes.

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::{Attr, WorkflowError};
use crate::feedback::parse_review_feedback_header;
use crate::fingerprint_io::resolve_feedback_dir;
use crate::protocol_constants as k;
use crate::protocol_next::{withdraw_alt, CallResult, Context, Match, Stop};
use crate::protocol_rows::RowFn;
use crate::pure_state::apply_binding::{
    assert_apply_plan_review_feedback, assert_apply_review_feedback_binding,
};
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::py_get;
use crate::pyfmt::os::{path_text, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_eq, py_repr_value, py_str_value, py_truthy};
use crate::wferr::Error;

/// The rows of this slice, by id.
pub const ROWS: &[(&str, RowFn)] = &[("7a", row_7a), ("8", row_8), ("8a", row_8a), ("9", row_9)];

/// `_apply_plan_round(ctx)`'s `{"fb", "mode", "binding"}`: `mode` is `None` (`null`) when the
/// acceptance refuses or there is no feedback, and `binding` the binding call's result in
/// `"bundle"` mode.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanRound {
    pub fb: Value,
    pub mode: Value,
    pub binding: Option<CallResult>,
}

impl Context<'_> {
    /// `ctx.fb()`: the verdict parser over the item's `REVIEW_FEEDBACK.md`, resolved by
    /// `resolve_feedback_dir`, as `{"path", "text", "fields", "present"}` (memoized under the
    /// parser's name; the row declares no class for it, so any Workflow exception refuses).
    pub fn fb(&mut self) -> Result<Value, Stop> {
        Ok(self
            .call(k::_PARSER, None, |ctx| {
                feedback_view(
                    ctx.repo_root,
                    ctx.work_item_id.as_deref().unwrap_or_default(),
                )
            })?
            .value)
    }
}

/// The thunk of `fb`: `resolve_feedback_dir(repo_root, id) / REVIEW_FEEDBACK_FILE`, read with
/// `read_text()` (an absent file is `None`; any other `OSError` or a decode error propagates),
/// parsed by `parse_review_feedback_header`; `present` when the text exists and its `Work item:` is
/// absent or names the item.
fn feedback_view(repo_root: &Path, work_item_id: &str) -> Result<Value, Error> {
    let path = py_join(
        &resolve_feedback_dir(repo_root, work_item_id)?,
        Path::new(k::REVIEW_FEEDBACK_FILE),
    );
    let full = py_join(repo_root, &path);
    let text = match read_text(&full) {
        Ok(text) => Some(text),
        Err(ReadTextFail::Os(fail)) => {
            let exc = fail.exception(&full);
            if exc.class() != "FileNotFoundError" {
                return Err(Error::Workflow(exc));
            }
            None
        }
        Err(ReadTextFail::Decode(e)) => return Err(e.into()),
    };
    let fields: Map<String, Value> = match &text {
        Some(t) => parse_review_feedback_header(t)
            .into_iter()
            .map(|(name, v)| (name.to_owned(), v.map_or(Value::Null, Value::String)))
            .collect(),
        None => Map::new(),
    };
    let present = text.is_some()
        && match fields.get("work_item") {
            None | Some(Value::Null) => true,
            Some(named) => py_eq(named, &Value::from(work_item_id)),
        };
    let mut out = Map::new();
    out.insert("path".into(), Value::String(path_text(&path)));
    out.insert("text".into(), text.map_or(Value::Null, Value::String));
    out.insert("fields".into(), Value::Object(fields));
    out.insert("present".into(), Value::Bool(present));
    Ok(Value::Object(out))
}

/// `_apply_plan_round(ctx)`: rows 7a, 8, 8a and 9's shared evaluation of `/apply-plan-review`'s
/// step-1 acceptance: the publication status, the feedback, the acceptance, and in `"bundle"` mode
/// the binding (each call through the current row's declared entries, so a later row reuses the
/// memo and reclassifies a raised error by its own declarations).
pub fn apply_plan_round(ctx: &mut Context) -> Result<PlanRound, Stop> {
    let publication = ctx.publication()?.value;
    let fb = ctx.fb()?;
    let mut outcome = PlanRound {
        fb: fb.clone(),
        mode: Value::Null,
        binding: None,
    };
    let text = match py_getitem(&fb, &Value::from("text"))? {
        Value::Null => return Ok(outcome),
        Value::String(text) => text,
        other => unreachable!("fb's text is a str or None, not {other}"),
    };
    let accepted = ctx.call("assert_apply_plan_review_feedback", None, |ctx| {
        let status = py_getitem(&publication, &Value::from("status"))?;
        let id = ctx.work_item_id.as_deref().unwrap_or_default();
        assert_apply_plan_review_feedback(&ctx.work_item, id, &text, &status)
            .map(Value::from)
            .map_err(Error::Workflow)
    })?;
    if !accepted.ok() {
        return Ok(outcome);
    }
    outcome.mode = accepted.value.clone();
    if accepted.value.as_str() == Some("bundle") {
        outcome.binding = Some(
            ctx.call("assert_apply_review_feedback_binding", None, |ctx| {
                let id = ctx.work_item_id.as_deref().unwrap_or_default();
                assert_apply_review_feedback_binding(
                    ctx.repo_root,
                    &ctx.work_item,
                    id,
                    &Value::from("plan"),
                    &text,
                )
                .map_err(Error::Workflow)
            })?,
        );
    }
    Ok(outcome)
}

/// A refused binding whose class this row declares as a guard: the error.
fn guard_error(binding: &Option<CallResult>) -> Option<&Error> {
    match binding {
        Some(CallResult {
            error: Some(error),
            kind: Some("guard"),
            ..
        }) => Some(error),
        _ => None,
    }
}

/// `getattr(exc, name, None)` of the two attributes the binding sets: a `str` or `None`.
fn attr_value(error: &Error, name: &str) -> Value {
    match error.attr(name) {
        Some(Attr::Str(s)) | Some(Attr::OptStr(Some(s))) => Value::String(s.clone()),
        _ => Value::Null,
    }
}

/// `value or 'absent'`.
fn or_absent(value: Value) -> Value {
    if py_truthy(&value) {
        value
    } else {
        Value::from("absent")
    }
}

fn field(fields: &Value, name: &str) -> Result<Value, WorkflowError> {
    Ok(py_get(fields, name)?.cloned().unwrap_or(Value::Null))
}

/// Row 7a: the binding refused with a guard class (the reviewed bundle is missing or not the
/// manifest's): blocked, with a withdrawal.
fn row_7a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let outcome = apply_plan_round(ctx)?;
    let Some(error) = guard_error(&outcome.binding) else {
        return Ok(None);
    };
    let id = py_str_value(&ctx.work_item_id_value());
    Ok(Some(
        Match::new(
            "bundle_unverified",
            format!("{}: {}", error.class_name(), error.message()),
            Some(format!(
                "run from the worktree that holds the reviewed plan bundle, or restore its \
                 .ai-review/{id}/current/; or withdraw with /milestone-plan {id}"
            )),
        )
        .with_alternatives(vec![withdraw_alt()]),
    ))
}

/// Row 8: the acceptance answered `"durable"`, or the binding bound the REVISE.
fn row_8(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let outcome = apply_plan_round(ctx)?;
    if outcome.mode.as_str() == Some("durable") {
        return Ok(Some(Match::new(
            "review_feedback_to_apply",
            "the recorded REVISE is bound to the consumed content",
            None,
        )));
    }
    if let Some(binding) = outcome.binding.as_ref().filter(|b| b.ok()) {
        let advisory = field(&binding.value, "advisory")?;
        let by = py_getitem(&binding.value, &Value::from("binding"))?;
        let mut text = format!("the REVISE binds by {}", py_str_value(&by));
        if py_truthy(&advisory) {
            text.push_str(&format!(" ({})", py_str_value(&advisory)));
        }
        return Ok(Some(Match::new("review_feedback_to_apply", text, None)));
    }
    Ok(None)
}

/// Row 8a: the bundle binding refused with a binding-field class (row 8a declares them as guards)
/// and the feedback names this item: the REVISE binds to no round.
fn row_8a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let outcome = apply_plan_round(ctx)?;
    let fields = py_getitem(&outcome.fb, &Value::from("fields"))?;
    let Some(error) = guard_error(&outcome.binding) else {
        return Ok(None);
    };
    let id = ctx.work_item_id_value();
    if !py_eq(&attr_value(error, "binding"), &Value::from("bundle"))
        || !py_eq(&field(&fields, "work_item")?, &id)
    {
        return Ok(None);
    }
    let expected_bundle = attr_value(error, "bundle_id");
    let base = ctx.base_commit()?;
    let text = format!(
        "the REVISE cannot be bound to a round: it states no review_content_id the content binding \
         can use, and its bundle fields do not name the reviewed bundle ({}: {}). Expected Reviewed \
         bundle ID {}, Reviewed base commit {}, Work item {}; the verdict states {}, {}, {}",
        error.class_name(),
        error.message(),
        py_repr_value(&expected_bundle),
        py_repr_value(&base),
        py_repr_value(&id),
        py_repr_value(&or_absent(field(&fields, "reviewed_bundle_id")?)),
        py_repr_value(&or_absent(field(&fields, "reviewed_base_commit")?)),
        py_repr_value(&or_absent(field(&fields, "work_item")?)),
    );
    let remedy = format!(
        "obtain a verdict for the reviewed bundle from its reviewer, stating this round's \
         review_content_id or the three binding fields as the reviewer saw them; a verdict's binding \
         fields attest to what its reviewer reviewed. Or discard it knowingly: /milestone-plan {}",
        py_str_value(&id)
    );
    Ok(Some(
        Match::new("review_feedback_unbound", text, Some(remedy))
            .with_alternatives(vec![withdraw_alt()]),
    ))
}

/// Row 9 (unconditional): no applicable REVISE.
fn row_9(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "plan_needs_authoring",
        "no applicable REVISE: a withdrawal, an absent feedback file, or a verdict of another round",
        None,
    )))
}
