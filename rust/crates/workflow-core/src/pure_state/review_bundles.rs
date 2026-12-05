//! The review bundles' readers (slice 3c-3): the item's `REVIEW_FEEDBACK.md`, the plan-stage and
//! implementation-stage bundle verifiers, the fresh plan-stage content id, the plan-review
//! publication status (`D-Plan-Review-Bundle-Binding`'s decision table) and the readers' binding
//! check.
//!
//! These read files (bundle directories, archives, the state and registry files) through the
//! ported fingerprint IO; none of them runs git itself. Two computations they need are not ported
//! and are taken through [`ReviewContentSource`] (the worktree plan-stage content id of
//! `workflow_fingerprint.py` and `approval_review_content_id(stage="implementation")`).
//! [`WorktreeContent`] answers the first from the port (step 2c-gamma); the second stays
//! `NotImplementedError` until step 3c-4 ports it.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::review_stages::{
    not_plan_stage_message, plan_review_binding_record, plan_review_bundle_id_advisory,
    plan_review_remedy_withdraw, require_v2_1_plan_review,
};
use super::validate_item::validate_consumed_plan_review_content_ids;
use super::validate_leaf::{get, in_frozenset};
use crate::constants as c;
use crate::errors::is_a;
use crate::fingerprint::artifacts_path_for_work_item;
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_io::{assert_bundle_not_rejected, resolve_bundle_dir, resolve_feedback_dir};
use crate::fingerprint_manifest::{
    compute_archived_bundle_id, compute_bundle_id, read_plan_stage_manifest_fields,
};
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::git::GitRunner;
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::ops::py_subscript;
use crate::pyfmt::os::{
    path_text, py_exists, py_is_file, py_join, py_parent, read_text, ReadTextFail,
};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_type_name};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// The two review-content computations the bundle verifiers call and no earlier step ported.
// TODO(step 3c-4, `approval_review_content_id`): implement `implementation_stage_id` in
// `WorktreeContent` and drop `NotPorted`.
pub trait ReviewContentSource {
    /// `fingerprint.compute_review_content_id_plan_stage_for_work_item(repo_root, id)[0]`: the
    /// worktree's plan-stage `review_content_id`. `AbsentProtectedPathError` and
    /// `PlanRevisionMismatchError` are the two refusals the callers catch.
    fn plan_stage_worktree_id(&self, repo_root: &Path, work_item_id: &str) -> R<String>;

    /// `approval_review_content_id(repo_root, stage="implementation", base_commit=..,
    /// work_item_type=.., work_item_id=.., head="HEAD", artifacts_path=..)`.
    fn implementation_stage_id(
        &self,
        repo_root: &Path,
        base_commit: &Value,
        work_item_type: &Value,
        work_item_id: &str,
        artifacts_path: &str,
    ) -> R<String>;
}

/// The stand-in until the computations are ported: `NotImplementedError` naming the function.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotPorted;

impl ReviewContentSource for NotPorted {
    fn plan_stage_worktree_id(&self, _repo_root: &Path, _work_item_id: &str) -> R<String> {
        Err(Error::builtin(
            "NotImplementedError",
            "workflow_fingerprint.compute_review_content_id_plan_stage_for_work_item is not ported",
        ))
    }

    fn implementation_stage_id(
        &self,
        _repo_root: &Path,
        _base_commit: &Value,
        _work_item_type: &Value,
        _work_item_id: &str,
        _artifacts_path: &str,
    ) -> R<String> {
        Err(Error::builtin(
            "NotImplementedError",
            "workflow_state.approval_review_content_id is not ported",
        ))
    }
}

/// The real source over `git`: the plan-stage id is
/// `compute_review_content_id_plan_stage_for_work_item(repo_root, work_item_id)[0]` (no base
/// override, as both callers pass none); the implementation-stage id is not ported yet.
#[derive(Clone, Copy)]
pub struct WorktreeContent<'a> {
    pub git: &'a dyn GitRunner,
}

impl ReviewContentSource for WorktreeContent<'_> {
    fn plan_stage_worktree_id(&self, repo_root: &Path, work_item_id: &str) -> R<String> {
        compute_review_content_id_plan_stage_for_work_item(self.git, repo_root, work_item_id, None)
            .map(|(id, _)| id)
    }

    fn implementation_stage_id(
        &self,
        repo_root: &Path,
        base_commit: &Value,
        work_item_type: &Value,
        work_item_id: &str,
        artifacts_path: &str,
    ) -> R<String> {
        NotPorted.implementation_stage_id(
            repo_root,
            base_commit,
            work_item_type,
            work_item_id,
            artifacts_path,
        )
    }
}

/// What the verifiers need beyond the repository: the content-id computations and the scratch
/// directory the archive is extracted into.
#[derive(Clone, Copy)]
pub struct ReviewIo<'a> {
    pub content: &'a dyn ReviewContentSource,
    pub temp: &'a dyn TempRoot,
}

fn wf(class: &str, message: impl Into<String>) -> Error {
    Error::workflow(class, message)
}

fn class_is(e: &Error, classes: &[&str]) -> bool {
    classes.iter().any(|c| is_a(e.class_name(), c))
}

/// `state = _load_json(Path(repo_root) / DEFAULT_STATE_PATH)` when no state is given.
fn state_or_worktree(repo_root: &Path, state: Option<&Value>) -> R<Value> {
    match state {
        Some(s) => Ok(s.clone()),
        None => Ok(
            load_json(&py_join(repo_root, Path::new(c::DEFAULT_STATE_PATH)))?
                .unwrap_or(Value::Null),
        ),
    }
}

fn work_item_of(state: &Value, work_item_id: &str) -> R<Value> {
    Ok(py_subscript(py_subscript(state, "work_items")?, work_item_id)?.clone())
}

/// `read_review_feedback(repo_root, work_item_id)` (line 14171): the item's
/// `<feedback_dir>/REVIEW_FEEDBACK.md` text, `None` when the file is absent.
pub fn read_review_feedback(repo_root: &Path, work_item_id: &str) -> R<Option<String>> {
    let dir = resolve_feedback_dir(repo_root, work_item_id)?;
    let path = py_join(&py_join(repo_root, &dir), Path::new("REVIEW_FEEDBACK.md"));
    match read_text(&path) {
        Ok(text) => Ok(Some(text)),
        Err(ReadTextFail::Os(f)) if f.err.raw_os_error() == Some(2) => Ok(None),
        Err(ReadTextFail::Os(f)) => Err(f.exception(&path).into()),
        Err(ReadTextFail::Decode(e)) => Err(Error::builtin("UnicodeDecodeError", e.to_string())),
    }
}

/// `compute_fresh_plan_review_content_id(repo_root, work_item_id)` (line 17518): the fresh
/// plan-stage id, or `None` when a plan-stage protected path is absent or the document's
/// `(Revision N)` marker disagrees with the registry. Any other failure propagates.
pub fn compute_fresh_plan_review_content_id(
    repo_root: &Path,
    work_item_id: &str,
    io: &ReviewIo,
) -> R<Option<String>> {
    match io.content.plan_stage_worktree_id(repo_root, work_item_id) {
        Ok(digest) => Ok(Some(digest)),
        Err(e)
            if class_is(
                &e,
                &["AbsentProtectedPathError", "PlanRevisionMismatchError"],
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn value_str(v: &Value) -> String {
    crate::pyfmt::py_str_value(v)
}

/// `verify_plan_review_bundle(repo_root, work_item_id, *, state=None)` (line 17533): the binding
/// `{review_content_id, bundle_id, plan_revision}` of `.ai-review/<id>/current/`, only for a
/// manifest of this item whose revision is the mirror's, a bundle that is not `REJECTED`, whose
/// recomputed `bundle_id` equals the manifest's and the archive's, and whose `review_content_id`
/// is the fresh one. A drifted content is `ReviewedContentDriftError`, anything else
/// `PlanReviewBundleUnverifiedError`.
pub fn verify_plan_review_bundle(
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    io: &ReviewIo,
) -> R<Value> {
    let state = state_or_worktree(repo_root, state)?;
    let work_item = work_item_of(&state, work_item_id)?;
    let mirror = get(&work_item, "plan_revision")?.clone();
    let bundle_rel = resolve_bundle_dir(repo_root, work_item_id, Some("plan"))?;
    let bundle_dir = py_join(repo_root, &bundle_rel);
    let manifest_path = py_join(&bundle_dir, Path::new(MANIFEST_FILENAME));
    let archive_path = py_join(&py_parent(&bundle_dir), Path::new("review-bundle.tar.gz"));
    let unverified = |detail: String| {
        wf(
            "PlanReviewBundleUnverifiedError",
            format!(
                "{}'s plan-review bundle ({}) does not verify: {detail}",
                py_repr_str(work_item_id),
                path_text(&bundle_rel)
            ),
        )
    };
    if !py_is_file(&manifest_path) {
        return Err(unverified(
            "no MANIFEST.md -- no bundle has been generated, or it was withdrawn".to_owned(),
        ));
    }
    match assert_bundle_not_rejected(repo_root, work_item_id) {
        Ok(()) => {}
        Err(e) if is_a(e.class(), "BundleRejectedError") => {
            return Err(unverified(format!(
                "the bundle is REJECTED ({})",
                e.message()
            )))
        }
        Err(e) => return Err(e.into()),
    }
    let fields = read_plan_stage_manifest_fields(&manifest_path)?;
    let field = |key: &str| fields.get(key).cloned().unwrap_or(Value::Null);
    let plan = Value::String("plan".to_owned());
    if !py_eq(&field("stage"), &plan)
        || !py_eq(
            &field("work_item_id"),
            &Value::String(work_item_id.to_owned()),
        )
    {
        return Err(unverified(format!(
            "MANIFEST.md is not a plan-stage manifest for this item (stage {}, work_item_id {})",
            py_repr_value(&field("stage")),
            py_repr_value(&field("work_item_id"))
        )));
    }
    if !py_eq(&field("plan_revision"), &mirror) {
        return Err(unverified(format!(
            "MANIFEST.md's plan_revision {} is not the state mirror {} -- a stale-revision bundle",
            py_repr_value(&field("plan_revision")),
            py_repr_value(&mirror)
        )));
    }
    let recorded_bundle_id = field("bundle_id");
    let recorded_content_id = field("review_content_id");
    if recorded_bundle_id.is_null() || recorded_content_id.is_null() {
        return Err(unverified(
            "MANIFEST.md records no bundle_id or no review_content_id".to_owned(),
        ));
    }
    let recomputed = compute_bundle_id(&bundle_dir, None)
        .map(|(id, _)| id)
        .and_then(|ondisk| {
            compute_archived_bundle_id(&archive_path, io.temp).map(|archived| (ondisk, archived))
        });
    let (ondisk_bundle_id, archived_bundle_id) = match recomputed {
        Ok(pair) => pair,
        Err(e) => {
            return Err(unverified(format!(
                "bundle_id recomputation failed ({}: {})",
                e.class(),
                e.message()
            )))
        }
    };
    let recorded_text = value_str(&recorded_bundle_id);
    if !(recorded_text == ondisk_bundle_id && ondisk_bundle_id == archived_bundle_id) {
        return Err(unverified(format!(
            "bundle_id disagreement: manifest={recorded_text} current/={ondisk_bundle_id} \
             archive={archived_bundle_id} (a mixed bundle, or an interrupted promotion)"
        )));
    }
    let fresh_digest = match io.content.plan_stage_worktree_id(repo_root, work_item_id) {
        Ok(digest) => digest,
        Err(e)
            if class_is(
                &e,
                &["AbsentProtectedPathError", "PlanRevisionMismatchError"],
            ) =>
        {
            return Err(wf(
                "ReviewedContentDriftError",
                format!(
                    "{}: the worktree's plan-stage review_content_id cannot be computed ({}: {}) \
                     -- the protected content drifted from the bundle's {}",
                    py_repr_str(work_item_id),
                    e.class_name(),
                    e.message(),
                    py_repr_value(&recorded_content_id)
                ),
            ))
        }
        Err(e) => return Err(e),
    };
    if !py_eq(&Value::String(fresh_digest.clone()), &recorded_content_id) {
        return Err(wf(
            "ReviewedContentDriftError",
            format!(
                "{}: the worktree's plan-stage review_content_id {} is not the bundle's {} -- the \
                 protected content drifted",
                py_repr_str(work_item_id),
                py_repr_str(&fresh_digest),
                py_repr_value(&recorded_content_id)
            ),
        ));
    }
    let mut binding = Map::new();
    binding.insert("review_content_id".to_owned(), recorded_content_id);
    binding.insert("bundle_id".to_owned(), recorded_bundle_id);
    binding.insert("plan_revision".to_owned(), mirror);
    Ok(Value::Object(binding))
}

/// `verify_implementation_review_bundle(repo_root, work_item_id, *, state=None)` (line 18037):
/// `/review-implementation` step 4's bundle check: `MANIFEST.md` present, the bundle complete, the
/// recomputed `bundle_id` the manifest's, and the manifest's `review_content_id` the current
/// implementation-stage one. Any failure is `ImplementationReviewBundleUnverifiedError`.
pub fn verify_implementation_review_bundle(
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    io: &ReviewIo,
) -> R<Value> {
    let state = state_or_worktree(repo_root, state)?;
    let work_item = work_item_of(&state, work_item_id)?;
    let bundle_rel = resolve_bundle_dir(repo_root, work_item_id, None)?;
    let bundle_dir = py_join(repo_root, &bundle_rel);
    let manifest_path = py_join(&bundle_dir, Path::new(MANIFEST_FILENAME));
    let unverified = |detail: String| {
        wf(
            "ImplementationReviewBundleUnverifiedError",
            format!(
                "{}'s implementation-review bundle ({}) does not verify: {detail}",
                py_repr_str(work_item_id),
                path_text(&bundle_rel)
            ),
        )
    };
    if !py_is_file(&manifest_path) {
        return Err(unverified(format!(
            "no MANIFEST.md -- no implementation bundle has been generated here (candidates: \
             .ai-review/{work_item_id}/current/ and .ai-review/current/); regenerate it"
        )));
    }
    let ondisk_bundle_id = match compute_bundle_id(&bundle_dir, None) {
        Ok((id, _)) => id,
        Err(e) if is_a(e.class(), "MissingRequiredBundleFileError") => {
            return Err(unverified(format!(
                "the bundle is incomplete ({})",
                e.message()
            )))
        }
        Err(e) => return Err(e.into()),
    };
    let fields = read_plan_stage_manifest_fields(&manifest_path)?;
    let field = |key: &str| fields.get(key).cloned().unwrap_or(Value::Null);
    if field("stage").as_str() == Some("plan") {
        return Err(unverified(format!(
            "MANIFEST.md records stage: plan -- the stale-plan-stage-manifest variant: an \
             implementation-stage bundle written into a directory that holds a plan-stage \
             manifest compares today's implementation-stage content against a stale plan-stage \
             identity (manifest review_content_id {})",
            py_repr_value(&field("review_content_id"))
        )));
    }
    let recorded_bundle_id = field("bundle_id");
    if !py_eq(
        &recorded_bundle_id,
        &Value::String(ondisk_bundle_id.clone()),
    ) {
        return Err(unverified(format!(
            "bundle_id: MANIFEST.md records {}, the directory hashes to {}",
            py_repr_value(&recorded_bundle_id),
            py_repr_str(&ondisk_bundle_id)
        )));
    }
    let base_commit = py_subscript(&work_item, "base_commit")?;
    let work_item_type = py_subscript(&work_item, "work_item_type")?;
    let artifacts_path = artifacts_path_for_work_item(work_item_id)?;
    let current = io.content.implementation_stage_id(
        repo_root,
        base_commit,
        work_item_type,
        work_item_id,
        &artifacts_path,
    )?;
    let recorded_content_id = field("review_content_id");
    if !py_eq(&recorded_content_id, &Value::String(current.clone())) {
        return Err(unverified(format!(
            "review_content_id: MANIFEST.md records {}, the current implementation-stage \
             review_content_id is {}",
            py_repr_value(&recorded_content_id),
            py_repr_str(&current)
        )));
    }
    let mut out = Map::new();
    out.insert("bundle_id".to_owned(), Value::String(ondisk_bundle_id));
    out.insert("review_content_id".to_owned(), recorded_content_id);
    Ok(Value::Object(out))
}

/// `_registry_plan_revision_or_none(repo_root, work_item, work_item_id)` (line 17607): the
/// registry's own `plan_revision`, or `None` when the item declares no registry or its file does
/// not exist yet. A present but unreadable or malformed registry refuses.
fn registry_plan_revision_or_none(
    repo_root: &Path,
    work_item: &Value,
    work_item_id: &str,
) -> R<Option<Value>> {
    let registry_path = get(work_item, "registry_path")?;
    let rel: PathBuf = match registry_path {
        Value::Null => return Ok(None),
        Value::String(s) => PathBuf::from(s),
        other => {
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                    py_type_name(other)
                ),
            ))
        }
    };
    let full_path = py_join(repo_root, &rel);
    if !py_exists(&full_path) {
        return Ok(None);
    }
    let registry = load_json(&full_path)?.unwrap_or(Value::Null);
    let revision = match &registry {
        Value::Object(o) => o.get("plan_revision"),
        _ => None,
    };
    let valid = revision.is_some_and(|v| {
        matches!(v, Value::Number(_))
            && PyInt::from_value(v).is_some_and(|n| !n.neg && n.digits != "0")
    });
    if !valid {
        return Err(wf(
            "CorruptJsonError",
            format!(
                "{} declares no valid plan_revision for {}",
                value_str(registry_path),
                py_repr_str(work_item_id)
            ),
        ));
    }
    Ok(revision.cloned())
}

/// The result of `plan_review_publication_status`: the row's dict and, for a refusing row, the
/// underlying exception (the dict's private `_error` key, never serialized).
#[derive(Debug, Clone)]
pub struct PublicationStatus {
    pub fields: Map<String, Value>,
    pub error: Option<Error>,
}

impl PublicationStatus {
    fn str_field(&self, key: &str) -> String {
        self.fields.get(key).map(value_str).unwrap_or_default()
    }
}

/// `plan_review_publication_status(repo_root, state, work_item_id)` (line 17624): `D-Plan-Review-
/// Bundle-Binding`'s total decision table, read-only; the first matching row wins. Rows 4d and 6
/// are `PlanReviewBindingInconsistentError`.
pub fn plan_review_publication_status(
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    io: &ReviewIo,
) -> R<PublicationStatus> {
    let work_item = work_item_of(state, work_item_id)?;
    require_v2_1_plan_review(&work_item)?;
    let phase = get(&work_item, "phase")?.clone();
    let record = plan_review_binding_record(&work_item, work_item_id)?;
    let mut result = Map::new();
    result.insert(
        "work_item_id".to_owned(),
        Value::String(work_item_id.to_owned()),
    );
    result.insert("phase".to_owned(), phase.clone());

    let row = |mut result: Map<String, Value>,
               row: &str,
               status: &str,
               remedy: String,
               extra: Vec<(&str, Value)>,
               error: Option<Error>| {
        result.insert("row".to_owned(), Value::String(row.to_owned()));
        result.insert("status".to_owned(), Value::String(status.to_owned()));
        result.insert("remedy".to_owned(), Value::String(remedy));
        for (k, v) in extra {
            result.insert(k.to_owned(), v);
        }
        PublicationStatus {
            fields: result,
            error,
        }
    };
    let refusal = |e: &Error| {
        class_is(
            e,
            &[
                "PlanReviewBundleUnverifiedError",
                "ReviewedContentDriftError",
            ],
        )
    };
    let opt = |s: &Option<String>| s.clone().map_or(Value::Null, Value::String);
    // the dict's private `_error` key, as `[class, message]` or `null`
    let err_json = |e: &Option<Error>| {
        e.as_ref().map_or(Value::Null, |e| {
            Value::Array(vec![
                Value::String(e.class_name().to_owned()),
                Value::String(e.message()),
            ])
        })
    };

    let ready = in_frozenset(&phase, c::PLAN_REVIEW_READY_PHASES)?;
    if !ready && !in_frozenset(&phase, c::PLAN_REVIEW_NON_READY_PHASES)? {
        let remedy = not_plan_stage_message(work_item_id, &phase, "resume plan review")?;
        return Ok(row(
            result,
            "1",
            c::PLAN_REVIEW_STATUS_NOT_PLAN_STAGE,
            remedy,
            vec![],
            None,
        ));
    }

    if ready {
        let withdraw = plan_review_remedy_withdraw(work_item_id);
        if record.is_null() {
            return Ok(
                match verify_plan_review_bundle(repo_root, work_item_id, Some(state), io) {
                    Ok(binding) => row(
                        result,
                        "3",
                        c::PLAN_REVIEW_STATUS_BOUND,
                        "nothing to do".to_owned(),
                        vec![
                            ("bundle_id", binding["bundle_id"].clone()),
                            (
                                "fresh_review_content_id",
                                binding["review_content_id"].clone(),
                            ),
                            ("advisory", Value::Null),
                        ],
                        None,
                    ),
                    Err(e) if refusal(&e) => row(
                        result,
                        "4c",
                        c::PLAN_REVIEW_STATUS_LEGACY_UNVERIFIED,
                        format!(
                            "regenerate the bundle (./scripts/prepare-ai-review.sh <base> plan \
                             {work_item_id}), after which the legacy ready item is accepted \
                             as-is; or {withdraw}"
                        ),
                        vec![
                            ("detail", Value::String(e.message())),
                            ("_error", err_json(&Some(e.clone()))),
                        ],
                        Some(e),
                    ),
                    Err(e) => return Err(e),
                },
            );
        }
        let record_status = get(&record, "status")?;
        if record_status.as_str() != Some(c::PLAN_REVIEW_BINDING_BOUND) {
            return Err(wf(
                "PlanReviewBindingInconsistentError",
                format!(
                    "{} is at ready phase {} with a {} plan_review_binding record -- no \
                     workflow-2.6.0 call leaves a ready phase holding anything but BOUND (row \
                     4d); {withdraw}, which writes the fail-closed marker",
                    py_repr_str(work_item_id),
                    py_repr_value(&phase),
                    value_str(record_status)
                ),
            ));
        }
        let bound_id = record["bound"]["review_content_id"].clone();
        let fresh = compute_fresh_plan_review_content_id(repo_root, work_item_id, io)?;
        let restore = format!(
            "restore the bound bytes from .ai-review/{work_item_id}/current/files/<path> (and \
             the plan's (Revision N) title), which returns to row 2"
        );
        let fresh_matches = fresh
            .as_ref()
            .is_some_and(|f| py_eq(&Value::String(f.clone()), &bound_id));
        if !fresh_matches {
            let cause = match verify_plan_review_bundle(repo_root, work_item_id, Some(state), io) {
                Ok(_) => None,
                Err(e) if refusal(&e) => Some(e),
                Err(e) => return Err(e),
            };
            let detail = format!(
                "the worktree's fresh plan-stage review_content_id is {}, not the bound {}",
                fresh
                    .as_ref()
                    .map_or("unreadable".to_owned(), |f| py_repr_str(f)),
                py_repr_value(&bound_id)
            );
            return Ok(row(
                result,
                "4a",
                c::PLAN_REVIEW_STATUS_CONTENT_DRIFTED,
                format!("{restore}; or {withdraw} and take the normal path"),
                vec![
                    ("fresh_review_content_id", opt(&fresh)),
                    ("detail", Value::String(detail)),
                    ("_error", err_json(&cause)),
                ],
                cause,
            ));
        }
        return Ok(
            match verify_plan_review_bundle(repo_root, work_item_id, Some(state), io) {
                Err(e) if refusal(&e) => row(
                    result,
                    "4b",
                    c::PLAN_REVIEW_STATUS_BUNDLE_UNVERIFIED,
                    format!(
                        "regenerate the bundle (./scripts/prepare-ai-review.sh <base> plan \
                         {work_item_id}); the content is unchanged, so row 2 then matches and the \
                         new bundle_id is advisory; or {withdraw}"
                    ),
                    vec![
                        ("fresh_review_content_id", opt(&fresh)),
                        ("detail", Value::String(e.message())),
                        ("_error", err_json(&Some(e.clone()))),
                    ],
                    Some(e),
                ),
                Err(e) => return Err(e),
                Ok(binding) => {
                    let advisory = plan_review_bundle_id_advisory(
                        get(&work_item, "current_bundle_id")?,
                        &binding["bundle_id"],
                    );
                    row(
                        result,
                        "2",
                        c::PLAN_REVIEW_STATUS_BOUND,
                        "nothing to do".to_owned(),
                        vec![
                            ("fresh_review_content_id", opt(&fresh)),
                            ("bundle_id", binding["bundle_id"].clone()),
                            ("advisory", opt(&advisory)),
                        ],
                        None,
                    )
                }
            },
        );
    }

    // Non-ready phase.
    let record_status = (!record.is_null()).then(|| record["status"].clone());
    let is_status = |s: &str| record_status.as_ref().and_then(Value::as_str) == Some(s);
    if record.is_null() && matches!(phase.as_str(), Some("REVISING_PLAN" | "AMENDING_PLAN")) {
        return Ok(row(
            result,
            "5",
            c::PLAN_REVIEW_STATUS_LEGACY_UNMARKED,
            "the entry state_transaction writes the marker (ensure_plan_review_binding_marker), \
             then re-evaluates"
                .to_owned(),
            vec![],
            None,
        ));
    }
    if is_status(c::PLAN_REVIEW_BINDING_BOUND) {
        return Err(wf(
            "PlanReviewBindingInconsistentError",
            format!(
                "{} is at non-ready phase {} with a BOUND plan_review_binding record -- every \
                 exit from a ready phase writes CONSUMED (row 6); refusing",
                py_repr_str(work_item_id),
                py_repr_value(&phase)
            ),
        ));
    }
    let registry_revision = registry_plan_revision_or_none(repo_root, &work_item, work_item_id)?;
    let normal = "the normal path".to_owned();
    let Some(registry_revision) = registry_revision else {
        return Ok(row(
            result,
            "7",
            c::PLAN_REVIEW_STATUS_NEEDS_EDIT,
            normal,
            vec![],
            None,
        ));
    };
    let mirror = get(&work_item, "plan_revision")?.clone();
    if let (Some(m), Some(r)) = (
        PyInt::from_value(&mirror),
        PyInt::from_value(&registry_revision),
    ) {
        if m < r {
            return Ok(row(
                result,
                "8",
                c::PLAN_REVIEW_STATUS_NEEDS_REVISION,
                "re-run the command's own publication step at the registry's revision \
                 (/apply-plan-review step 5, or /milestone-plan's publication point), then \
                 publish"
                    .to_owned(),
                vec![],
                None,
            ));
        }
    }
    let fresh = compute_fresh_plan_review_content_id(repo_root, work_item_id, io)?;
    let fresh_value = opt(&fresh);
    // `mirror == registry_revision == recorded_revision and fresh == recorded_id`
    let agrees = |recorded_revision: &Value, recorded_id: &Value| {
        py_eq(&mirror, &registry_revision)
            && py_eq(&registry_revision, recorded_revision)
            && py_eq(&fresh_value, recorded_id)
    };
    if is_status(c::PLAN_REVIEW_BINDING_PUBLISHED) {
        let published = &record["published"];
        if agrees(&published["plan_revision"], &published["review_content_id"]) {
            let verifies = match verify_plan_review_bundle(repo_root, work_item_id, Some(state), io)
            {
                Ok(binding) => py_eq(&binding["review_content_id"], &fresh_value),
                Err(e) if refusal(&e) => false,
                Err(e) => return Err(e),
            };
            return Ok(row(
                result,
                "9",
                c::PLAN_REVIEW_STATUS_PUBLISHED_UNBOUND,
                format!(
                    "{}; never re-advance the revision",
                    if verifies {
                        "bind only"
                    } else {
                        "regenerate, then bind"
                    }
                ),
                vec![
                    ("fresh_review_content_id", fresh_value),
                    ("bundle_verifies", Value::Bool(verifies)),
                ],
                None,
            ));
        }
    }
    if is_status(c::PLAN_REVIEW_BINDING_CONSUMED)
        && record["consumed"]["legacy"] == Value::Bool(false)
    {
        let consumed = &record["consumed"];
        if agrees(&consumed["plan_revision"], &consumed["review_content_id"]) {
            return Ok(row(
                result,
                "10",
                c::PLAN_REVIEW_STATUS_NEEDS_EDIT,
                normal,
                vec![("fresh_review_content_id", fresh_value)],
                None,
            ));
        }
    }
    validate_consumed_plan_review_content_ids(&Value::String(work_item_id.to_owned()), &work_item)?;
    let listed = match (
        &fresh,
        work_item.get(c::CONSUMED_PLAN_REVIEW_CONTENT_IDS_KEY),
    ) {
        (Some(f), Some(Value::Array(ids))) => ids.iter().any(|i| i.as_str() == Some(f)),
        _ => false,
    };
    if listed {
        return Ok(row(
            result,
            "10",
            c::PLAN_REVIEW_STATUS_NEEDS_EDIT,
            normal,
            vec![("fresh_review_content_id", fresh_value)],
            None,
        ));
    }
    Ok(row(
        result,
        "11",
        c::PLAN_REVIEW_STATUS_EDIT_IN_PROGRESS,
        normal,
        vec![("fresh_review_content_id", fresh_value)],
        None,
    ))
}

/// `assert_plan_review_bundle_bound(repo_root, work_item_id, *, state=None)` (line 17763): the
/// readers' binding check. Re-runs the verifier through `plan_review_publication_status` and
/// requires a `BOUND` row; returns its advisory string for a `bundle_id` differing from
/// `current_bundle_id`, else `None`. A drifted content is `ReviewedContentDriftError`, any other
/// refusing row `PlanReviewBundleUnverifiedError`, a non-ready phase `PlanReviewNotReadyError`.
pub fn assert_plan_review_bundle_bound(
    repo_root: &Path,
    work_item_id: &str,
    state: Option<&Value>,
    io: &ReviewIo,
) -> R<Option<String>> {
    let state = state_or_worktree(repo_root, state)?;
    let work_item = work_item_of(&state, work_item_id)?;
    let phase = get(&work_item, "phase")?;
    if !in_frozenset(phase, c::PLAN_REVIEW_READY_PHASES)? {
        return Err(wf(
            "PlanReviewNotReadyError",
            format!(
                "{} is at {}, not a ready plan-review phase -- no bound bundle to read",
                py_repr_str(work_item_id),
                py_repr_value(phase)
            ),
        ));
    }
    let status = plan_review_publication_status(repo_root, &state, work_item_id, io)?;
    if status.str_field("status") == c::PLAN_REVIEW_STATUS_BOUND {
        return Ok(match status.fields.get("advisory") {
            Some(Value::String(text)) => Some(text.clone()),
            _ => None,
        });
    }
    let message = format!(
        "{} (row {}). Remedy: {}",
        status.str_field("detail"),
        status.str_field("row"),
        status.str_field("remedy")
    );
    let class = if status.str_field("status") == c::PLAN_REVIEW_STATUS_CONTENT_DRIFTED {
        "ReviewedContentDriftError"
    } else {
        "PlanReviewBundleUnverifiedError"
    };
    Err(wf(class, message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_answers_not_implemented() {
        let e = NotPorted
            .plan_stage_worktree_id(Path::new("."), "wi-1")
            .unwrap_err();
        assert_eq!(e.class_name(), "NotImplementedError");
        let e = NotPorted
            .implementation_stage_id(Path::new("."), &Value::Null, &Value::Null, "wi-1", "a")
            .unwrap_err();
        assert_eq!(e.class_name(), "NotImplementedError");
    }

    #[test]
    fn the_worktree_source_answers_the_ported_plan_stage_id() {
        // No state file under the root: the port's own refusal comes back, the same one a
        // direct call gives, and never the stand-in's NotImplementedError.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-repo-for-2c-gamma");
        let git = crate::git::FakeGit::new();
        let via = WorktreeContent { git: &git }
            .plan_stage_worktree_id(&root, "wi-1")
            .unwrap_err();
        let direct = compute_review_content_id_plan_stage_for_work_item(&git, &root, "wi-1", None)
            .unwrap_err();
        assert_ne!(via.class_name(), "NotImplementedError");
        assert_eq!(via.class_name(), direct.class_name());
        assert_eq!(format!("{via:?}"), format!("{direct:?}"));
        let e = WorktreeContent { git: &git }
            .implementation_stage_id(&root, &Value::Null, &Value::Null, "wi-1", "a")
            .unwrap_err();
        assert_eq!(e.class_name(), "NotImplementedError");
    }
}
