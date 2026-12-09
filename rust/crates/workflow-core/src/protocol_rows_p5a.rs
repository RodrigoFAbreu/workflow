//! Slice P5a's catalogue rows of `workflow_protocol.py` (Workflow 2.29.22, lines 1154-1243): the
//! no-item rows 1, 1b and 1a, the fixed rows 2 (vocabulary-only phases), 3 (`LEGACY_READY`) and 4
//! (the illegal pairs), the guards 5 (the plan-review publication record) and 6 (a rejected
//! bundle), and the unconditional rows 6a (governing `"1"` before review) and 7 (planning).
//!
//! Also the `_Context.publication` accessor rows 5 and later ones share: P5c's `P()` reads it.

use std::path::Path;

use serde_json::Value;

use crate::constants as c;
use crate::fingerprint_io::assert_bundle_not_rejected;
use crate::git_transitions_5c_claims::load_config;
use crate::protocol_constants as k;
use crate::protocol_next::{alt, withdraw_alt, CallResult, Context, Match, Stop};
use crate::protocol_rows::RowFn;
use crate::pure_state::review_bundles::{
    plan_review_publication_status, ReviewIo, WorktreeContent,
};
use crate::pyfmt::ops::{py_get, py_key, Hashing, PyKey};
use crate::pyfmt::{py_repr_value, py_str_value};
use crate::wferr::Error;

/// The rows of this slice, by id.
pub const ROWS: &[(&str, RowFn)] = &[
    ("1", row_1),
    ("1b", row_1b),
    ("1a", row_1a),
    ("2", row_2),
    ("3", row_3),
    ("4", row_4),
    ("5", row_5),
    ("6", row_6),
    ("6a", row_6a),
    ("7", row_7),
];

impl Context<'_> {
    /// `ctx.publication()`: `plan_review_publication_status(repo_root, state, work_item_id)`
    /// through the row's declared call (memoized; the snapshot reads its `status`).
    pub fn publication(&mut self) -> Result<CallResult, Stop> {
        self.call(k::_P, None, |ctx| {
            let content = WorktreeContent { git: ctx.env.git };
            let io = ReviewIo {
                content: &content,
                temp: ctx.env.temp,
            };
            let id = ctx.work_item_id.as_deref().unwrap_or_default();
            plan_review_publication_status(ctx.repo_root, ctx.state, id, &io)
                .map(|status| Value::Object(status.fields))
        })
    }

    /// The `load_config(repo_root)` the no-item rows read (memoized: one read for the three).
    fn config(&mut self) -> Result<Value, Stop> {
        Ok(self
            .call("load_config", None, |ctx| {
                load_config(
                    ctx.env.git,
                    ctx.repo_root,
                    Path::new(c::DEFAULT_CONFIG_PATH),
                )
            })?
            .value)
    }
}

/// `value in frozenset_of_str` (the value is hashed first).
fn member(value: &Value, set: &[&str]) -> Result<bool, Stop> {
    Ok(match py_key(value, Hashing::SetElement)? {
        PyKey::Str(s) => set.contains(&s.as_str()),
        _ => false,
    })
}

fn default_version(config: &Value) -> Result<Value, Stop> {
    Ok(py_get(config, "default_workflow_version")?
        .cloned()
        .unwrap_or(Value::Null))
}

fn row_1(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let default = default_version(&ctx.config()?)?;
    if member(&default, k::TWO_STAGE_VERSIONS)? && !member(&default, c::NEW_WORK_RETIRED_VERSIONS)?
    {
        return Ok(Some(Match::new(
            "plan_start",
            "no active work item; /milestone-plan creates one at the two-stage default",
            None,
        )));
    }
    Ok(None)
}

fn row_1b(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let default = default_version(&ctx.config()?)?;
    if !member(&default, c::NEW_WORK_RETIRED_VERSIONS)? {
        return Ok(None);
    }
    Ok(Some(Match::new(
        "plan_start_default_retired",
        format!(
            "no active work item, and the config's default_workflow_version is {}: new work items \
             no longer start on it, so /milestone-plan would refuse",
            py_repr_value(&default)
        ),
        Some(c::RETIRED_DEFAULT_NEXT_STEP.to_owned()),
    )))
}

fn row_1a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let default = default_version(&ctx.config()?)?;
    Ok(Some(Match::new(
        "plan_start_not_tracked",
        format!(
            "no active work item, and the config's default_workflow_version is {}: a \"1\" \
             milestone-plan run writes no state",
            py_repr_value(&default)
        ),
        Some(
            "a \"1\" milestone-plan run creates no work item: activate a two-stage \
             default_workflow_version, or run the \"1\" milestone outside the protocol"
                .to_owned(),
        ),
    )))
}

fn row_2(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "invalid_state",
        format!(
            "{} is a vocabulary-only phase; no writer persists it",
            py_str_value(&ctx.phase)
        ),
        None,
    )))
}

fn row_3(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let id = py_str_value(&ctx.work_item_id_value());
    Ok(Some(
        Match::new(
            "legacy_item_not_activated",
            format!("{id} is a dormant legacy entry (LEGACY_READY)"),
            Some(format!(
                "promote it (D-Legacy phase 2) before driving it, or retire it as already \
                 finished with /retire-legacy-work-item {id}"
            )),
        )
        .with_alternatives(vec![alt("legacy.retire")]),
    ))
}

fn row_4(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "phase_not_legal_for_governing_version",
        format!(
            "no writer persists {} for a governing_workflow_version {} item",
            py_str_value(&ctx.phase),
            py_repr_value(&ctx.gv)
        ),
        None,
    )))
}

/// Row 5: the remedy is the error's own, a withdrawal only at a ready phase (publication row 4d);
/// at a non-ready phase (publication row 6) none is offered.
fn row_5(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let result = ctx.publication()?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let ready = member(&ctx.phase, k::PLAN_READY_PHASES)?;
    let id = py_str_value(&ctx.work_item_id_value());
    let (remedy, alternatives) = if ready {
        (
            format!("withdraw with /milestone-plan {id}"),
            vec![withdraw_alt()],
        )
    } else {
        (
            "none exists: repair the plan_review_binding record by hand".to_owned(),
            Vec::new(),
        )
    };
    Ok(Some(
        Match::new(
            "plan_review_binding_inconsistent",
            error.message(),
            Some(remedy),
        )
        .with_alternatives(alternatives),
    ))
}

fn row_6(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    let result = ctx.call("assert_bundle_not_rejected", None, |ctx| {
        let id = ctx.work_item_id.as_deref().unwrap_or_default();
        assert_bundle_not_rejected(ctx.repo_root, id)
            .map(|()| Value::Null)
            .map_err(Error::Workflow)
    })?;
    let Some(error) = result.error else {
        return Ok(None);
    };
    let text = error.message();
    let mut remedy = text.clone();
    let mut alternatives = Vec::new();
    if member(&ctx.gv, k::TWO_STAGE_VERSIONS)? && member(&ctx.phase, k::TWO_STAGE_PLAN_PHASES)? {
        alternatives.push(withdraw_alt());
        remedy.push_str(&format!(
            "; a successful generation clears the marker (/milestone-plan {})",
            py_str_value(&ctx.work_item_id_value())
        ));
    }
    Ok(Some(
        Match::new("bundle_rejected", text, Some(remedy)).with_alternatives(alternatives),
    ))
}

fn row_6a(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    if ctx.phase.as_str() == Some("IMPLEMENTING") {
        return Ok(Some(Match::new(
            "v1_state_not_advanced",
            "IMPLEMENTING at governing_workflow_version \"1\": the \"1\" /milestone-implement \
             runs by hand; the orchestrator does not drive governing \"1\"",
            Some("run /milestone-implement by hand".to_owned()),
        )));
    }
    Ok(Some(Match::new(
        "v1_state_not_advanced",
        format!(
            "{} at governing_workflow_version \"1\": the \"1\" branch of milestone-plan writes no \
             state, so no \"1\" command publishes the plan",
            py_str_value(&ctx.phase)
        ),
        Some(
            "none exists: no 2.6.0 \"1\" command advances this state (defect v2.6.0-003)"
                .to_owned(),
        ),
    )))
}

fn row_7(ctx: &mut Context) -> Result<Option<Match>, Stop> {
    Ok(Some(Match::new(
        "plan_needs_authoring",
        format!(
            "{} is at {}",
            py_str_value(&ctx.work_item_id_value()),
            py_str_value(&ctx.phase)
        ),
        None,
    )))
}
