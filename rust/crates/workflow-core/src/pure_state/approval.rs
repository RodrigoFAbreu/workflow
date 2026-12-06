//! The commit-source checks of an approval record (slice 3c-4a): `approval_review_content_id`,
//! `verify_post_approval_manifest_match` and `assert_committed_plan_approval_closure`.
//!
//! All three reach git through the [`GitRunner`] seam (`git ls-tree`, `rev-parse`, `diff`, `show`
//! through the ported fingerprint functions); none reads the working tree. The work item and the
//! approval record are decoded JSON a hand edit may have broken, so wrong types raise CPython's
//! own exceptions (D-011).

use std::path::Path;

use serde_json::Value;

use super::validate_leaf::get;
use crate::fingerprint::{
    artifacts_path_for_work_item, validate_work_item_id, validate_work_item_type,
};
use crate::fingerprint_git::{
    compute_review_content_id_implementation_stage_at_commit,
    compute_review_content_id_plan_stage_at_commit_for_work_item_base,
    load_implementation_stage_classification,
};
use crate::git::GitRunner;
use crate::git_fingerprint::snapshot_commit;
use crate::pyfmt::ops::{py_iter, py_subscript};
use crate::pyfmt::{py_eq, py_repr_value, py_str_value, py_type_name};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: impl Into<String>) -> Error {
    Error::workflow(class, message)
}

/// `str(work_item_id)` of a work item id the plan-stage resolver validates first: anything but a
/// `str` is `InvalidWorkItemIdError`.
fn id_text(work_item_id: &Value) -> R<&str> {
    match work_item_id {
        Value::String(s) => Ok(s),
        other => {
            validate_work_item_id(other)?;
            unreachable!("a value that is not a str never validates as a work item id")
        }
    }
}

/// `approval_review_content_id(repo_root, *, stage, base_commit, work_item_type, work_item_id,
/// head="HEAD", artifacts_path)` (line 2423): the `review_content_id` recomputed at `head` from
/// the committed content for an approval `stage`. `plan` hashes the plan-stage projection (its
/// metadata resolved as declared at `head`, `base_commit` standing in for the declared base
/// unless it is `null`); `implementation` hashes the implementation-stage projection, loaded from
/// the tracked artifact declarations at `artifacts_path`. Any other stage is
/// `InvalidApprovalRecordError`. The order of the implementation branch is Python's: the
/// declarations are read first, then the id and the type are validated, then the base is
/// resolved.
#[allow(clippy::too_many_arguments)]
pub fn approval_review_content_id(
    git: &dyn GitRunner,
    repo_root: &Path,
    stage: &Value,
    base_commit: &Value,
    work_item_type: &Value,
    work_item_id: &Value,
    head: &str,
    artifacts_path: &str,
) -> R<String> {
    match stage.as_str() {
        Some("plan") => {
            let id = id_text(work_item_id)?;
            let (digest, _) = compute_review_content_id_plan_stage_at_commit_for_work_item_base(
                git,
                repo_root,
                id,
                head,
                Some(base_commit),
            )?;
            Ok(digest)
        }
        Some("implementation") => implementation_review_content_id(
            git,
            repo_root,
            base_commit,
            work_item_type,
            work_item_id,
            &Value::String(head.to_owned()),
            artifacts_path,
        ),
        _ => Err(wf(
            "InvalidApprovalRecordError",
            format!("unknown approval stage: {}", py_repr_value(stage)),
        )),
    }
}

/// The `stage="implementation"` branch of [`approval_review_content_id`] with `head` as decoded
/// (slice GP-3's `identity_at` passes a stored fact's or record's `head`, any JSON value): the
/// declarations at `artifacts_path` are read first, then the id and the type are validated, then
/// `head` is formatted with `str()` into `rev-parse` (its `repr()` in the refusal).
#[allow(clippy::too_many_arguments)]
pub(crate) fn implementation_review_content_id(
    git: &dyn GitRunner,
    repo_root: &Path,
    base_commit: &Value,
    work_item_type: &Value,
    work_item_id: &Value,
    head: &Value,
    artifacts_path: &str,
) -> R<String> {
    let class = load_implementation_stage_classification(git, repo_root, artifacts_path, None)?;
    validate_work_item_id(work_item_id)?;
    validate_work_item_type(work_item_type)?;
    let (digest, _) = compute_review_content_id_implementation_stage_at_commit(
        git,
        repo_root,
        base_commit,
        head,
        work_item_type.as_str().expect("validated"),
        work_item_id.as_str().expect("validated"),
        &class,
    )?;
    Ok(digest)
}

/// `approval_is_current(repo_root, work_item, *, stage, base_commit, head="HEAD")` (line 2472):
/// the record of `stage` (`plan_approval` for `plan`, `technical_approval` otherwise) is
/// `CURRENT` and the `review_content_id` recomputed at `head` is its
/// `approved_review_content_id`. `False` without a record or with another status. The keyword
/// arguments of the recomputation are evaluated in Python's order (`work_item_type`,
/// `work_item_id`, then the artifacts path). Ported with slice GP-3, whose acceptance evaluation
/// calls it.
pub fn approval_is_current(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    stage: &Value,
    base_commit: &Value,
    head: &str,
) -> R<bool> {
    let record_field = if stage.as_str() == Some("plan") {
        "plan_approval"
    } else {
        "technical_approval"
    };
    let record = get(work_item, record_field)?;
    if record.is_null() || get(record, "status")?.as_str() != Some("CURRENT") {
        return Ok(false);
    }
    let work_item_type = py_subscript(work_item, "work_item_type")?;
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let artifacts_path = artifacts_path_text(work_item_id)?;
    let current = approval_review_content_id(
        git,
        repo_root,
        stage,
        base_commit,
        work_item_type,
        work_item_id,
        head,
        &artifacts_path,
    )?;
    Ok(py_eq(
        &Value::String(current),
        py_subscript(record, "approved_review_content_id")?,
    ))
}

/// `verify_post_approval_manifest_match(repo_root, work_item, *, stage, base_commit, commit,
/// expected_review_content_id=None)` (line 2548): the record the work item carries for `stage`
/// (`plan_approval` for `plan`, `technical_approval` otherwise) names a `review_content_id` that
/// the content committed at `commit` recomputes to. A work item without such a record is
/// `MissingApprovalRecordError`; a record naming another id than `expected_review_content_id` (when
/// given) is `CommittedApprovalRecordMismatchError`, before any recomputation; a recomputation
/// that differs is `PostApprovalManifestMismatchError`.
pub fn verify_post_approval_manifest_match(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    stage: &Value,
    base_commit: &Value,
    commit: &str,
    expected_review_content_id: Option<&Value>,
) -> R<()> {
    let record_field = if stage.as_str() == Some("plan") {
        "plan_approval"
    } else {
        "technical_approval"
    };
    let is_dict = work_item.is_object();
    let record = if is_dict {
        get(work_item, record_field)?
    } else {
        &Value::Null
    };
    let recorded = if record.is_object() {
        get(record, "approved_review_content_id")?
    } else {
        &Value::Null
    };
    let Value::String(recorded) = recorded else {
        let id = if is_dict {
            get(work_item, "work_item_id")?.clone()
        } else {
            Value::Null
        };
        return Err(wf(
            "MissingApprovalRecordError",
            format!(
                "{}/{}: the work item handed to the post-commit verifier carries no \
                 {record_field} record with an approved_review_content_id -- pass the work item \
                 derived from the committed state (verify_plan_approval_commit), never the \
                 command's own pre-commit copy",
                py_str_value(&id),
                py_str_value(stage),
            ),
        ));
    };
    let recorded_value = Value::String(recorded.clone());
    if let Some(expected) = expected_review_content_id.filter(|v| !v.is_null()) {
        if !py_eq(&recorded_value, expected) {
            return Err(wf(
                "CommittedApprovalRecordMismatchError",
                format!(
                    "{}/{}: the {record_field} record names {}, but the committed transaction \
                     pinned {}",
                    py_str_value(get(work_item, "work_item_id")?),
                    py_str_value(stage),
                    py_repr_value(&recorded_value),
                    py_repr_value(expected),
                ),
            ));
        }
    }
    let work_item_type = py_subscript(work_item, "work_item_type")?;
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let artifacts_path = artifacts_path_text(work_item_id)?;
    let actual = approval_review_content_id(
        git,
        repo_root,
        stage,
        base_commit,
        work_item_type,
        work_item_id,
        commit,
        &artifacts_path,
    )?;
    if actual != *recorded {
        return Err(wf(
            "PostApprovalManifestMismatchError",
            format!(
                "{}/{}: commit {commit} recomputes to {}, expected {} (approved_review_content_id)",
                py_str_value(work_item_id),
                py_str_value(stage),
                py_repr_value(&Value::String(actual)),
                py_repr_value(&recorded_value),
            ),
        ));
    }
    Ok(())
}

/// `fingerprint.artifacts_path_for_work_item(work_item_id)` of any decoded id.
pub(crate) fn artifacts_path_text(work_item_id: &Value) -> R<String> {
    Ok(artifacts_path_for_work_item(id_text(work_item_id)?)?)
}

/// The text `subprocess.run` makes of a path argument: a `str` only.
fn path_arg(path: &Value) -> R<&str> {
    path.as_str().ok_or_else(|| {
        Error::builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                py_type_name(path)
            ),
        )
    })
}

/// `assert_committed_plan_approval_closure(repo_root, commit, *, review_content_manifest,
/// removal_paths)` (line 2976): every path of the approved manifest is at `commit` exactly as
/// approved (`omitted from` the commit when it equals the parent's, `differs in` it otherwise) and
/// every removal path is absent there; `CommittedProtectedContentMismatchError` names the path.
pub fn assert_committed_plan_approval_closure(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    review_content_manifest: &Value,
    removal_paths: &Value,
) -> R<()> {
    for entry in py_iter(review_content_manifest)? {
        let path = py_subscript(&entry, "path")?;
        let committed = snapshot_commit(git, repo_root, commit, path_arg(path)?)?;
        let mut approved = serde_json::Map::new();
        for field in ["exists", "mode", "blob"] {
            approved.insert(field.to_owned(), py_subscript(&entry, field)?.clone());
        }
        let approved = Value::Object(approved);
        if !py_eq(&committed, &approved) {
            let parent = snapshot_commit(git, repo_root, &format!("{commit}^"), path_arg(path)?)?;
            let omitted = if py_eq(&committed, &parent) {
                "omitted from"
            } else {
                "differs in"
            };
            return Err(wf(
                "CommittedProtectedContentMismatchError",
                format!(
                    "protected path {} is {omitted} commit {commit}: committed {}, approved {}",
                    py_str_value(path),
                    py_repr_value(&committed),
                    py_repr_value(&approved),
                ),
            ));
        }
    }
    for path in py_iter(removal_paths)? {
        let snapshot = snapshot_commit(git, repo_root, commit, path_arg(&path)?)?;
        if snapshot.get("exists") == Some(&Value::Bool(true)) {
            return Err(wf(
                "CommittedProtectedContentMismatchError",
                format!(
                    "removal member {} is still present at commit {commit}",
                    py_str_value(&path)
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{FakeGit, GitOutput};
    use serde_json::json;

    fn msg<T>(r: R<T>) -> String {
        r.err()
            .map(|e| format!("{}: {}", e.class_name(), e.message()))
            .unwrap_or_default()
    }

    fn root() -> &'static Path {
        Path::new(".")
    }

    #[test]
    fn an_unknown_stage_is_refused_before_any_git_call() {
        let git = FakeGit::new();
        let e = approval_review_content_id(
            &git,
            root(),
            &json!("PLAN"),
            &Value::Null,
            &Value::Null,
            &Value::Null,
            "HEAD",
            "a.json",
        );
        assert_eq!(
            msg(e),
            "InvalidApprovalRecordError: unknown approval stage: 'PLAN'"
        );
        assert!(git.calls().is_empty());
    }

    #[test]
    fn the_plan_stage_validates_the_id_before_it_reads_anything() {
        let git = FakeGit::new();
        let e = approval_review_content_id(
            &git,
            root(),
            &json!("plan"),
            &Value::Null,
            &json!("process"),
            &json!(5),
            "HEAD",
            "a.json",
        );
        assert_eq!(msg(e), "InvalidWorkItemIdError: 5");
        assert!(git.calls().is_empty());
    }

    #[test]
    fn a_missing_record_names_the_item_and_the_stage() {
        let git = FakeGit::new();
        let wi = json!({"work_item_id": "wi", "plan_approval": {}});
        let e = verify_post_approval_manifest_match(
            &git,
            root(),
            &wi,
            &json!("plan"),
            &Value::Null,
            "abc",
            None,
        );
        assert!(msg(e).starts_with(
            "MissingApprovalRecordError: wi/plan: the work item handed to the post-commit \
             verifier carries no plan_approval record"
        ));
        let e = verify_post_approval_manifest_match(
            &git,
            root(),
            &json!([]),
            &json!("implementation"),
            &Value::Null,
            "abc",
            None,
        );
        assert!(msg(e).starts_with("MissingApprovalRecordError: None/implementation: "));
    }

    #[test]
    fn the_pinned_id_is_compared_before_any_recomputation() {
        let git = FakeGit::new();
        let wi = json!({"plan_approval": {"approved_review_content_id": "aa"}});
        let e = verify_post_approval_manifest_match(
            &git,
            root(),
            &wi,
            &json!("plan"),
            &Value::Null,
            "abc",
            Some(&json!("bb")),
        );
        assert_eq!(
            msg(e),
            "CommittedApprovalRecordMismatchError: None/plan: the plan_approval record names \
             'aa', but the committed transaction pinned 'bb'"
        );
        assert!(git.calls().is_empty());
    }

    #[test]
    fn a_null_pin_is_no_pin() {
        let git = FakeGit::new();
        let wi = json!({"plan_approval": {"approved_review_content_id": "aa"}});
        let e = verify_post_approval_manifest_match(
            &git,
            root(),
            &wi,
            &json!("plan"),
            &Value::Null,
            "abc",
            Some(&Value::Null),
        );
        assert_eq!(msg(e), "KeyError: 'work_item_type'");
    }

    #[test]
    fn the_closure_asks_git_per_path_and_names_the_first_difference() {
        let git = FakeGit::new();
        let ls = |blob: &str| {
            Ok(GitOutput {
                status: 0,
                stdout: format!("100644 blob {blob}\tdocs/plan.md\n").into_bytes(),
                stderr: Vec::new(),
            })
        };
        git.push(ls("1111111111111111111111111111111111111111"));
        git.push(ls("1111111111111111111111111111111111111111"));
        let manifest = json!([{"path": "docs/plan.md", "exists": true, "mode": "100644",
                               "blob": "2222222222222222222222222222222222222222"}]);
        let e = assert_committed_plan_approval_closure(&git, root(), "abc", &manifest, &json!([]));
        assert_eq!(
            msg(e),
            "CommittedProtectedContentMismatchError: protected path docs/plan.md is omitted from \
             commit abc: committed {'exists': True, 'mode': '100644', 'blob': \
             '1111111111111111111111111111111111111111'}, approved {'exists': True, 'mode': \
             '100644', 'blob': '2222222222222222222222222222222222222222'}"
        );
        assert_eq!(git.calls().len(), 2);
    }

    #[test]
    fn a_path_that_is_not_text_is_the_subprocess_typeerror() {
        let git = FakeGit::new();
        let manifest = json!([{"path": 5}]);
        let e = assert_committed_plan_approval_closure(&git, root(), "abc", &manifest, &json!([]));
        assert_eq!(
            msg(e),
            "TypeError: expected str, bytes or os.PathLike object, not int"
        );
    }
}
