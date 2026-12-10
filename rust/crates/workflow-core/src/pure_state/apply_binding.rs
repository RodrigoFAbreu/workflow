//! The apply-review-feedback binding of `workflow_state.py` (step 6, slice P5b-1;
//! `D-Apply-Binding`): `/apply-plan-review`'s acceptance rule for a two-stage item
//! (`assert_apply_plan_review_feedback`) and the binding of the feedback being applied to the
//! reviewed bundle (`assert_apply_review_feedback_binding`, with its selection
//! `apply_review_feedback_binding_selection`, its content branch
//! `_content_bound_apply_review_feedback` and the bundle directory `_apply_review_bundle_dir`).
//! Reference: `scripts/workflow_state.py` of Workflow 2.29.22, lines 17975-18232.
//!
//! The work item is decoded JSON a hand edit may have broken (D-011): a wrong type is CPython's
//! own exception at the same point. `publication_status` and `stage` are any decoded value
//! (Python hashes the first into a frozenset and compares the second with a tuple and `==`). The
//! work item id and the feedback text are `str`. Nothing here writes; the bundle directory and its
//! `MANIFEST.md` are read through the step-2 ports.
//!
//! `assert_apply_review_feedback_binding` sets two attributes on whatever its `try` block raises
//! (`exc.binding`, `exc.bundle_id`): [`WorkflowError::set_attr`] with [`Attr::Str`] and
//! [`Attr::OptStr`]. An error raised before the `try` (the stage check, the selection) carries
//! neither.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::raise;
use super::review_stages::{check_manual_stage_bundle_id_advisory, plan_review_binding_record};
use super::validate_leaf::{get, in_frozenset, in_tuple};
use crate::constants as c;
use crate::errors::{Attr, WorkflowError};
use crate::feedback::{
    assert_feedback_matches_bundle_value, parse_feedback_review_content_id,
    parse_review_feedback_binding_fields, parse_review_feedback_header,
};
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_io::resolve_bundle_dir;
use crate::fingerprint_manifest::{
    compute_bundle_id, read_manifest_binding_fields, read_plan_stage_manifest_fields,
};
use crate::pyfmt::ops::{py_get, py_subscript};
use crate::pyfmt::os::{path_text, py_join};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy};

const NULL: Value = Value::Null;

/// `stage == "plan"`.
fn is_plan(stage: &Value) -> bool {
    stage.as_str() == Some("plan")
}

fn opt_value(v: Option<String>) -> Value {
    v.map_or(Value::Null, Value::String)
}

/// `fields.get(name)` of `parse_review_feedback_header`'s dict.
fn header_field(fields: &[(&'static str, Option<String>)], name: &str) -> Option<String> {
    fields
        .iter()
        .find(|(k, _)| *k == name)
        .and_then(|(_, v)| v.clone())
}

/// `record.get("consumed") if record is not None else None` of a shape-checked record.
fn consumed_of(record: &Value) -> Result<&Value, WorkflowError> {
    if record.is_null() {
        return Ok(&NULL);
    }
    Ok(py_get(record, "consumed")?.unwrap_or(&NULL))
}

/// `assert_apply_plan_review_feedback(work_item, work_item_id, *, feedback_content,
/// publication_status)` (line 17975): `"bundle"`, `"durable"`, or the refusal.
pub fn assert_apply_plan_review_feedback(
    work_item: &Value,
    work_item_id: &str,
    feedback_content: &str,
    publication_status: &Value,
) -> Result<&'static str, WorkflowError> {
    if !in_frozenset(
        get(work_item, "governing_workflow_version")?,
        c::TWO_STAGE_PLAN_REVIEW_VERSIONS,
    )? {
        return Ok("bundle");
    }
    let fields = parse_review_feedback_binding_fields(feedback_content);
    let status = fields.status.as_deref();
    if status != Some("REVISE") {
        let routes = if status == Some("BLOCK") {
            format!(
                "a plan-stage BLOCK is resolved at its ready phase: after the blocking issue is \
                 resolved, re-review the unchanged content (/review-plan {work_item_id}), or edit \
                 the plan and withdraw with /milestone-plan {work_item_id}"
            )
        } else {
            "only a REVISE verdict is ever applied by /apply-plan-review for a two-stage item"
                .to_owned()
        };
        return Err(raise(
            "FeedbackStatusNotApplicableError",
            format!(
                "{}: the feedback's Status is {}, not REVISE -- {routes}. Nothing was written",
                py_repr_str(work_item_id),
                py_repr_value(&opt_value(fields.status.clone()))
            ),
        ));
    }
    if !in_frozenset(
        publication_status,
        c::PLAN_REVIEW_DURABLE_FEEDBACK_CHECK_STATUSES,
    )? {
        return Ok("bundle");
    }
    let record = plan_review_binding_record(work_item, work_item_id)?;
    let consumed = consumed_of(&record)?;
    if consumed.is_null() {
        // `record['status'] if record else None`: a shape-checked record is a non-empty dict.
        let status = if record.is_null() {
            "None".to_owned()
        } else {
            py_str_value(py_subscript(&record, "status")?)
        };
        return Err(raise(
            "FeedbackNotForConsumedContentError",
            format!(
                "{} records no consumed content (plan_review_binding {status}) -- there is no \
                 reviewed round for this feedback to belong to",
                py_repr_str(work_item_id)
            ),
        ));
    }
    if py_truthy(py_subscript(consumed, "legacy")?) {
        if fields.work_item.as_deref() != Some(work_item_id) {
            return Err(raise(
                "FeedbackNotForConsumedContentError",
                format!(
                    "the feedback names work item {}, not {}",
                    py_repr_value(&opt_value(fields.work_item.clone())),
                    py_repr_str(work_item_id)
                ),
            ));
        }
        return Ok("durable");
    }
    let feedback_content_id = opt_value(parse_feedback_review_content_id(feedback_content));
    let consumed_id = py_subscript(consumed, "review_content_id")?;
    if !py_eq(&feedback_content_id, consumed_id) {
        return Err(raise(
            "FeedbackNotForConsumedContentError",
            format!(
                "{}: the feedback's review_content_id {} is not the consumed content {} -- it \
                 does not belong to the round being applied",
                py_repr_str(work_item_id),
                py_repr_value(&feedback_content_id),
                py_repr_value(consumed_id)
            ),
        ));
    }
    Ok("durable")
}

/// `_apply_review_bundle_dir(repo_root, work_item_id, stage)` (line 18047): the plan stage's
/// scoped directory, any other stage the compatibility rule; repo-root-relative.
pub fn apply_review_bundle_dir(
    repo_root: &Path,
    work_item_id: &str,
    stage: &Value,
) -> Result<PathBuf, WorkflowError> {
    if is_plan(stage) {
        return resolve_bundle_dir(repo_root, work_item_id, Some("plan"));
    }
    resolve_bundle_dir(repo_root, work_item_id, None)
}

/// `apply_review_feedback_binding_selection(repo_root, work_item, work_item_id, *, stage,
/// feedback_content)` (line 18053): `"content"` or `"bundle"`.
pub fn apply_review_feedback_binding_selection(
    repo_root: &Path,
    work_item: &Value,
    work_item_id: &str,
    stage: &Value,
    feedback_content: &str,
) -> Result<&'static str, WorkflowError> {
    let gv = get(work_item, "governing_workflow_version")?;
    if is_plan(stage) {
        if !in_frozenset(gv, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
            return Ok("bundle");
        }
        let record = plan_review_binding_record(work_item, work_item_id)?;
        let consumed = consumed_of(&record)?;
        if consumed.is_null() || py_truthy(py_subscript(consumed, "legacy")?) {
            return Ok("bundle");
        }
    } else if gv.as_str() != Some("2.2")
        || get(work_item, "phase")?.as_str() != Some("APPLYING_REVIEW_FEEDBACK")
    {
        return Ok("bundle");
    }
    let fields = parse_review_feedback_header(feedback_content);
    if header_field(&fields, "status").as_deref() != Some("REVISE")
        || header_field(&fields, "review_content_id").is_none()
    {
        return Ok("bundle");
    }
    let manifest_path = py_join(
        &py_join(
            repo_root,
            &apply_review_bundle_dir(repo_root, work_item_id, stage)?,
        ),
        Path::new(MANIFEST_FILENAME),
    );
    if read_manifest_binding_fields(&manifest_path)?.0.is_none() {
        return Ok("bundle");
    }
    Ok("content")
}

/// `assert_apply_review_feedback_binding(repo_root, work_item, work_item_id, *, stage,
/// feedback_content)` (line 18084): `{binding, bundle_id, review_content_id, advisory}`, or the
/// refusal, carrying `binding` and `bundle_id` when it was raised inside the `try`.
pub fn assert_apply_review_feedback_binding(
    repo_root: &Path,
    work_item: &Value,
    work_item_id: &str,
    stage: &Value,
    feedback_content: &str,
) -> Result<Value, WorkflowError> {
    if !in_tuple(stage, c::APPLY_REVIEW_BINDING_STAGES) {
        return Err(WorkflowError::builtin(
            "ValueError",
            format!(
                "unknown apply-review binding stage {}",
                py_repr_value(stage)
            ),
        ));
    }
    let binding = apply_review_feedback_binding_selection(
        repo_root,
        work_item,
        work_item_id,
        stage,
        feedback_content,
    )?;
    let mut bundle_id: Option<String> = None;
    let attempt = if binding == "content" {
        content_bound_apply_review_feedback(
            repo_root,
            work_item,
            work_item_id,
            stage,
            feedback_content,
        )
    } else {
        bundle_bound(
            repo_root,
            work_item,
            work_item_id,
            stage,
            feedback_content,
            &mut bundle_id,
        )
    };
    attempt.map_err(|mut exc| {
        exc.set_attr("binding", Attr::Str(binding.to_owned()));
        exc.set_attr("bundle_id", Attr::OptStr(bundle_id));
        exc
    })
}

/// The `"bundle"` branch of the `try`: 2.6.0's `assert_feedback_matches_bundle` against the
/// recomputed `bundle_id`, which it stores in `bundle_id` as soon as it is computed.
fn bundle_bound(
    repo_root: &Path,
    work_item: &Value,
    work_item_id: &str,
    stage: &Value,
    feedback_content: &str,
    bundle_id: &mut Option<String>,
) -> Result<Value, WorkflowError> {
    let bundle_dir = py_join(
        repo_root,
        &apply_review_bundle_dir(repo_root, work_item_id, stage)?,
    );
    let (computed, _) = compute_bundle_id(&bundle_dir, None)?;
    *bundle_id = Some(computed.clone());
    let fields = parse_review_feedback_binding_fields(feedback_content).to_value();
    assert_feedback_matches_bundle_value(
        &fields,
        &computed,
        py_subscript(work_item, "base_commit")?,
        work_item_id,
    )?;
    let mut out = Map::new();
    out.insert("binding".into(), Value::from("bundle"));
    out.insert("bundle_id".into(), Value::String(computed));
    out.insert(
        "review_content_id".into(),
        opt_value(parse_feedback_review_content_id(feedback_content)),
    );
    out.insert("advisory".into(), Value::Null);
    Ok(Value::Object(out))
}

/// `_content_bound_apply_review_feedback(repo_root, work_item, work_item_id, *, stage,
/// feedback_content)` (line 18141): the content binding's four checks in Python's order, then the
/// advisory of a differing `Reviewed bundle ID:` or `Reviewed base commit:`.
pub fn content_bound_apply_review_feedback(
    repo_root: &Path,
    work_item: &Value,
    work_item_id: &str,
    stage: &Value,
    feedback_content: &str,
) -> Result<Value, WorkflowError> {
    let fields = parse_review_feedback_header(feedback_content);
    let feedback_content_id = opt_value(header_field(&fields, "review_content_id"));
    if let Some(named) = header_field(&fields, "work_item") {
        if named != work_item_id {
            return Err(raise(
                "FeedbackBundleMismatchError",
                format!(
                    "feedback names work item {}, expected {}",
                    py_repr_str(&named),
                    py_repr_str(work_item_id)
                ),
            ));
        }
    }
    let mut consumed_id = Value::Null;
    if is_plan(stage) {
        let record = plan_review_binding_record(work_item, work_item_id)?;
        consumed_id =
            py_subscript(py_subscript(&record, "consumed")?, "review_content_id")?.clone();
        if !py_eq(&feedback_content_id, &consumed_id) {
            return Err(raise(
                "FeedbackContentMismatchError",
                format!(
                    "{}: the feedback's review_content_id {} is not the consumed content {} -- \
                     the verdict is not for the round being applied",
                    py_repr_str(work_item_id),
                    py_repr_value(&feedback_content_id),
                    py_repr_value(&consumed_id)
                ),
            ));
        }
    }
    let bundle_rel = apply_review_bundle_dir(repo_root, work_item_id, stage)?;
    let bundle_dir = py_join(repo_root, &bundle_rel);
    let manifest_path = py_join(&bundle_dir, Path::new(MANIFEST_FILENAME));
    let (bundle_id, _) = compute_bundle_id(&bundle_dir, None)?;
    let manifest = read_plan_stage_manifest_fields(&manifest_path)?;
    let (_, manifest_base_commit) = read_manifest_binding_fields(&manifest_path)?;
    let recorded = |key: &str| manifest.get(key).cloned().unwrap_or(Value::Null);
    let stage_text = py_str_value(stage);
    let mut comparisons: Vec<(&str, Value, Value, String)> = vec![
        (
            "bundle_id",
            recorded("bundle_id"),
            Value::String(bundle_id.clone()),
            "the recomputed bundle_id of the directory".to_owned(),
        ),
        (
            "work_item_id",
            recorded("work_item_id"),
            Value::from(work_item_id),
            "this work item".to_owned(),
        ),
        (
            "stage",
            recorded("stage"),
            stage.clone(),
            format!("the {stage_text} stage"),
        ),
    ];
    if let Some(base) = manifest_base_commit {
        comparisons.push((
            "base_commit",
            Value::String(base),
            py_subscript(work_item, "base_commit")?.clone(),
            "the item's base_commit".to_owned(),
        ));
    }
    if is_plan(stage) {
        comparisons.push((
            "review_content_id",
            recorded("review_content_id"),
            consumed_id,
            "the consumed content".to_owned(),
        ));
    }
    let rel_text = path_text(&bundle_rel);
    for (field, recorded, expected, what) in comparisons {
        if !py_eq(&recorded, &expected) {
            let note = if field == "work_item_id" {
                " -- the manifest names another work item; the flat .ai-review/current/ is \
                 shared, so this is another item's bundle"
            } else {
                ""
            };
            return Err(raise(
                "ReviewBundleManifestMismatchError",
                format!(
                    "{}: {rel_text}/MANIFEST.md records {field} {}, not {what} ({}) -- the \
                     directory is not this item's reviewed {stage_text} bundle{note}",
                    py_repr_str(work_item_id),
                    py_repr_value(&recorded),
                    py_repr_value(&expected)
                ),
            ));
        }
    }
    let manifest_content_id = recorded("review_content_id");
    if !py_eq(&feedback_content_id, &manifest_content_id) {
        return Err(raise(
            "FeedbackContentMismatchError",
            format!(
                "{}: the feedback's review_content_id {} is not the reviewed bundle's {} \
                 ({rel_text}/MANIFEST.md)",
                py_repr_str(work_item_id),
                py_repr_value(&feedback_content_id),
                py_repr_value(&manifest_content_id)
            ),
        ));
    }
    let mut advisories: Vec<String> = Vec::new();
    if let Some(reviewed) = header_field(&fields, "reviewed_bundle_id") {
        if reviewed != bundle_id {
            advisories.extend(check_manual_stage_bundle_id_advisory(
                &Value::String(reviewed),
                &Value::String(bundle_id.clone()),
            ));
        }
    }
    if let Some(reviewed) = header_field(&fields, "reviewed_base_commit") {
        let base = py_subscript(work_item, "base_commit")?;
        let reviewed = Value::String(reviewed);
        if !py_eq(&reviewed, base) {
            advisories.push(format!(
                "base commit mismatch (advisory only, the verdict is bound by content): feedback \
                 base_commit={}, the item's base_commit={}",
                py_repr_value(&reviewed),
                py_repr_value(base)
            ));
        }
    }
    let mut out = Map::new();
    out.insert("binding".into(), Value::from("content"));
    out.insert("bundle_id".into(), Value::String(bundle_id));
    out.insert("review_content_id".into(), feedback_content_id);
    out.insert(
        "advisory".into(),
        if advisories.is_empty() {
            Value::Null
        } else {
            Value::String(advisories.join("; "))
        },
    );
    Ok(Value::Object(out))
}
