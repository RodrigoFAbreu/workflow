//! Slice P4 of the protocol port: `resolve-artifact` of `workflow_protocol.py` (Workflow
//! 2.29.19).
//!
//! The five resolvers of `ARTIFACT_KINDS` (`_feedback_file`, `_review_bundle`,
//! `_plan_review_inputs`, `_plan_document`, `_functional_checklist`) and `op_resolve_artifact`.
//! Nothing here re-ports a layout rule: the feedback, bundle and plan-inputs directories are
//! `fingerprint_io::{resolve_feedback_dir, resolve_bundle_dir}` and
//! `fingerprint::resolve_plan_review_inputs_dir`, the work item and the basis are slice P2's,
//! the state read is slice P3's.
//!
//! Arguments are decoded JSON values (a hand-edited state, D-011): a work item that is not an
//! object is `AttributeError: '<type>' object has no attribute 'get'`, a work item id that is
//! not a `str` is `InvalidWorkItemIdError` (the fingerprint validator), an unhashable `phase` is
//! the set-element `TypeError`. A resolver answers the repo-root-relative `Path` as pathlib
//! spells it, or `None` (`plan_document` without a plan).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants as c;
use crate::fingerprint::{resolve_plan_review_inputs_dir, validate_work_item_id};
use crate::fingerprint_io::{resolve_bundle_dir, resolve_feedback_dir};
use crate::git::GitRunner;
use crate::protocol_catalogue::ARTIFACT_KIND_NAMES;
use crate::protocol_constants::{FUNCTIONAL_REVIEW_FILE, PLAN_STAGE_PHASES, REVIEW_FEEDBACK_FILE};
use crate::protocol_helpers::{basis, work_item_of, ProtocolError, Raised};
use crate::protocol_verify::load_valid_state;
use crate::pyfmt::ops::{py_get, py_key, Hashing, PyKey};
use crate::pyfmt::os::{py_exists, py_join};
use crate::pyfmt::{py_path_str, py_repr_list, py_repr_value};

/// The work item id as a `str`: any other value is refused by the fingerprint validator
/// (`InvalidWorkItemIdError`), which every resolver reaches first.
fn id_text(work_item_id: &Value) -> Result<&str, Raised> {
    match work_item_id.as_str() {
        Some(s) => Ok(s),
        None => Err(validate_work_item_id(work_item_id)
            .expect_err("a value that is not a str is never a work item id")
            .into()),
    }
}

/// `_feedback_file(name)`'s resolver: `resolve_feedback_dir(repo_root, work_item_id) / name`.
pub fn feedback_file(
    name: &str,
    repo_root: &Path,
    work_item_id: &Value,
    _work_item: &Value,
) -> Result<PathBuf, Raised> {
    let dir = resolve_feedback_dir(repo_root, id_text(work_item_id)?)?;
    Ok(py_join(&dir, Path::new(name)))
}

/// `_review_bundle`: the plan stage's bundle for a phase in `PLAN_STAGE_PHASES` (a frozenset:
/// the phase is hashed), else the compatibility bundle.
pub fn review_bundle(
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
) -> Result<PathBuf, Raised> {
    let phase = py_get(work_item, "phase")?.unwrap_or(&Value::Null);
    let plan_stage = match py_key(phase, Hashing::SetElement)? {
        PyKey::Str(s) => PLAN_STAGE_PHASES.contains(&s.as_str()),
        _ => false,
    };
    let id = id_text(work_item_id)?;
    Ok(resolve_bundle_dir(
        repo_root,
        id,
        plan_stage.then_some("plan"),
    )?)
}

/// `_plan_review_inputs`: `.ai-review/<id>/plan-inputs`.
pub fn plan_review_inputs(
    _repo_root: &Path,
    work_item_id: &Value,
    _work_item: &Value,
) -> Result<PathBuf, Raised> {
    Ok(PathBuf::from(resolve_plan_review_inputs_dir(id_text(
        work_item_id,
    )?)?))
}

/// `_plan_document`: `Path(plan_path)` for a non-empty `str` `plan_path`, else `None`.
pub fn plan_document(
    _repo_root: &Path,
    _work_item_id: &Value,
    work_item: &Value,
) -> Result<Option<PathBuf>, Raised> {
    Ok(match py_get(work_item, "plan_path")? {
        Some(Value::String(s)) if !s.is_empty() => Some(PathBuf::from(py_path_str(s))),
        _ => None,
    })
}

/// `_functional_checklist`: `Path(workflow_state.FUNCTIONAL_CHECKLIST_PATH)`.
pub fn functional_checklist(
    _repo_root: &Path,
    _work_item_id: &Value,
    _work_item: &Value,
) -> Result<PathBuf, Raised> {
    Ok(PathBuf::from(py_path_str(c::FUNCTIONAL_CHECKLIST_PATH)))
}

/// `ARTIFACT_KINDS[kind](repo_root, work_item_id, work_item)` for a kind of the table. Only
/// `op_resolve_artifact` calls it, after the membership test; a name that is not in
/// `ARTIFACT_KIND_NAMES` is a defect of this module (the unit test below covers every name).
pub(crate) fn resolve_kind(
    kind: &str,
    repo_root: &Path,
    work_item_id: &Value,
    work_item: &Value,
) -> Result<Option<PathBuf>, Raised> {
    match kind {
        "review_feedback" => {
            feedback_file(REVIEW_FEEDBACK_FILE, repo_root, work_item_id, work_item).map(Some)
        }
        "functional_review" => {
            feedback_file(FUNCTIONAL_REVIEW_FILE, repo_root, work_item_id, work_item).map(Some)
        }
        "review_bundle" => review_bundle(repo_root, work_item_id, work_item).map(Some),
        "plan_review_inputs" => plan_review_inputs(repo_root, work_item_id, work_item).map(Some),
        "plan_document" => plan_document(repo_root, work_item_id, work_item),
        "functional_checklist" => {
            functional_checklist(repo_root, work_item_id, work_item).map(Some)
        }
        other => unreachable!("{other:?} is not an artifact kind"),
    }
}

/// `op_resolve_artifact(repo_root, args)` with `args.kind` and `args.work_item`: the result
/// `{kind, path, exists, basis}` (the CLI envelope is slice P8). `path` is `.as_posix()` of the
/// resolved path, `exists` is `(repo_root / path).exists()` (symbolic links followed, any
/// `OSError` is `False`).
pub fn op_resolve_artifact(
    git: &dyn GitRunner,
    repo_root: &Path,
    kind: &Value,
    work_item_id: &Value,
) -> Result<Value, Raised> {
    // `args.kind not in ARTIFACT_KINDS`: a dict, so the kind is hashed first.
    let known = match py_key(kind, Hashing::DictKey)? {
        PyKey::Str(s) => ARTIFACT_KIND_NAMES.contains(&s.as_str()),
        _ => false,
    };
    if !known {
        let mut sorted: Vec<String> = ARTIFACT_KIND_NAMES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        sorted.sort();
        return Err(ProtocolError::new(
            "invalid_request",
            format!(
                "unknown artifact kind {}; expected one of {}",
                py_repr_value(kind),
                py_repr_list(&sorted)
            ),
            None,
        )
        .into());
    }
    let kind_text = kind.as_str().expect("a known kind is a str");
    let state = load_valid_state(git, repo_root)?;
    let work_item = work_item_of(&state, work_item_id)?;
    let path = resolve_kind(kind_text, repo_root, work_item_id, &work_item)?;
    let mut out = Map::new();
    out.insert("kind".to_owned(), kind.clone());
    out.insert(
        "path".to_owned(),
        path.as_deref()
            .map_or(Value::Null, |p| Value::String(py_path_str_of(p))),
    );
    out.insert(
        "exists".to_owned(),
        Value::Bool(
            path.as_deref()
                .is_some_and(|p| py_exists(&py_join(repo_root, p))),
        ),
    );
    out.insert(
        "basis".to_owned(),
        basis(git, repo_root, &state, work_item_id)?,
    );
    Ok(Value::Object(out))
}

/// `path.as_posix()` of a resolved path.
pub fn py_path_str_of(path: &Path) -> String {
    crate::pyfmt::os::path_text(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(p: Result<PathBuf, Raised>) -> String {
        py_path_str_of(&p.expect("resolves"))
    }

    #[test]
    fn the_static_resolvers_are_pathlib_paths() {
        let root = Path::new(".");
        let wi = json!({});
        assert_eq!(
            text(functional_checklist(root, &json!("x"), &wi)),
            "docs/ACTIVE_MILESTONE.md"
        );
        assert_eq!(
            text(plan_review_inputs(root, &json!("wi"), &wi)),
            ".ai-review/wi/plan-inputs"
        );
    }

    #[test]
    fn a_plan_document_is_normalised_and_an_empty_one_is_none() {
        let root = Path::new(".");
        let got = |v: Value| {
            plan_document(root, &json!("wi"), &json!({"plan_path": v}))
                .unwrap()
                .map(|p| p.as_os_str().to_str().unwrap().to_owned())
        };
        assert_eq!(got(json!("a//b/./c/")).as_deref(), Some("a/b/c"));
        assert_eq!(got(json!("//a")).as_deref(), Some("//a"));
        assert_eq!(got(json!("///a")).as_deref(), Some("/a"));
        assert_eq!(got(json!("")), None);
        assert_eq!(got(json!(1)), None);
        assert_eq!(got(json!(null)), None);
    }

    #[test]
    fn every_name_of_the_kind_table_has_a_resolver() {
        let wi = json!({"plan_path": "p.md"});
        for name in ARTIFACT_KIND_NAMES {
            resolve_kind(name, Path::new("."), &json!("wi"), &wi)
                .unwrap_or_else(|e| panic!("{name}: {}", e.message()));
        }
    }

    #[test]
    fn a_work_item_that_is_not_an_object_is_an_attribute_error() {
        let e = plan_document(Path::new("."), &json!("wi"), &json!([1])).unwrap_err();
        assert_eq!(e.class_name(), "AttributeError");
        assert_eq!(e.message(), "'list' object has no attribute 'get'");
    }

    #[test]
    fn an_id_that_is_not_a_str_is_refused_by_the_validator() {
        let e = review_bundle(Path::new("."), &json!(7), &json!({})).unwrap_err();
        assert_eq!(e.class_name(), "InvalidWorkItemIdError");
        assert_eq!(e.message(), "7");
    }

    #[test]
    fn a_phase_that_is_unhashable_is_refused_before_the_id() {
        let e = review_bundle(Path::new("."), &json!(7), &json!({"phase": []})).unwrap_err();
        assert_eq!(e.class_name(), "TypeError");
    }

    /// A state file with one item (`wi`, phase IMPLEMENTING, the given `plan_path`) in a scratch
    /// repository root.
    fn repo_with_item(tag: &str, plan_path: &str) -> crate::testdir::TestDir {
        let root = crate::testdir::TestDir::new(tag);
        std::fs::create_dir_all(root.join("docs/ai-workflow")).unwrap();
        let state = json!({"schema_version": 1, "active_work_item_id": null, "work_items": {"wi": {
            "work_item_type": "process", "work_item_kind": "process", "work_item_id": "wi",
            "parent_work_item_id": null, "governing_workflow_version": "1", "phase": "IMPLEMENTING",
            "checkpoints": {}, "plan_review_stages": null, "plan_revision": 1, "state_revision": 1,
            "plan_path": plan_path}}});
        std::fs::write(root.join(c::DEFAULT_STATE_PATH), state.to_string()).unwrap();
        root
    }

    fn no_head() -> crate::git::FakeGit {
        use crate::git::{FakeGit, GitOutput};
        let git = FakeGit::new();
        git.push(Ok(GitOutput {
            status: 128,
            stdout: Vec::new(),
            stderr: Vec::new(),
        }));
        git
    }

    #[test]
    fn the_result_has_the_four_keys_and_the_path_text_of_pathlib() {
        let root = repo_with_item("p4-op", "docs//plan.md/");
        std::fs::write(root.join("docs/plan.md"), "x").unwrap();
        let got =
            op_resolve_artifact(&no_head(), &root, &json!("plan_document"), &json!("wi")).unwrap();
        assert_eq!(got["kind"], "plan_document");
        assert_eq!(got["path"].as_str().unwrap().as_bytes(), b"docs/plan.md");
        assert_eq!(got["exists"], true);
        assert_eq!(got["basis"]["head"], Value::Null);
        assert_eq!(got["basis"]["work_item_id"], "wi");
    }

    #[test]
    fn exists_follows_links_and_is_false_for_an_absent_or_dangling_path() {
        let root = repo_with_item("p4-exists", "link.md");
        let kind = json!("plan_document");
        let got = |root: &Path| {
            op_resolve_artifact(&no_head(), root, &kind, &json!("wi")).unwrap()["exists"].clone()
        };
        assert_eq!(got(&root), false);
        std::os::unix::fs::symlink("nowhere", root.join("link.md")).unwrap();
        assert_eq!(got(&root), false);
        std::fs::write(root.join("real.md"), "x").unwrap();
        std::fs::remove_file(root.join("link.md")).unwrap();
        std::os::unix::fs::symlink("real.md", root.join("link.md")).unwrap();
        assert_eq!(got(&root), true);
    }

    #[test]
    fn an_unknown_kind_is_refused_before_the_state_is_read() {
        let git = crate::git::FakeGit::new();
        let e = op_resolve_artifact(&git, Path::new("missing"), &json!("bogus"), &json!("wi"))
            .unwrap_err();
        assert_eq!(e.class_name(), "ProtocolError");
        assert!(e.message().starts_with(
            "unknown artifact kind 'bogus'; expected one of ['functional_checklist', "
        ));
        let e =
            op_resolve_artifact(&git, Path::new("missing"), &json!([1]), &json!("wi")).unwrap_err();
        assert_eq!(e.class_name(), "TypeError");
        assert!(git.calls().is_empty());
    }
}
