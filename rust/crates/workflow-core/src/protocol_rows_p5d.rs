//! Slice P5d's catalogue rows of `workflow_protocol.py` (Workflow 2.29.22): the `"1"` external
//! plan review (rows 16a, 17, 18, 19, 20, 20a, 21; lines 1386-1444), the `"1"`/`"2.1"` external
//! implementation review rows 30a, 31, 31a and 32 (lines 1554-1593) and `APPLYING_REVIEW_FEEDBACK`
//! (rows 35a and 36, lines 1617-1641), with the accessors `_Context.B` and
//! `_Context.bundle_binding_accepts` (lines 995-1013) and the `_v1_*` helpers.
//!
//! Every condition call is native: `parse_review_feedback_header` (slice P5c's [`Context::fb`]),
//! `compute_bundle_id`, `assert_feedback_matches_bundle`, `is_technical_review_block_pinned`,
//! `plan_approval_gate_status` (P5c's [`Context::plan_gate`]), `technical_approval_gate_status`
//! (slice P5e's `technical_gate`, rows 33, 34 and 35) and the apply binding of slice P5b-1
//! (`assert_apply_review_feedback_binding`). Nothing writes.

use serde_json::{Map, Value};

use crate::feedback::{assert_feedback_matches_bundle_value, parse_review_feedback_binding_fields};
use crate::fingerprint_io::resolve_bundle_dir;
use crate::fingerprint_manifest::compute_bundle_id;
use crate::protocol_constants as k;
use crate::protocol_next::{alt, gate_blocked, CallResult, Context, Match, Stop};
use crate::protocol_rows::RowFn;
use crate::protocol_rows_p5e::technical_gate;
use crate::pure_state::apply_binding::assert_apply_review_feedback_binding;
use crate::pure_state::gate_reach::is_technical_review_block_pinned;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::py_get;
use crate::pyfmt::os::py_join;
use crate::pyfmt::{py_eq, py_repr_value, py_str_value, py_truthy};
use crate::wferr::Error;

/// The rows of this slice, by id.
pub const ROWS: &[(&str, RowFn)] = &[
    ("16a", row_16a),
    ("17", row_17),
    ("18", row_18),
    ("19", row_19),
    ("20", row_20),
    ("20a", row_20a),
    ("21", row_21),
    ("30a", row_30a),
    ("31", row_31),
    ("31a", row_31a),
    ("32", row_32),
    ("33", row_33),
    ("34", row_34),
    ("35", row_35),
    ("35a", row_35a),
    ("36", row_36),
];

fn key(name: &str) -> Value {
    Value::String(name.to_owned())
}

/// `fb[name]`.
fn item(fb: &Value, name: &str) -> Result<Value, Stop> {
    Ok(py_getitem(fb, &key(name))?)
}

/// `fb["fields"].get(name)`.
fn field(fb: &Value, name: &str) -> Result<Value, Stop> {
    let fields = item(fb, "fields")?;
    Ok(py_get(&fields, name)?.cloned().unwrap_or(Value::Null))
}

/// `fb["fields"].get("status") == status`.
fn status_is(fb: &Value, status: &str) -> Result<bool, Stop> {
    Ok(py_eq(&field(fb, "status")?, &key(status)))
}

impl Context<'_> {
    /// `ctx.B(stage)`: `compute_bundle_id(repo_root / bundle_dir)[0]`, memoized under the stage;
    /// the bundle directory (`resolve_bundle_dir`, `stage="plan"` for `"plan"`, the compatibility
    /// rule for any other stage) is resolved before the call, outside it.
    /// A `None` id (an evaluation with no item) is handed to the resolver as Python does, through
    /// slice P5c's `resolver_id`: `InvalidWorkItemIdError` (`str` `None`), raised outside the call.
    pub fn bundle(&mut self, stage: &str) -> Result<CallResult, Stop> {
        let id = self.resolver_id()?.to_owned();
        let bundle_dir = if stage == "plan" {
            resolve_bundle_dir(self.repo_root, &id, Some("plan"))?
        } else {
            resolve_bundle_dir(self.repo_root, &id, None)?
        };
        self.call(k::_B, Some(stage), |ctx| {
            compute_bundle_id(&py_join(ctx.repo_root, &bundle_dir), None)
                .map(|(digest, _)| Value::String(digest))
                .map_err(Error::Workflow)
        })
    }

    /// `ctx.bundle_binding_accepts(stage)`: fb is present, **B** computes, and
    /// `assert_feedback_matches_bundle` accepts fb's binding fields against **B**, the item's
    /// `base_commit` (subscripted inside the call) and its id.
    pub fn bundle_binding_accepts(&mut self, stage: &str) -> Result<bool, Stop> {
        let fb = self.fb()?;
        if !py_truthy(&item(&fb, "present")?) {
            return Ok(false);
        }
        let bundle = self.bundle(stage)?;
        if !bundle.ok() {
            return Ok(false);
        }
        let text = item(&fb, "text")?;
        let result = self.call("assert_feedback_matches_bundle", None, |ctx| {
            let fields = parse_review_feedback_binding_fields(text.as_str().unwrap_or_default());
            let bundle_id = bundle.value.as_str().unwrap_or_default();
            let base = ctx.base_commit()?;
            let id = ctx.work_item_id.as_deref().unwrap_or_default();
            assert_feedback_matches_bundle_value(&fields.to_value(), bundle_id, &base, id)
                .map(|()| Value::Null)
                .map_err(Error::Workflow)
        })?;
        Ok(result.ok())
    }
}

/// `_v1_plan_fb(ctx)`: `(ctx.fb(), ctx.bundle_binding_accepts("plan"))`.
pub fn v1_plan_fb(ctx: &mut Context) -> Result<(Value, bool), Stop> {
    let fb = ctx.fb()?;
    let current = ctx.bundle_binding_accepts("plan")?;
    Ok((fb, current))
}

/// `_v1_implementation_fb(ctx)`: `(ctx.fb(), ctx.bundle_binding_accepts("implementation"))`.
pub fn v1_implementation_fb(ctx: &mut Context) -> Result<(Value, bool), Stop> {
    let fb = ctx.fb()?;
    let current = ctx.bundle_binding_accepts("implementation")?;
    Ok((fb, current))
}

/// `_v1_applied_revise(fb, current)`: fb is present, not current, and its status is `REVISE`.
pub fn v1_applied_revise(fb: &Value, current: bool) -> Result<bool, Stop> {
    Ok(py_truthy(&item(fb, "present")?) && !current && status_is(fb, "REVISE")?)
}

/// `_v1_pinned(ctx)`: `is_technical_review_block_pinned(work_item, B("implementation").value)`.
pub fn v1_pinned(ctx: &mut Context) -> Result<Value, Stop> {
    let bundle_id = ctx.bundle("implementation")?.value;
    Ok(ctx
        .call("is_technical_review_block_pinned", None, |ctx| {
            is_technical_review_block_pinned(&ctx.work_item, &bundle_id)
                .map(Value::Bool)
                .map_err(Error::Workflow)
        })?
        .value)
}

/// Row 16a: the plan bundle does not compute (a missing `MANIFEST.md`).
fn row_16a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let result = ctx.bundle("plan")?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let remedy = format!(
        "regenerate the plan bundle (./scripts/prepare-ai-review.sh {} plan {})",
        py_str_value(&ctx.base_commit()?),
        py_str_value(&ctx.work_item_id_value())
    );
    Ok(Some(Match::new(
        "bundle_unverified",
        error.message(),
        Some(remedy),
    )))
}

/// Row 17: a current `BLOCK`.
fn row_17(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_plan_fb(ctx)?;
    if current && status_is(&fb, "BLOCK")? {
        return Ok(Some(Match::new(
            "review_blocked",
            "a current BLOCK verdict, applied by /apply-plan-review for a \"1\" item",
            None,
        )));
    }
    Ok(None)
}

/// Row 18: a current `REVISE`.
fn row_18(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_plan_fb(ctx)?;
    if current && status_is(&fb, "REVISE")? {
        return Ok(Some(Match::new(
            "review_feedback_to_apply",
            "a current REVISE verdict",
            None,
        )));
    }
    Ok(None)
}

/// `ctx.plan_gate()["reachable"]`, truth-tested.
fn plan_gate_reachable(ctx: &mut Context) -> Result<bool, Stop> {
    let gate = ctx.plan_gate()?;
    Ok(py_truthy(&item(&gate, "reachable")?))
}

/// `_alt("plan.review.external", satisfied_by="plan_review_verdict")`.
fn external_review_alt() -> (&'static str, Map<String, Value>) {
    let (id, mut extra) = alt("plan.review.external");
    extra.insert("satisfied_by".into(), key("plan_review_verdict"));
    (id, extra)
}

/// Row 19: a current `APPROVE` and a reachable plan gate.
fn row_19(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_plan_fb(ctx)?;
    if current && status_is(&fb, "APPROVE")? && plan_gate_reachable(ctx)? {
        return Ok(Some(Match::new(
            "approval_gate_reachable",
            "a current APPROVE verdict; the plan approval gate is reachable",
            None,
        )));
    }
    Ok(None)
}

/// Row 20: an applied `REVISE` (the bundle was regenerated) and a reachable plan gate.
fn row_20(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_plan_fb(ctx)?;
    if v1_applied_revise(&fb, current)? && plan_gate_reachable(ctx)? {
        return Ok(Some(
            Match::new(
                "revise_applied",
                "the REVISE was applied (the plan bundle was regenerated); approval resolves the \
                 basis as USER_OVERRIDE",
                None,
            )
            .with_alternatives(vec![external_review_alt()]),
        ));
    }
    Ok(None)
}

/// Row 20a: a current `APPROVE` or an applied `REVISE` with the plan gate unreachable.
fn row_20a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_plan_fb(ctx)?;
    if (current && status_is(&fb, "APPROVE")?) || v1_applied_revise(&fb, current)? {
        let gate = ctx.plan_gate()?;
        let remedy = format!(
            "resolve {}, or obtain another external round",
            py_str_value(&item(&gate, "cause")?)
        );
        let mut m = gate_blocked(&gate)?;
        m.remedy = Some(remedy);
        return Ok(Some(m.with_alternatives(vec![external_review_alt()])));
    }
    Ok(None)
}

/// Row 21 (unconditional): no current verdict for the plan bundle.
fn row_21(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let mut m = Match::new(
        "awaiting_external_review",
        "no current verdict for the plan bundle",
        None,
    );
    m.satisfied_by = key("plan_review_verdict");
    Ok(Some(m))
}

/// Row 30a: the implementation bundle does not compute.
fn row_30a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let result = ctx.bundle("implementation")?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let remedy = format!(
        "regenerate the implementation bundle ({})",
        ctx.regenerate_implementation_command()?
    );
    Ok(Some(Match::new(
        "bundle_unverified",
        error.message(),
        Some(remedy),
    )))
}

/// Row 31: a current `BLOCK`, or a current verdict of a bundle with a pinned `BLOCK`.
fn row_31(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_implementation_fb(ctx)?;
    let pinned = v1_pinned(ctx)?;
    if current && (status_is(&fb, "BLOCK")? || py_truthy(&pinned)) {
        let code = if status_is(&fb, "BLOCK")? {
            "review_blocked"
        } else {
            "review_block_pinned"
        };
        return Ok(Some(Match::new(
            code,
            "the implementation apply command pins and remediates a current BLOCK",
            None,
        )));
    }
    Ok(None)
}

/// Row 31a: a pinned `BLOCK` and no current verdict.
fn row_31a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    v1_implementation_fb(ctx)?;
    if py_truthy(&v1_pinned(ctx)?) {
        let mut m = Match::new(
            "review_block_pinned",
            "the bundle carries a pinned BLOCK and no current verdict",
            Some("place the BLOCK feedback back, or obtain a new verdict for this bundle".into()),
        );
        m.satisfied_by = key("implementation_review_verdict");
        return Ok(Some(m));
    }
    Ok(None)
}

/// Row 32: a current `REVISE`.
fn row_32(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_implementation_fb(ctx)?;
    if current && status_is(&fb, "REVISE")? {
        return Ok(Some(Match::new(
            "review_feedback_to_apply",
            "a current REVISE verdict",
            None,
        )));
    }
    Ok(None)
}

/// `gate["reachable"]`, truth-tested.
fn reachable(gate: &Value) -> Result<bool, Stop> {
    Ok(py_truthy(&item(gate, "reachable")?))
}

/// `"for an excluded-only commit past generation_head, /recover-implementation-provenance <id>"`.
fn recover_remedy(ctx: &Context) -> String {
    format!(
        "for an excluded-only commit past generation_head, /recover-implementation-provenance {}",
        py_str_value(&ctx.work_item_id_value())
    )
}

/// Row 33: a current `APPROVE` and a reachable technical gate.
fn row_33(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_implementation_fb(ctx)?;
    if current && status_is(&fb, "APPROVE")? && reachable(&technical_gate(ctx)?)? {
        return Ok(Some(Match::new(
            "approval_gate_reachable",
            "a current APPROVE verdict; the technical approval gate is reachable",
            None,
        )));
    }
    Ok(None)
}

/// Row 34: a current `APPROVE` and the technical gate unreachable (row 33 did not match).
fn row_34(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_implementation_fb(ctx)?;
    if !(current && status_is(&fb, "APPROVE")?) {
        return Ok(None);
    }
    let gate = technical_gate(ctx)?;
    let cause = item(&gate, "cause")?;
    let recoverable = k::_RECOVERABLE_CAUSES
        .iter()
        .any(|c| py_eq(&cause, &key(c)));
    let mut m = gate_blocked(&gate)?;
    if recoverable {
        m.remedy = Some(recover_remedy(ctx));
        m.alternatives = vec![alt("implementation.recover_provenance")];
    } else {
        m.remedy = Some(format!("resolve {}", py_str_value(&item(&gate, "cause")?)));
    }
    Ok(Some(m))
}

/// Row 35 (unconditional): no current verdict for the implementation bundle; approval is an
/// alternative after an applied `REVISE` with the technical gate reachable.
fn row_35(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let (fb, current) = v1_implementation_fb(ctx)?;
    let mut alternatives = vec![alt("implementation.review.local")];
    if v1_applied_revise(&fb, current)? && reachable(&technical_gate(ctx)?)? {
        alternatives.push(alt("implementation.approve"));
    }
    let mut m = Match::new(
        "awaiting_external_review",
        "no current verdict for the implementation bundle",
        None,
    );
    m.satisfied_by = key("implementation_review_verdict");
    Ok(Some(m.with_alternatives(alternatives)))
}

/// Row 35a: no verdict for this item, or the implementation-stage binding refuses it.
fn row_35a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let fb = ctx.fb()?;
    if !py_truthy(&item(&fb, "present")?) {
        let path = py_str_value(&item(&fb, "path")?);
        let held = if item(&fb, "text")?.is_null() {
            "no verdict".to_owned()
        } else {
            format!(
                "the verdict names work item {}, not {},",
                py_repr_value(&field(&fb, "work_item")?),
                py_repr_value(&ctx.work_item_id_value())
            )
        };
        return Ok(Some(Match::new(
            "review_feedback_missing",
            format!("{held} at {path}"),
            Some(format!(
                "place the verdict being applied at {path}, or run from the worktree that holds it"
            )),
        )));
    }
    let text = item(&fb, "text")?;
    let result = ctx.call("assert_apply_review_feedback_binding", None, |ctx| {
        let id = ctx.work_item_id.as_deref().unwrap_or_default();
        assert_apply_review_feedback_binding(
            ctx.repo_root,
            &ctx.work_item,
            id,
            &key("implementation"),
            text.as_str().unwrap_or_default(),
        )
        .map_err(Error::Workflow)
    })?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let name = error.class_name();
    if name == "MissingRequiredBundleFileError" || name == "ReviewBundleManifestMismatchError" {
        return Ok(Some(Match::new(
            "bundle_unverified",
            format!("{name}: {}", error.message()),
            Some(format!(
                "run from the worktree that holds the reviewed bundle, or restore its \
                 .ai-review/{}/ directory",
                py_str_value(&ctx.work_item_id_value())
            )),
        )));
    }
    Ok(Some(Match::new(
        "review_feedback_not_current",
        format!("{name}: {}", error.message()),
        Some(
            "place the verdict for the bundle being applied, as its reviewer wrote it, or obtain a \
             new verdict for the reviewed bundle"
                .into(),
        ),
    )))
}

/// Row 36 (unconditional): the verdict binds to the reviewed bundle.
fn row_36(_ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "review_feedback_to_apply",
        "the verdict binds to the reviewed bundle",
        None,
    )))
}
