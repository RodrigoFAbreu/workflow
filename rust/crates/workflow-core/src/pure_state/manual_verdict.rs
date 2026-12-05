//! The ingest of a manual external review verdict (`D-OP-External`, slice 3c-3): the row
//! selection and its required fields, the verdict's parser, the two-stage rows' guards and the
//! stage baseline the ingest records.
//!
//! The guards read bundles through [`super::review_bundles`] and run git through the 4a seam
//! (`assert_local_generation_matches`); the baseline writes the stage-baseline files through the
//! ported fingerprint staging layer.

use std::io::Write;
use std::path::Path;

use serde_json::{Map, Value};

use super::raise;
use super::review_bundles::{
    assert_plan_review_bundle_bound, verify_implementation_review_bundle, ReviewIo,
};
use super::review_stages::{
    check_manual_stage_bundle_id_advisory, require_implementation_review_stage_version,
    require_v2_1_plan_review, validate_manual_implementation_review_preconditions,
    validate_manual_plan_review_preconditions,
};
use super::validate_leaf::{get, in_frozenset};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::feedback::{
    assert_manual_feedback_names_work_item, feedback_header_block, parse_review_feedback_header,
};
use crate::fingerprint::artifacts_path_for_work_item;
use crate::fingerprint_constants::{FEEDBACK_REVIEW_CONTENT_ID_LABEL, MANIFEST_FILENAME};
use crate::fingerprint_git::{
    assert_local_generation_matches, load_implementation_stage_classification,
    resolve_plan_stage_metadata,
};
use crate::fingerprint_io::{assert_bundle_not_rejected, resolve_bundle_dir};
use crate::fingerprint_manifest::compute_bundle_id;
use crate::fingerprint_staging::{
    record_stage_baseline, remove_stage_baseline, Cls, StageBaseline,
};
use crate::git::GitRunner;
use crate::ids::IdSource;
use crate::pyfmt::conv::{py_int_from_str, PyInt};
use crate::pyfmt::ops::{py_sorted, py_subscript};
use crate::pyfmt::os::{path_text, py_join};
use crate::pyfmt::{py_repr_str, py_repr_value, py_str_value, py_type_name};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `_manual_verdict_row_is_two_stage(work_item, *, stage, two_stage_only)` (line 18348): whether
/// `stage`'s ingest row for this item's governing version is a two-stage row; an unmatched version
/// is refused as `select_manual_verdict_row` documents.
pub fn manual_verdict_row_is_two_stage(
    work_item: &Value,
    stage: &str,
    two_stage_only: bool,
) -> Result<bool, WorkflowError> {
    if !c::MANUAL_VERDICT_STAGES.contains(&stage) {
        return Err(builtin(
            "ValueError",
            format!("unknown manual verdict stage {}", py_repr_str(stage)),
        ));
    }
    let version = get(work_item, "governing_workflow_version")?;
    if stage == "plan" {
        if in_frozenset(version, c::TWO_STAGE_PLAN_REVIEW_VERSIONS)? {
            return Ok(true);
        }
        if version.as_str() == Some("1") && !two_stage_only {
            return Ok(false);
        }
        require_v2_1_plan_review(work_item)?;
    }
    if version.as_str() == Some("2.2") {
        return Ok(true);
    }
    if matches!(version.as_str(), Some("1" | "2.1")) && !two_stage_only {
        return Ok(false);
    }
    require_implementation_review_stage_version(work_item)?;
    Err(builtin("AssertionError", "unreachable"))
}

/// `select_manual_verdict_row(work_item, *, stage, two_stage_only=False)` (line 18377):
/// `{stage, two_stage, phase}`, where `phase` is the row's accepted phase.
pub fn select_manual_verdict_row(
    work_item: &Value,
    stage: &str,
    two_stage_only: bool,
) -> Result<Value, WorkflowError> {
    let two_stage = manual_verdict_row_is_two_stage(work_item, stage, two_stage_only)?;
    let phase = match (stage, two_stage) {
        ("plan", true) => "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        ("plan", false) => "AWAITING_EXTERNAL_PLAN_REVIEW",
        (_, true) => "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
        (_, false) => "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
    };
    if get(work_item, "phase")?.as_str() != Some(phase) {
        let class = if stage == "plan" {
            "WrongPhaseForPlanReviewStageError"
        } else {
            "WrongPhaseForImplementationReviewStageError"
        };
        return Err(raise(
            class,
            format!(
                "{}: phase is {}, not {} -- no {stage}-stage manual verdict is accepted at \
                 governing version {} in this phase",
                py_str_value(py_subscript(work_item, "work_item_id")?),
                py_repr_value(get(work_item, "phase")?),
                py_repr_str(phase),
                py_repr_value(get(work_item, "governing_workflow_version")?)
            ),
        ));
    }
    let mut row = Map::new();
    row.insert("stage".to_owned(), Value::String(stage.to_owned()));
    row.insert("two_stage".to_owned(), Value::Bool(two_stage));
    row.insert("phase".to_owned(), Value::String(phase.to_owned()));
    Ok(Value::Object(row))
}

/// `_MANUAL_VERDICT_ROUND_RE.search(text)`, `^Round:[ \t]*(.*?)[ \t]*$` under `re.MULTILINE`: the
/// first line that starts with `Round:` (`^` follows a `\n` only), its text without the leading
/// and trailing blanks.
fn round_line(header: &str) -> Option<&str> {
    let blank = |c: char| c == ' ' || c == '\t';
    header.split('\n').find_map(|line| {
        let rest = line.strip_prefix("Round:")?;
        Some(rest.trim_start_matches(blank).trim_end_matches(blank))
    })
}

/// `parse_manual_verdict(verdict_text)` (line 18404): the verdict's fields
/// (`parse_review_feedback_header`) plus `round`, the text of a header-block `Round:` line or
/// `None`.
pub fn parse_manual_verdict(verdict_text: &str) -> Value {
    let mut fields = Map::new();
    for (key, value) in parse_review_feedback_header(verdict_text) {
        fields.insert(key.to_owned(), value.map_or(Value::Null, Value::String));
    }
    let round = round_line(feedback_header_block(verdict_text));
    fields.insert(
        "round".to_owned(),
        round.map_or(Value::Null, |r| Value::String(r.to_owned())),
    );
    Value::Object(fields)
}

/// `_POSITIVE_INTEGER_RE.match(text)`, `^[1-9][0-9]*$`: `$` also matches before a final newline.
fn is_positive_integer(text: &str) -> bool {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut chars = body.chars();
    chars.next().is_some_and(|c| ('1'..='9').contains(&c)) && chars.all(|c| c.is_ascii_digit())
}

/// `require_manual_verdict_fields(fields, *, two_stage)` (line 18416): `ManualVerdictHeaderError`
/// when a field the row requires is missing, or, at a two-stage row, when `Round:` is present but
/// not a positive integer. Returns `fields` with `round` an `int` or `None` (always `None` at a
/// feedback-only row).
pub fn require_manual_verdict_fields(
    fields: &Value,
    two_stage: bool,
) -> Result<Value, WorkflowError> {
    let required: &[&str] = if two_stage {
        &["status", "reviewer_role", "review_content_id"]
    } else {
        &[
            "status",
            "reviewed_bundle_id",
            "reviewed_base_commit",
            "work_item",
        ]
    };
    let label = |key: &str| match key {
        "status" => "Status:".to_owned(),
        "reviewer_role" => "Reviewer role:".to_owned(),
        "review_content_id" => format!(
            "a review_content_id label ({FEEDBACK_REVIEW_CONTENT_ID_LABEL}) in the header block, \
             before the first '## ' section that follows a field"
        ),
        "reviewed_bundle_id" => "Reviewed bundle ID:".to_owned(),
        "reviewed_base_commit" => "Reviewed base commit:".to_owned(),
        _ => "Work item:".to_owned(),
    };
    let mut missing = Vec::new();
    for key in required {
        if get(fields, key)?.is_null() {
            missing.push(label(key));
        }
    }
    if !missing.is_empty() {
        return Err(raise(
            "ManualVerdictHeaderError",
            format!(
                "the verdict is missing {} -- required at a {} ingest row. Nothing was written",
                missing.join(", "),
                if two_stage {
                    "two-stage"
                } else {
                    "feedback-only"
                }
            ),
        ));
    }
    let with_round = |round: Value| {
        let mut out = match fields {
            Value::Object(o) => o.clone(),
            _ => Map::new(),
        };
        out.insert("round".to_owned(), round);
        Value::Object(out)
    };
    if !two_stage {
        return Ok(with_round(Value::Null));
    }
    let stated = get(fields, "round")?;
    match stated {
        Value::Null | Value::Number(_) | Value::Bool(_) => Ok(fields.clone()),
        Value::String(text) => {
            if !is_positive_integer(text) {
                return Err(raise(
                    "ManualVerdictHeaderError",
                    format!(
                        "the verdict states Round: {}, not a positive integer. Nothing was \
                         written",
                        py_repr_str(text)
                    ),
                ));
            }
            Ok(with_round(py_int_from_str(text)?.to_value()))
        }
        other => Err(builtin(
            "TypeError",
            format!(
                "expected string or bytes-like object, got '{}'",
                py_type_name(other)
            ),
        )),
    }
}

/// `_manual_verdict_bundle_advisory(feedback_bundle_id, current_bundle_id)` (line 18483): the
/// advisory for a verdict that names no bundle, else the `bundle_id` comparison's.
pub fn manual_verdict_bundle_advisory(
    feedback_bundle_id: Option<&str>,
    current_bundle_id: &str,
) -> Option<String> {
    match feedback_bundle_id {
        None => Some(c::ABSENT_REVIEWED_BUNDLE_ID_ADVISORY.to_owned()),
        Some(id) => check_manual_stage_bundle_id_advisory(
            &Value::String(id.to_owned()),
            &Value::String(current_bundle_id.to_owned()),
        ),
    }
}

/// `_join_advisories(*advisories)` (line 18489): the advisories that are present (non-empty),
/// joined by `; `, or `None`.
pub fn join_advisories(advisories: &[Option<String>]) -> Option<String> {
    let present: Vec<&str> = advisories
        .iter()
        .filter_map(|a| a.as_deref())
        .filter(|a| !a.is_empty())
        .collect();
    (!present.is_empty()).then(|| present.join("; "))
}

fn str_field<'a>(fields: &'a Value, key: &str) -> Result<&'a str, WorkflowError> {
    let value = py_subscript(fields, key)?;
    value.as_str().ok_or_else(|| {
        builtin(
            "NotImplementedError",
            format!(
                "fields[{}] must be a str, not {}",
                py_repr_str(key),
                py_type_name(value)
            ),
        )
    })
}

/// What the guards run: git (`assert_local_generation_matches`) and the bundle readers.
pub struct GuardEnv<'a> {
    pub git: &'a dyn GitRunner,
    pub io: &'a ReviewIo<'a>,
}

/// `_two_stage_manual_verdict_guards(repo_root, state, work_item_id, *, stage, verdict_text,
/// fields)` (line 18494): the two-stage rows' guards in 2.6.0's command order, except the final
/// `assert_bundle_not_rejected`. Returns `{review_content_id, advisory}`: the recomputed content id
/// and the advisory.
pub fn two_stage_manual_verdict_guards(
    env: &GuardEnv,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
    verdict_text: &str,
    fields: &Value,
) -> R<Value> {
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    assert_manual_feedback_names_work_item(verdict_text, work_item_id)?;
    let (bound_advisory, current_content_id, current_bundle_id);
    if stage == "plan" {
        let bundle_rel = resolve_bundle_dir(repo_root, work_item_id, Some("plan"))?;
        let manifest = py_join(
            &py_join(repo_root, &bundle_rel),
            Path::new(MANIFEST_FILENAME),
        );
        assert_local_generation_matches(env.git, repo_root, &path_text(&manifest), false)?;
        assert_bundle_not_rejected(repo_root, work_item_id)?;
        bound_advisory =
            assert_plan_review_bundle_bound(repo_root, work_item_id, Some(state), env.io)?;
        current_content_id = env
            .io
            .content
            .plan_stage_worktree_id(repo_root, work_item_id)?;
        validate_manual_plan_review_preconditions(
            work_item,
            &current_content_id,
            str_field(fields, "reviewer_role")?,
            str_field(fields, "review_content_id")?,
        )?;
        current_bundle_id = compute_bundle_id(&py_join(repo_root, &bundle_rel), None)?.0;
    } else {
        bound_advisory = None;
        let verified =
            verify_implementation_review_bundle(repo_root, work_item_id, Some(state), env.io)?;
        let bundle_rel = resolve_bundle_dir(repo_root, work_item_id, None)?;
        let manifest = py_join(
            &py_join(repo_root, &bundle_rel),
            Path::new(MANIFEST_FILENAME),
        );
        assert_local_generation_matches(env.git, repo_root, &path_text(&manifest), false)?;
        assert_bundle_not_rejected(repo_root, work_item_id)?;
        current_content_id = str_field(&verified, "review_content_id")?.to_owned();
        validate_manual_implementation_review_preconditions(
            work_item,
            &current_content_id,
            str_field(fields, "reviewer_role")?,
            str_field(fields, "review_content_id")?,
        )?;
        current_bundle_id = str_field(&verified, "bundle_id")?.to_owned();
    }
    let reviewed = py_subscript(fields, "reviewed_bundle_id")?;
    if !matches!(reviewed, Value::Null | Value::String(_)) {
        return Err(builtin(
            "NotImplementedError",
            format!(
                "fields['reviewed_bundle_id'] must be a str or null, not {}",
                py_type_name(reviewed)
            ),
        )
        .into());
    }
    let advisory = join_advisories(&[
        bound_advisory,
        manual_verdict_bundle_advisory(reviewed.as_str(), &current_bundle_id),
    ]);
    let mut out = Map::new();
    out.insert(
        "review_content_id".to_owned(),
        Value::String(current_content_id),
    );
    out.insert(
        "advisory".to_owned(),
        advisory.map_or(Value::Null, Value::String),
    );
    Ok(Value::Object(out))
}

/// The outcome of the `try` of `_record_manual_stage_baseline`: the classification and the
/// revision (and head) the baseline records.
struct BaselineInputs {
    revision: Value,
    head: Value,
    classification: Cls,
}

fn baseline_inputs(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    work_item: &Value,
    stage: &str,
) -> R<BaselineInputs> {
    if stage == "plan" {
        let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
        let protected = py_sorted(&metadata.protected_paths.order())?;
        let dict_of = |d: &crate::pyfmt::ops::PyDict| {
            Cls::dict(
                d.items()
                    .iter()
                    .map(|(k, v)| (k.clone(), Cls::Json(v.clone())))
                    .collect(),
            )
        };
        let classification = Cls::dict(vec![
            (
                Value::String("protected_paths".to_owned()),
                Cls::List(protected.into_iter().map(Cls::Json).collect()),
            ),
            (
                Value::String("excluded_paths".to_owned()),
                dict_of(&metadata.excluded_paths)?,
            ),
            (
                Value::String("excluded_prefixes".to_owned()),
                dict_of(&metadata.excluded_prefixes)?,
            ),
        ])?;
        return Ok(BaselineInputs {
            revision: metadata.plan_revision,
            head: Value::Null,
            classification,
        });
    }
    let revision = py_subscript(work_item, "implementation_revision")?.clone();
    let head = py_subscript(work_item, "reviewed_implementation_head")?;
    let sets = load_implementation_stage_classification(
        git,
        repo_root,
        &artifacts_path_for_work_item(work_item_id)?,
        None,
    )?;
    let dict_of = |d: &crate::pyfmt::ops::PyDict| {
        Cls::dict(
            d.items()
                .iter()
                .map(|(k, v)| (k.clone(), Cls::Json(v.clone())))
                .collect(),
        )
    };
    let classification = Cls::dict(vec![
        (
            Value::String("protected_paths".to_owned()),
            dict_of(&sets.protected_paths)?,
        ),
        (
            Value::String("protected_prefixes".to_owned()),
            dict_of(&sets.protected_prefixes)?,
        ),
        (
            Value::String("excluded_paths".to_owned()),
            dict_of(&sets.excluded_paths)?,
        ),
        (
            Value::String("excluded_prefixes".to_owned()),
            dict_of(&sets.excluded_prefixes)?,
        ),
    ])?;
    let head = head.clone();
    Ok(BaselineInputs {
        revision,
        head,
        classification,
    })
}

/// The arguments of `_record_manual_stage_baseline` after the repository, the work item id and
/// the new state.
pub struct StageBaselineRequest<'a> {
    pub stage: &'a str,
    pub status: &'a str,
    pub review_content_id: &'a str,
    pub bundle_id: Option<&'a str>,
    pub verdict_text: &'a str,
    pub now: &'a str,
}

/// `_record_manual_stage_baseline(repo_root, work_item_id, new_state, *, stage, status,
/// review_content_id, bundle_id, verdict_text, now)` (line 18607): records what the manual stage
/// just reviewed and returns the `state_revision` the record carries, or `None` when none was
/// written. A failure to resolve the inputs prints one warning to `stderr`, removes the role's
/// record and returns `None`; it never fails the ingest.
pub fn record_manual_stage_baseline(
    git: &dyn GitRunner,
    ids: &dyn IdSource,
    stderr: &mut dyn Write,
    repo_root: &Path,
    work_item_id: &str,
    new_state: &Value,
    req: &StageBaselineRequest,
) -> R<Option<PyInt>> {
    let role = match req.stage {
        "plan" => c::MANUAL_EXTERNAL_PLAN_REVIEW,
        "implementation" => c::MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW,
        other => return Err(builtin("KeyError", py_repr_str(other)).into()),
    };
    let work_item = py_subscript(py_subscript(new_state, "work_items")?, work_item_id)?;
    let state_revision_value = py_subscript(work_item, "state_revision")?;
    let inputs = match baseline_inputs(git, repo_root, work_item_id, work_item, req.stage) {
        Ok(inputs) => inputs,
        Err(e) => {
            if e.class_name() == "NotImplementedError" {
                return Err(e);
            }
            let _ = writeln!(
                stderr,
                "warning: stage baseline not recorded ({}: {})",
                e.class_name(),
                e.message()
            );
            remove_stage_baseline(repo_root, work_item_id, role, None);
            return Ok(None);
        }
    };
    let state_revision = PyInt::from_value(state_revision_value).ok_or_else(|| {
        Error::builtin(
            "NotImplementedError",
            format!(
                "state_revision must be an int, not {}",
                py_type_name(state_revision_value)
            ),
        )
    })?;
    let written = record_stage_baseline(
        repo_root,
        work_item_id,
        &StageBaseline {
            stage: req.stage,
            role,
            verdict: req.status,
            review_content_id: req.review_content_id,
            bundle_id: req.bundle_id,
            revision: &inputs.revision,
            reviewed_implementation_head: &inputs.head,
            classification: &inputs.classification,
            verdict_text: req.verdict_text,
            now: req.now,
            state_revision: &state_revision,
        },
        ids,
        stderr,
    );
    Ok(written.then_some(state_revision))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_round_line_is_the_first_line_that_starts_with_round() {
        assert_eq!(round_line("a\nRound:\t 12 \t\nRound: 3"), Some("12"));
        assert_eq!(round_line("Round:"), Some(""));
        assert_eq!(round_line("  Round: 3\nround: 4"), None);
        // `^` follows a newline only: a carriage return does not start a line
        assert_eq!(round_line("x\rRound: 3"), None);
        assert_eq!(round_line("Round: 8\r"), Some("8\r"));
    }

    #[test]
    fn advisories_are_joined_without_the_empty_ones() {
        let a = |s: &str| Some(s.to_owned());
        assert_eq!(join_advisories(&[a("x"), None, a(""), a("y")]), a("x; y"));
        assert_eq!(join_advisories(&[None, a("")]), None);
    }

    #[test]
    fn a_positive_integer_may_end_in_one_newline() {
        assert!(is_positive_integer("7"));
        assert!(is_positive_integer("7\n"));
        assert!(!is_positive_integer("07"));
        assert!(!is_positive_integer("7\n\n"));
        assert!(!is_positive_integer(""));
        assert!(!is_positive_integer("\n"));
    }

    #[test]
    fn the_parsed_verdict_lists_its_fields_in_python_order() {
        let v = parse_manual_verdict("Status: APPROVE\nRound: 2\n");
        let k: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            k,
            [
                "status",
                "reviewed_bundle_id",
                "reviewed_base_commit",
                "work_item",
                "reviewer_role",
                "review_content_id",
                "reviewer_model",
                "round"
            ]
        );
    }
}
