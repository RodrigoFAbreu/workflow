//! The plan-approval members, the implementation-provenance interval, the legacy promotion and
//! the feedback-only manual verdict of `workflow_state.py` (port step 5f, first half). Each
//! function names its Python original and line (Workflow 2.29.19). Every git call goes through the
//! 4a seam ([`crate::git`]); the history lookups and interval classifiers of 5b to 5d, the
//! fingerprint resolvers of 2b/2c and the 3c helpers are called, never re-implemented. The gate
//! policy, forge and floor functions of the slice are in [`crate::git_transitions_5f_policy`].
//!
//! Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5f".

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{
    AMENDMENT_WITNESS_RESOLVING, DEFAULT_STATE_PATH, PLAN_APPROVAL_STAGING_FIRST_COMMIT,
    PLAN_APPROVAL_STAGING_MODES,
};
use crate::errors::is_a;
use crate::feedback::{
    assert_feedback_matches_bundle_value, assert_feedback_not_owned_by_other_work_item,
    assert_manual_feedback_names_work_item, parse_review_feedback_binding_fields,
};
use crate::fingerprint::{artifacts_path_for_work_item, naming_work_item, validate_work_item_id};
use crate::fingerprint_git::{
    compute_review_content_id_plan_stage_at_commit_for_work_item_base,
    load_implementation_stage_classification, resolve_plan_stage_approval_commit_paths,
    ImplementationClassification, PlanApprovalCommitPlan,
};
use crate::fingerprint_io::{assert_bundle_not_rejected, resolve_bundle_dir, resolve_feedback_dir};
use crate::fingerprint_manifest::{
    compute_bundle_id, read_plan_stage_manifest_base_commit,
    read_plan_stage_manifest_protected_paths,
};
use crate::git::{run_bytes, run_text, GitEnv, GitRunner};
use crate::git_fingerprint::snapshot_commit;
use crate::git_state::{is_ancestor, verify_staged_blob_sha256_value};
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5b::PathClasses;
use crate::git_transitions_5c as h;
use crate::git_transitions_5d as d;
use crate::git_transitions_5e_claims::{plus_one, with_state_lock};
use crate::git_transitions_5e_lifecycle::{get_v, obj, refusal, sv};
use crate::pure_state::amendment::pinned_resolution;
use crate::pure_state::approval::{approval_is_current, implementation_review_content_id};
use crate::pure_state::bundle_generation::bundle_generation_recovered_role_legal_committed_phases;
use crate::pure_state::manual_verdict::{require_manual_verdict_fields, select_manual_verdict_row};
use crate::pure_state::review_bundles::read_review_feedback;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_sorted, py_subscript, Hashing, PyDict};
use crate::pyfmt::os::{path_text, py_exists, py_is_file, py_is_symlink, py_join, read_bytes};
use crate::pyfmt::{
    decode_utf8_strict, py_eq, py_repr_str, py_repr_value, py_split_ws, py_str_value, py_strip,
    py_truthy, py_type_name,
};
use crate::pyjson::{loads_bytes, LoadsBytesError, LoadsError};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

fn builtin(class: &'static str, message: String) -> Error {
    Error::builtin(class, message)
}

/// `validate_work_item_id(work_item_id)` as the first statement of a fingerprint resolver: any
/// value but a valid id `str` is `InvalidWorkItemIdError(str(value))`.
pub(crate) fn vid(value: &Value) -> R<&str> {
    validate_work_item_id(value)?;
    Ok(value.as_str().expect("a valid id is a str"))
}

/// `artifacts_path_for_work_item(work_item_id).as_posix()` of a decoded id.
pub(crate) fn artifacts_of(value: &Value) -> R<String> {
    Ok(artifacts_path_for_work_item(vid(value)?)?)
}

/// `repo_root / path` of a decoded value: anything but a `str` is the `TypeError` of `/`.
pub(crate) fn div_path(root: &Path, path: &Value) -> R<PathBuf> {
    match path {
        Value::String(s) => Ok(py_join(root, Path::new(s))),
        other => Err(builtin(
            "TypeError",
            format!(
                "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                py_type_name(other)
            ),
        )),
    }
}

/// `os.path.lexists(path)`: an `lstat` that fails for any reason (a NUL included) is `False`.
pub(crate) fn lexists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// The classification as the four path-class slices the 5b/5d checks take.
pub(crate) fn with_classes<T>(
    c: &ImplementationClassification,
    f: impl FnOnce(&PathClasses<'_>) -> T,
) -> T {
    let (pp, ppre, ep, epre) = (
        c.protected_paths.str_keys(),
        c.protected_prefixes.str_keys(),
        c.excluded_paths.str_keys(),
        c.excluded_prefixes.str_keys(),
    );
    f(&PathClasses {
        protected_paths: &pp,
        protected_prefixes: &ppre,
        excluded_paths: &ep,
        excluded_prefixes: &epre,
    })
}

/// The `except` of `with fingerprint.naming_work_item(work_item_id, declaration=...)`.
pub(crate) fn naming<T>(result: R<T>, work_item_id: &str, declaration: Option<&str>) -> R<T> {
    result.map_err(|e| match e {
        Error::Workflow(w) => Error::Workflow(naming_work_item(w, work_item_id, declaration)),
        other => other,
    })
}

/// `_run(["git", "rev-parse", head], cwd=repo_root).strip()`.
pub(crate) fn rev_parse(git: &dyn GitRunner, repo_root: &Path, head: &str) -> R<String> {
    let out = run_text(git, &["git", "rev-parse", head], repo_root, GitEnv::Inherit)?;
    Ok(py_strip(&out).to_owned())
}

// ---------------------------------------------------------------------------------------------
// the pre-amendment snapshot
// ---------------------------------------------------------------------------------------------

fn unreproducible(message: String) -> Error {
    wf("AmendmentPreSnapshotUnreproducibleError", message)
}

/// `load_pre_amendment_snapshot(repo_root, work_item_id, plan_path, registry_path, entry)`
/// (workflow_state.py:2328): the plan text and the registry of one amendment entry, read from the
/// blobs its own `superseded_plan_approval.review_content_manifest` pins and cross-checked
/// against `pre_amendment_approval_commit`. Every argument is a decoded value: `work_item_id` is
/// only formatted, `plan_path` and `registry_path` go through `str()` (and `repr()` in the
/// decoding refusals), and the entry is read with Python's own failures.
pub fn load_pre_amendment_snapshot(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    plan_path: &Value,
    registry_path: &Value,
    entry: &Value,
) -> R<(String, Value)> {
    let superseded = match py_get(entry, "superseded_plan_approval")? {
        Some(v) => v.clone(),
        None => Value::Object(Map::new()),
    };
    let listed = get_v(&superseded, "review_content_manifest")?;
    let manifest = if py_truthy(&listed) {
        listed
    } else {
        Value::Array(Vec::new())
    };
    let mut by_path: PyDict = PyDict::new();
    for m in py_iter(&manifest)? {
        if m.is_object() {
            let key = get_v(&m, "path")?;
            let blob = get_v(&m, "blob")?;
            by_path.insert(&key, blob)?;
        }
    }
    let commit = get_v(entry, "pre_amendment_approval_commit")?;
    let id = py_str_value(work_item_id);

    let resolve_blob = |path: &str| -> R<Vec<u8>> {
        let blob = by_path.get(&sv(path))?.cloned().unwrap_or(Value::Null);
        if !py_truthy(&blob) {
            return Err(unreproducible(format!(
                "{id}: {} has no pinned blob in this amendment's own \
                 superseded_plan_approval.review_content_manifest",
                py_repr_str(path)
            )));
        }
        let commit_text = b::fspath_arg(&commit)?;
        let listed = match run_text(
            git,
            &[
                "git",
                "--literal-pathspecs",
                "ls-tree",
                commit_text,
                "--",
                path,
            ],
            repo_root,
            GitEnv::LiteralPathspec,
        ) {
            Ok(out) => out,
            Err(e) => {
                let e = Error::from(e);
                if !e.is_called_process() {
                    return Err(e);
                }
                return Err(unreproducible(format!(
                    "{id}: could not run 'git ls-tree {commit_text} -- {path}' to cross-check \
                     pinned blob {}: {}",
                    py_str_value(&blob),
                    e.message()
                )));
            }
        };
        let fields = py_split_ws(py_strip(&listed));
        let found = fields.get(2).map(|f| sv(f)).unwrap_or(Value::Null);
        if !py_eq(&found, &blob) {
            return Err(unreproducible(format!(
                "{id}: pinned blob {} for {} is not reachable from pre_amendment_approval_commit \
                 {commit_text} (git ls-tree reports {})",
                py_str_value(&blob),
                py_repr_str(path),
                py_repr_value(&found)
            )));
        }
        let found = found.as_str().expect("equal to a found str");
        match run_bytes(
            git,
            &["git", "cat-file", "-p", found],
            repo_root,
            GitEnv::Inherit,
            None,
        ) {
            Ok(bytes) => Ok(bytes),
            Err(e) => {
                let e = Error::from(e);
                if !e.is_called_process() {
                    return Err(e);
                }
                Err(unreproducible(format!(
                    "{id}: could not retrieve blob {found} for {} via 'git cat-file -p': {}",
                    py_repr_str(path),
                    e.message()
                )))
            }
        }
    };

    let plan_bytes = resolve_blob(&py_str_value(plan_path))?;
    let registry_bytes = resolve_blob(&py_str_value(registry_path))?;
    let Ok(plan_text) = decode_utf8_strict(&plan_bytes) else {
        return Err(unreproducible(format!(
            "{id}: {}'s pinned blob is not valid UTF-8",
            py_repr_value(plan_path)
        )));
    };
    let registry = match loads_bytes(&registry_bytes) {
        Ok(v) => v,
        Err(LoadsBytesError::Loads(LoadsError::Decode(_))) => {
            return Err(unreproducible(format!(
                "{id}: {}'s pinned blob is not valid JSON",
                py_repr_value(registry_path)
            )))
        }
        Err(LoadsBytesError::Unicode(e)) => {
            return Err(builtin("UnicodeDecodeError", e.to_string()))
        }
        Err(LoadsBytesError::Codec(e)) => return Err(builtin("UnicodeDecodeError", e.to_string())),
        Err(LoadsBytesError::Loads(e)) => return Err(e.into()),
    };
    Ok((plan_text, registry))
}

// ---------------------------------------------------------------------------------------------
// the plan-approval members
// ---------------------------------------------------------------------------------------------

/// `stage_plan_approval_commit_paths(repo_root, paths)` (workflow_state.py:2627): the
/// index-isolation precondition, `git add` of the present members and `git rm --cached` of the
/// absent ones (both literal), then the subset check of the staged diff. `paths` are decoded
/// values (a journal's `applicable_paths`): `repo_root / path` refuses anything but a `str`.
pub fn stage_plan_approval_commit_paths(
    git: &dyn GitRunner,
    repo_root: &Path,
    paths: &[Value],
) -> R<()> {
    b::assert_plan_approval_index_clean(git, repo_root)?;
    let mut present: Vec<&str> = Vec::new();
    for path in paths {
        let full = div_path(repo_root, path)?;
        if lexists(&full) {
            present.push(path.as_str().expect("a joined path is a str"));
        }
    }
    let absent: Vec<&str> = paths
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| !present.contains(p))
        .collect();
    if !present.is_empty() {
        let mut argv = vec!["git", "--literal-pathspecs", "add", "--"];
        argv.extend(present.iter().copied());
        run_text(git, &argv, repo_root, GitEnv::LiteralPathspec)?;
    }
    if !absent.is_empty() {
        let mut argv = vec![
            "git",
            "--literal-pathspecs",
            "rm",
            "--cached",
            "-q",
            "--ignore-unmatch",
            "--",
        ];
        argv.extend(absent.iter().copied());
        run_text(git, &argv, repo_root, GitEnv::LiteralPathspec)?;
    }
    t::assert_staged_path_set_within(git, repo_root, &Value::Array(paths.to_vec()))
}

/// `os.readlink(path).encode()`, the strict encode of a `surrogateescape`d target.
fn link_target_bytes(path: &Path) -> R<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    let target = std::fs::read_link(path)
        .map_err(|e| crate::wferr::os_error_for_path(&e, &path_text(path)))?;
    crate::fingerprint_worktree::encode_link_target(target.as_os_str().as_bytes())
}

/// `_plan_approval_member_bytes(path)` (workflow_state.py:2817): a symlink's target string, a
/// regular file's content, `None` when absent; anything else is `UnsupportedPathTypeError`.
pub fn plan_approval_member_bytes(path: &Path) -> R<Option<Vec<u8>>> {
    if py_is_symlink(path) {
        return Ok(Some(link_target_bytes(path)?));
    }
    if !py_exists(path) {
        return Ok(None);
    }
    if !py_is_file(path) {
        return Err(wf("UnsupportedPathTypeError", path_text(path)));
    }
    match read_bytes(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(f) => Err(Error::Workflow(f.exception(path))),
    }
}

fn drift(message: String) -> Error {
    wf("ReviewedContentDriftError", message)
}

/// `assert_plan_approval_members_fresh(repo_root, work_item_id, plan)` (workflow_state.py:2829):
/// each protected member's worktree bytes equal the bound bundle's capture (or its blob at the
/// bundle's `base_commit`), and no removal member was captured or protected by the bundle.
pub fn assert_plan_approval_members_fresh(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    plan: &PlanApprovalCommitPlan,
) -> R<()> {
    let id = vid(work_item_id)?;
    let bundle_dir = py_join(repo_root, &resolve_bundle_dir(repo_root, id, Some("plan"))?);
    let manifest = py_join(&bundle_dir, Path::new("MANIFEST.md"));
    let base_commit = read_plan_stage_manifest_base_commit(&manifest)?;
    let declared = read_plan_stage_manifest_protected_paths(&manifest)?;
    let (Some(base_commit), Some(declared)) = (base_commit, declared) else {
        return Err(drift(format!(
            "{} records no base_commit or no '## Protected paths' section -- the approval \
             members cannot be compared against what the reviewer saw; regenerate the bundle, or \
             withdraw with /milestone-plan {id}",
            path_text(&manifest)
        )));
    };
    let files = py_join(&bundle_dir, Path::new("files"));
    for path in &plan.protected_paths {
        let captured = div_path(&files, path)?;
        let rel = path.as_str().expect("a joined path is a str");
        let (expected, source) = if lexists(&captured) {
            (
                plan_approval_member_bytes(&captured)?,
                format!("the bound bundle's capture {}", path_text(&captured)),
            )
        } else {
            let snapshot = snapshot_commit(git, repo_root, &base_commit, rel)?;
            if !py_truthy(py_subscript(&snapshot, "exists")?) {
                return Err(drift(format!(
                    "{rel} (protected member): the bound bundle has no capture of it and it is \
                     absent at its base_commit {base_commit} -- it appeared after the bundle was \
                     generated; regenerate the bundle, or withdraw with /milestone-plan {id}"
                )));
            }
            let blob = py_str_value(py_subscript(&snapshot, "blob")?);
            let bytes = run_bytes(
                git,
                &["git", "cat-file", "blob", &blob],
                repo_root,
                GitEnv::Inherit,
                None,
            )?;
            (
                Some(bytes),
                format!("its blob at the bound bundle's base_commit {base_commit}"),
            )
        };
        if plan_approval_member_bytes(&py_join(repo_root, Path::new(rel)))? != expected {
            return Err(drift(format!(
                "{rel} (protected member): the working tree differs from {source} -- restore the \
                 reviewed bytes, or regenerate the bundle / withdraw with /milestone-plan {id}"
            )));
        }
    }
    for path in &plan.removal_paths {
        if lexists(&py_join(&files, Path::new(path))) || declared.iter().any(|d| d == path) {
            return Err(drift(format!(
                "{path} (removal member): the bound bundle still captured or protected it, so its \
                 deletion was never reviewed -- regenerate the bundle, or withdraw with \
                 /milestone-plan {id}"
            )));
        }
    }
    Ok(())
}

/// `resolve_fresh_plan_approval_members(repo_root, work_item_id, state_path=...)`
/// (workflow_state.py:2892): the empty-index precondition, the member set and its freshness; a
/// stale artifacts declaration is reported as `ReviewedContentDriftError` too.
pub fn resolve_fresh_plan_approval_members(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    state_path: &str,
) -> R<PlanApprovalCommitPlan> {
    b::assert_plan_approval_index_clean(git, repo_root)?;
    let id = vid(work_item_id)?;
    let plan = match resolve_plan_stage_approval_commit_paths(git, repo_root, id, state_path) {
        Ok(plan) => plan,
        Err(e) if is_a(e.class_name(), "StaleArtifactsDeclarationError") => {
            return Err(drift(format!(
                "{} (artifacts declaration member): {}",
                artifacts_path_for_work_item(id)?,
                e.message()
            )));
        }
        Err(e) => return Err(e),
    };
    assert_plan_approval_members_fresh(git, repo_root, work_item_id, &plan)?;
    Ok(plan)
}

/// A plan as the dict of its fields (`PlanApprovalCommitPlan._asdict()`).
pub fn plan_value(plan: &PlanApprovalCommitPlan) -> Value {
    let opt = |s: &Option<String>| s.as_deref().map_or(Value::Null, sv);
    obj(vec![
        ("paths", Value::Array(plan.paths.clone())),
        (
            "artifacts_declaration_path",
            opt(&plan.artifacts_declaration_path),
        ),
        (
            "artifacts_declaration_sha256",
            opt(&plan.artifacts_declaration_sha256),
        ),
        (
            "protected_paths",
            Value::Array(plan.protected_paths.clone()),
        ),
        (
            "removal_paths",
            Value::Array(plan.removal_paths.iter().map(|p| sv(p)).collect()),
        ),
    ])
}

/// `sorted(x)` of any decoded iterable, as a list value.
fn sorted_of(x: &Value) -> R<Value> {
    Ok(Value::Array(py_sorted(&py_iter(x)?)?))
}

/// `assert_plan_approval_member_set_unchanged(repo_root, journal, state_path=...)`
/// (workflow_state.py:2914): the fresh member set must equal the journal's pinned one, members
/// and removals alike (each compared sorted); `PlanApprovalMemberSetChangedError` otherwise.
pub fn assert_plan_approval_member_set_unchanged(
    git: &dyn GitRunner,
    repo_root: &Path,
    journal: &Value,
    state_path: &str,
) -> R<PlanApprovalCommitPlan> {
    let plan = resolve_fresh_plan_approval_members(
        git,
        repo_root,
        py_subscript(journal, "work_item_id")?,
        state_path,
    )?;
    let plan_paths = Value::Array(py_sorted(&plan.paths)?);
    let removals: Vec<Value> = plan.removal_paths.iter().map(|p| sv(p)).collect();
    let journal_removals = || -> R<Value> {
        Ok(match py_get(journal, "removal_paths")? {
            Some(v) => v.clone(),
            None => Value::Array(Vec::new()),
        })
    };
    let differs = !py_eq(
        &plan_paths,
        &sorted_of(py_subscript(journal, "applicable_paths")?)?,
    ) || !py_eq(
        &Value::Array(py_sorted(&removals)?),
        &sorted_of(&journal_removals()?)?,
    );
    if differs {
        let id = py_str_value(py_subscript(journal, "work_item_id")?);
        let now_paths = py_repr_value(&plan_paths);
        let now_removals = py_repr_value(&Value::Array(py_sorted(&removals)?));
        let pinned = py_repr_value(&sorted_of(py_subscript(journal, "applicable_paths")?)?);
        let pinned_removals = py_repr_value(&sorted_of(&journal_removals()?)?);
        return Err(wf(
            "PlanApprovalMemberSetChangedError",
            format!(
                "{id}: the approval-commit member set is now {now_paths} (removals \
                 {now_removals}), but the journal pinned {pinned} (removals {pinned_removals})"
            ),
        ));
    }
    Ok(plan)
}

fn closure_refused(message: String) -> Error {
    wf("PlanApprovalClosureProofError", message)
}

/// `prove_plan_approval_index_closure(repo_root, journal)` (workflow_state.py:2936): the index
/// written as a tree recomputes to the journal's `expected_review_content_id` and holds no
/// removal member; returns the tree id. Any failure of the recomputation is wrapped, naming its
/// class and text.
pub fn prove_plan_approval_index_closure(
    git: &dyn GitRunner,
    repo_root: &Path,
    journal: &Value,
) -> R<String> {
    let work_item_id = py_subscript(journal, "work_item_id")?;
    let expected = py_subscript(journal, "expected_review_content_id")?;
    let id = py_str_value(work_item_id);
    let mut tree = String::new();
    let attempt = (|| -> R<(String, Vec<Value>)> {
        tree = py_strip(&run_text(
            git,
            &["git", "write-tree"],
            repo_root,
            GitEnv::Inherit,
        )?)
        .to_owned();
        let base = py_subscript(journal, "base_commit")?;
        let (actual, _) = compute_review_content_id_plan_stage_at_commit_for_work_item_base(
            git,
            repo_root,
            vid(work_item_id)?,
            &tree,
            Some(base),
        )?;
        let removals = match py_get(journal, "removal_paths")? {
            Some(v) => v.clone(),
            None => Value::Array(Vec::new()),
        };
        let mut present = Vec::new();
        for path in py_iter(&removals)? {
            let rel = b::fspath_arg(&path)?;
            let snapshot = snapshot_commit(git, repo_root, &tree, rel)?;
            if py_truthy(py_subscript(&snapshot, "exists")?) {
                present.push(path.clone());
            }
        }
        Ok((actual, present))
    })();
    let (actual, present) = attempt.map_err(|e| {
        closure_refused(format!(
            "{id}: the staged index could not be recomputed as the approved plan-stage identity \
             ({}: {}) -- nothing was committed",
            e.class_name(),
            e.message()
        ))
    })?;
    if !py_eq(&sv(&actual), expected) {
        return Err(closure_refused(format!(
            "{id}: the staged index (tree {tree}) recomputes to {}, not the approved {} -- a \
             protected member is missing from or differs in the index; nothing was committed",
            py_repr_str(&actual),
            py_repr_value(expected)
        )));
    }
    if !present.is_empty() {
        return Err(closure_refused(format!(
            "{id}: removal members {} are still present in the staged index (tree {tree}); \
             nothing was committed",
            py_repr_value(&Value::Array(present))
        )));
    }
    Ok(tree)
}

/// `stage_plan_approval_members(repo_root, journal, mode=..., resolution_held=None)`
/// (workflow_state.py:9268): the mode's amendment evidence (for a pinned open amendment), then
/// one staging of every member but the state file, then the pinned declaration blob.
pub fn stage_plan_approval_members(
    git: &dyn GitRunner,
    repo_root: &Path,
    journal: &Value,
    mode: &str,
    resolution_held: Option<&Value>,
) -> R<()> {
    if !PLAN_APPROVAL_STAGING_MODES.contains(&mode) {
        return Err(builtin(
            "ValueError",
            format!("unknown plan-approval staging mode {}", py_repr_str(mode)),
        ));
    }
    let work_item_id = py_subscript(journal, "work_item_id")?;
    if let Some((seq, _entry, digest)) = pinned_resolution(journal)? {
        let seq_v = Value::from(seq as u64);
        let evidence = || obj(vec![("seq", seq_v.clone()), ("mode", sv(mode))]);
        if mode == PLAN_APPROVAL_STAGING_FIRST_COMMIT {
            let witness = d::read_amendment_witness(git, repo_root, b::encode_arg(work_item_id)?)?;
            let reservation = {
                let r = match &witness {
                    Some(w) => get_v(w, "resolution_reservation")?,
                    None => Value::Null,
                };
                if py_truthy(&r) {
                    r
                } else {
                    Value::Object(Map::new())
                }
            };
            let held = match &witness {
                None => false,
                Some(w) => {
                    py_eq(py_subscript(w, "status")?, &sv(AMENDMENT_WITNESS_RESOLVING))
                        && py_eq(py_subscript(w, "amendment_seq")?, &seq_v)
                        && py_eq(
                            &get_v(&reservation, "journal_owner_token")?,
                            py_subscript(journal, "owner_token")?,
                        )
                        && py_eq(
                            &get_v(&reservation, "resolution_projection_sha256")?,
                            &sv(&digest),
                        )
                }
            };
            if !held {
                return Err(refusal(
                    "AmendmentResolutionHeldError",
                    format!(
                        "{}: first-commit staging requires this transaction's own 4d reservation \
                         of amendment seq {seq} -- none is recorded; nothing staged",
                        py_repr_value(work_item_id)
                    ),
                    Some(evidence()),
                ));
            }
        } else {
            let held = match resolution_held {
                None => false,
                Some(r) => {
                    py_eq(&get_v(r, "work_item_id")?, work_item_id)
                        && py_eq(
                            &get_v(r, "owner_token")?,
                            py_subscript(journal, "owner_token")?,
                        )
                        && py_eq(&get_v(r, "seq")?, &seq_v)
                        && py_eq(&get_v(r, "resolution_projection_sha256")?, &sv(&digest))
                }
            };
            if !held {
                return Err(refusal(
                    "AmendmentResolutionHeldError",
                    format!(
                        "{}: amend-recovery staging requires a passing \
                         assert_amendment_resolution_held for this journal -- nothing staged",
                        py_repr_value(work_item_id)
                    ),
                    Some(evidence()),
                ));
            }
        }
    }
    let ordinary: Vec<Value> = py_iter(py_subscript(journal, "applicable_paths")?)?
        .into_iter()
        .filter(|p| !py_eq(p, &sv(DEFAULT_STATE_PATH)))
        .collect();
    stage_plan_approval_commit_paths(git, repo_root, &ordinary)?;
    if py_truthy(py_subscript(journal, "fifth_member_applies")?) {
        let artifacts = artifacts_of(work_item_id)?;
        verify_staged_blob_sha256_value(
            git,
            repo_root,
            &artifacts,
            py_subscript(journal, "fifth_member_sha256")?,
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the IMPLEMENTING entry condition
// ---------------------------------------------------------------------------------------------

fn entry_status(reachable: bool, cause: Option<&str>) -> Value {
    obj(vec![
        ("reachable", Value::Bool(reachable)),
        ("cause", cause.map_or(Value::Null, sv)),
    ])
}

/// `implementing_entry_status(repo_root, work_item, base_commit, head="HEAD")`
/// (workflow_state.py:2508): `{"reachable", "cause"}` of D-Approval-Commits' `IMPLEMENTING` entry
/// condition, the first failing condition named. `base_commit` is formatted with `str()` into the
/// history range, as the Python's f-string does.
pub fn implementing_entry_status(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    base_commit: &Value,
    head: &str,
) -> R<Value> {
    let plan_approval = get_v(work_item, "plan_approval")?;
    if plan_approval.is_null() || !py_eq(&get_v(&plan_approval, "status")?, &sv("CURRENT")) {
        return Ok(entry_status(false, Some("plan_approval_not_current")));
    }
    let approval_commit = h::discover_plan_approval_commit(
        git,
        repo_root,
        py_subscript(work_item, "work_item_id")?,
        py_subscript(&plan_approval, "approved_review_content_id")?,
        &py_str_value(base_commit),
        head,
    )?;
    let reachable = match approval_commit {
        None => false,
        Some(c) => is_ancestor(git, repo_root, &c, head)?,
    };
    if !reachable {
        return Ok(entry_status(
            false,
            Some("plan_approval_commit_unreachable"),
        ));
    }
    if !approval_is_current(git, repo_root, work_item, &sv("plan"), base_commit, head)? {
        return Ok(entry_status(false, Some("plan_content_drifted")));
    }
    Ok(entry_status(true, None))
}

/// `implementing_entry_reachable(repo_root, work_item, base_commit, head="HEAD")`
/// (workflow_state.py:2540).
pub fn implementing_entry_reachable(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    base_commit: &Value,
    head: &str,
) -> R<bool> {
    let status = implementing_entry_status(git, repo_root, work_item, base_commit, head)?;
    Ok(status["reachable"] == Value::Bool(true))
}

// ---------------------------------------------------------------------------------------------
// the implementation-provenance interval
// ---------------------------------------------------------------------------------------------

fn record_not_found(message: String) -> Error {
    wf("BundleGenerationRecordNotFoundError", message)
}

/// `verify_implementation_provenance_interval(repo_root, work_item, base_commit, head="HEAD")`
/// (workflow_state.py:15955): D-Commit-Provenance's interval check; returns `T`, the current
/// `Workflow-Bundle-Generation-Record` commit, which live `head` must be exactly.
/// `reviewed_implementation_head` and `implementation_revision` are decoded values (only their
/// truthiness is tested before they reach git or a format).
pub fn verify_implementation_provenance_interval(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    base_commit: &Value,
    head: &str,
) -> R<String> {
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let p = get_v(work_item, "reviewed_implementation_head")?;
    let implementation_revision = get_v(work_item, "implementation_revision")?;
    if !py_truthy(&p) || !py_truthy(&implementation_revision) {
        return Err(record_not_found(format!(
            "{} has no reviewed_implementation_head/implementation_revision yet",
            py_repr_value(work_item_id)
        )));
    }
    let base = py_str_value(base_commit);
    let Some(t) = d::discover_current_bundle_generation_record_commit(
        git,
        repo_root,
        work_item_id,
        &base,
        head,
        &implementation_revision,
    )?
    else {
        let suffix = d::other_revision_found_suffix(
            git,
            repo_root,
            work_item_id,
            &base,
            head,
            &implementation_revision,
        )?;
        return Err(record_not_found(format!(
            "no Workflow-Bundle-Generation-Record commit found for {}/{} in {base}..{head}{suffix}",
            py_str_value(work_item_id),
            py_str_value(&implementation_revision)
        )));
    };
    let live_head = rev_parse(git, repo_root, head)?;
    if live_head != t {
        return Err(wf(
            "HeadPastBundleGenerationRecordError",
            format!(
                "live HEAD {live_head} is not exactly the discovered \
                 Workflow-Bundle-Generation-Record commit {t} for {}/{} -- a further commit \
                 landed after it carrying no provenance record of its own",
                py_str_value(work_item_id),
                py_str_value(&implementation_revision)
            ),
        ));
    }
    let interval =
        b::generation_record_interval_first_parent_members(git, repo_root, b::fspath_arg(&p)?, &t)?;
    let non_terminal: Vec<String> = interval.iter().skip(1).rev().cloned().collect();
    let artifacts = artifacts_of(work_item_id)?;
    let classification =
        load_implementation_stage_classification(git, repo_root, &artifacts, None)?;
    let last = with_classes(&classification, |classes| {
        d::classify_generation_record_interval(
            git,
            repo_root,
            work_item_id,
            &implementation_revision,
            &non_terminal,
            classes,
        )
    })?;
    let id = work_item_id
        .as_str()
        .expect("validated by artifacts_path_for_work_item");
    h::validate_bundle_generation_record_commit(git, repo_root, &t, id)?;
    h::assert_generation_record_terminal_chain_continuity(git, repo_root, id, &t, last.as_deref())?;
    Ok(t)
}

/// The refusals `implementation_provenance_interval_reachable` answers `False` for.
const PROVENANCE_REFUSALS: [&str; 8] = [
    "BundleGenerationRecordNotFoundError",
    "HeadPastBundleGenerationRecordError",
    "ReviewedImplementationHeadNotAncestorError",
    "NonFirstParentProvenanceIntervalError",
    "ProtectedPathInProvenanceIntervalError",
    "MalformedBundleGenerationRecordCommitError",
    "MalformedProvenanceSupersessionChainError",
    "AmbiguousBundleGenerationRecordTrailerError",
];

/// `implementation_provenance_interval_reachable(repo_root, work_item, base_commit, head="HEAD")`
/// (workflow_state.py:16039): `True` exactly when the interval verifies, `False` for one of its
/// eight named refusals (or a subclass); any other error propagates.
pub fn implementation_provenance_interval_reachable(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    base_commit: &Value,
    head: &str,
) -> R<bool> {
    match verify_implementation_provenance_interval(git, repo_root, work_item, base_commit, head) {
        Ok(_) => Ok(true),
        Err(e) if PROVENANCE_REFUSALS.iter().any(|c| is_a(e.class_name(), c)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// `resolve_bundle_generation_outcome(repo_root, work_item, base_commit=..., head=...)`
/// (workflow_state.py:16065): `("ordinary", None)` for a first round or changed protected
/// content, `("same_content", T)` when the content at `head` equals the content at
/// `reviewed_implementation_head` and `T..head` classifies cleanly.
pub fn resolve_bundle_generation_outcome(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    base_commit: &Value,
    head: &str,
) -> R<(&'static str, Option<String>)> {
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let p = get_v(work_item, "reviewed_implementation_head")?;
    let implementation_revision = get_v(work_item, "implementation_revision")?;
    if !py_truthy(&p) || !py_truthy(&implementation_revision) {
        return Ok(("ordinary", None));
    }
    let artifacts = artifacts_of(work_item_id)?;
    let work_item_type = py_subscript(work_item, "work_item_type")?;
    let digest_at = |at: &Value| {
        implementation_review_content_id(
            git,
            repo_root,
            base_commit,
            work_item_type,
            work_item_id,
            at,
            &artifacts,
        )
    };
    let head_digest = digest_at(&sv(head))?;
    let p_digest = digest_at(&p)?;
    if head_digest != p_digest {
        return Ok(("ordinary", None));
    }
    let base = py_str_value(base_commit);
    let Some(t) = d::discover_current_bundle_generation_record_commit(
        git,
        repo_root,
        work_item_id,
        &base,
        head,
        &implementation_revision,
    )?
    else {
        return Err(record_not_found(format!(
            "{}'s candidate head {head} has protected implementation-stage content identical to \
             reviewed_implementation_head {}, but no current Workflow-Bundle-Generation-Record \
             commit is discoverable for {}/{} in {base}..{head} to supersede",
            py_repr_value(work_item_id),
            py_str_value(&p),
            py_str_value(work_item_id),
            py_str_value(&implementation_revision)
        )));
    };
    let interval = b::generation_record_interval_first_parent_members(git, repo_root, &t, head)?;
    let chronological: Vec<String> = interval.into_iter().rev().collect();
    let classification =
        load_implementation_stage_classification(git, repo_root, &artifacts, None)?;
    with_classes(&classification, |classes| {
        d::classify_generation_record_interval(
            git,
            repo_root,
            work_item_id,
            &implementation_revision,
            &chronological,
            classes,
        )
    })?;
    Ok(("same_content", Some(t)))
}

/// `verify_implementation_provenance_recovery(repo_root, work_item, base_commit=..., head="HEAD")`
/// (workflow_state.py:16201): the recovery precondition; returns the `T` the recovery commit
/// supersedes.
pub fn verify_implementation_provenance_recovery(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item: &Value,
    base_commit: &Value,
    head: &str,
) -> R<String> {
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let phase = get_v(work_item, "phase")?;
    let legal = bundle_generation_recovered_role_legal_committed_phases(&get_v(
        work_item,
        "governing_workflow_version",
    )?);
    let key = py_key(&phase, Hashing::SetElement)?;
    let is_legal = legal
        .iter()
        .any(|p| py_key(&sv(p), Hashing::SetElement).ok().as_ref() == Some(&key));
    if !is_legal {
        let mut shown: Vec<&str> = legal.to_vec();
        shown.sort_unstable();
        let listed = Value::Array(shown.iter().map(|p| sv(p)).collect());
        return Err(wf(
            "IllegalImplementationProvenanceRecoverySourcePhaseError",
            format!(
                "recover_implementation_provenance invoked for {} from phase {}, but the only \
                 legal source phase(s) are {}",
                py_repr_value(work_item_id),
                py_repr_value(&phase),
                py_repr_value(&listed)
            ),
        ));
    }
    let (outcome, t) =
        resolve_bundle_generation_outcome(git, repo_root, work_item, base_commit, head)?;
    let Some(t) = t.filter(|_| outcome == "same_content") else {
        return Err(wf(
            "ImplementationProvenanceRecoveryNotApplicableError",
            format!(
                "{}'s candidate head {head} does not qualify for recovery -- \
                 resolve_bundle_generation_outcome returned ('{outcome}', None), not \
                 ('same_content', <commit>); protected implementation-stage content has \
                 genuinely changed (or no prior round exists), so a fresh bundle-generation round \
                 is required instead of recovery",
                py_repr_value(work_item_id)
            ),
        ));
    };
    let resolved_head = rev_parse(git, repo_root, head)?;
    if t == resolved_head {
        return Err(wf(
            "ImplementationProvenanceRecoveryNotApplicableError",
            format!(
                "{}'s candidate head {resolved_head} is already the current \
                 Workflow-Bundle-Generation-Record commit -- nothing to recover",
                py_repr_value(work_item_id)
            ),
        ));
    }
    Ok(t)
}

// ---------------------------------------------------------------------------------------------
// the legacy promotion
// ---------------------------------------------------------------------------------------------

/// `container[key]` for an assignment through it, on the path [`py_getitem`] read: a dict by a
/// `str` key, a list by an `int` (or `bool`) index, negative from the end. `None` when that path
/// does not exist (the read before it already raised Python's error for every such input).
fn item_mut<'a>(container: &'a mut Value, key: &Value) -> Option<&'a mut Value> {
    match container {
        Value::Object(m) => m.get_mut(key.as_str()?),
        Value::Array(items) => {
            let index = match key {
                Value::Bool(b) => i64::from(*b),
                Value::Number(n) => n.as_i64()?,
                _ => return None,
            };
            let len = i64::try_from(items.len()).ok()?;
            let at = if index < 0 { index + len } else { index };
            items.get_mut(usize::try_from(at).ok()?)
        }
        _ => None,
    }
}

/// `promote_legacy_work_item(state, repo_root, work_item_id=..., required_active_milestone_substring=...,
/// artifacts_path=..., now=...)` (workflow_state.py:18844): a `LEGACY_READY` entry whose branch
/// reconciles and whose legacy technical approval is still current becomes the active
/// `AWAITING_FUNCTIONAL_REVIEW` item; returns the new state (the input is not changed).
pub fn promote_legacy_work_item(
    git: &dyn GitRunner,
    state: &Value,
    repo_root: &Path,
    work_item_id: &Value,
    required_active_milestone_substring: &str,
    artifacts_path: &str,
    now: &Value,
) -> R<Value> {
    let work_item = py_getitem(py_subscript(state, "work_items")?, work_item_id)?;
    if !py_eq(&get_v(&work_item, "phase")?, &sv("LEGACY_READY")) {
        return Err(wf(
            "LegacyAdoptionWrongPhaseError",
            format!(
                "{} is not LEGACY_READY (phase={}) -- adoption only promotes a dormant legacy \
                 entry",
                py_repr_value(work_item_id),
                py_repr_value(&get_v(&work_item, "phase")?)
            ),
        ));
    }
    let technical_approval = py_subscript(&work_item, "technical_approval")?;
    let reviewed = py_subscript(technical_approval, "reviewed_content_commit")?;
    t::verify_legacy_branch_reconciliation(
        git,
        repo_root,
        b::fspath_arg(reviewed)?,
        required_active_milestone_substring,
        "HEAD",
        "docs/ACTIVE_MILESTONE.md",
    )?;
    let classification =
        load_implementation_stage_classification(git, repo_root, artifacts_path, None)?;
    let declaration = path_text(&crate::pyfmt::os::py_normalize(Path::new(artifacts_path)));
    let reviewed_text =
        b::fspath_arg(py_subscript(technical_approval, "reviewed_content_commit")?)?;
    let changed = naming(
        with_classes(&classification, |classes| {
            b::any_protected_path_changed_since(git, repo_root, reviewed_text, "HEAD", classes)
        }),
        &py_str_value(work_item_id),
        Some(&declaration),
    )?;
    if changed {
        return Err(wf(
            "LegacyAdoptionStaleApprovalError",
            format!(
                "{}'s legacy technical_approval is no longer current -- a protected \
                 implementation-stage path changed since {}; adoption requires a fresh \
                 implementation-review round and /approve-review implementation, never a re-import",
                py_repr_value(work_item_id),
                py_repr_value(py_subscript(technical_approval, "reviewed_content_commit")?)
            ),
        ));
    }
    let mut new_state = state.clone();
    let not_found = || {
        Error::builtin(
            "RuntimeError",
            "the promoted work item vanished from the copied state",
        )
    };
    let Value::Object(top) = &mut new_state else {
        return Err(not_found());
    };
    top.insert("active_work_item_id".into(), work_item_id.clone());
    let items = top.get_mut("work_items").ok_or_else(not_found)?;
    let item = item_mut(items, work_item_id)
        .and_then(Value::as_object_mut)
        .ok_or_else(not_found)?;
    item.insert("governing_workflow_version".into(), sv("2.1"));
    item.insert("phase".into(), sv("AWAITING_FUNCTIONAL_REVIEW"));
    let revision = item
        .get("state_revision")
        .cloned()
        .unwrap_or_else(|| Value::from(1));
    item.insert("state_revision".into(), plus_one(&revision)?);
    item.insert("last_transition".into(), now.clone());
    Ok(new_state)
}

// ---------------------------------------------------------------------------------------------
// the feedback-only manual verdict
// ---------------------------------------------------------------------------------------------

/// `_ingest_feedback_only_verdict(repo_root, work_item_id, stage=..., verdict_text=..., parsed=...)`
/// (workflow_state.py:18702): under the state lock, a `"1"`/`"2.1"` item's manual verdict is bound
/// to the current bundle and stored as `REVIEW_FEEDBACK.md`; a different current verdict already
/// there is refused. Returns the ingest result.
pub fn ingest_feedback_only_verdict(
    repo_root: &Path,
    temp: &dyn TempRoot,
    work_item_id: &str,
    stage: &str,
    verdict_text: &str,
    parsed: &Value,
) -> R<Value> {
    let (fields, written) = with_state_lock(repo_root, || {
        let loaded = load_json(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))?;
        let state = match loaded {
            Some(v) if py_truthy(&v) => v,
            _ => Value::Object(Map::new()),
        };
        let work_item = py_getitem(py_subscript(&state, "work_items")?, &sv(work_item_id))?;
        let row = select_manual_verdict_row(&work_item, stage, false)?;
        if py_truthy(py_subscript(&row, "two_stage")?) {
            return Err(builtin(
                "AssertionError",
                format!(
                    "{work_item_id}'s ingest row changed under the lock: {}",
                    py_repr_value(&row)
                ),
            ));
        }
        let fields = require_manual_verdict_fields(parsed, false)?;
        assert_manual_feedback_names_work_item(verdict_text, work_item_id)?;
        assert_bundle_not_rejected(repo_root, work_item_id)?;
        let bundle_rel = resolve_bundle_dir(
            repo_root,
            work_item_id,
            if stage == "plan" { Some("plan") } else { None },
        )?;
        let (bundle_id, _) = compute_bundle_id(&py_join(repo_root, &bundle_rel), None)?;
        let base_commit = py_subscript(&work_item, "base_commit")?;
        assert_feedback_matches_bundle_value(&fields, &bundle_id, base_commit, work_item_id)?;
        let existing = read_review_feedback(repo_root, work_item_id)?;
        if let Some(existing) = existing.as_deref().filter(|e| *e != verdict_text) {
            let parsed_existing = parse_review_feedback_binding_fields(existing).to_value();
            match assert_feedback_matches_bundle_value(
                &parsed_existing,
                &bundle_id,
                base_commit,
                work_item_id,
            ) {
                Err(e)
                    if matches!(
                        e.class(),
                        "MissingFeedbackBindingFieldError" | "FeedbackBundleMismatchError"
                    ) => {}
                Err(e) => return Err(e.into()),
                Ok(()) => {
                    return Err(wf(
                        "ConflictingReviewFeedbackError",
                        format!(
                            "{work_item_id}: REVIEW_FEEDBACK.md already holds a different verdict \
                             for the current bundle {bundle_id} (Status: {}) -- refusing to \
                             replace a current verdict. Nothing was written",
                            py_str_value(&get_v(&parsed_existing, "status")?)
                        ),
                    ));
                }
            }
        }
        let feedback_dir = resolve_feedback_dir(repo_root, work_item_id)?;
        let written = crate::claims_io::store_manual_verdict(
            repo_root,
            Path::new(&feedback_dir),
            verdict_text,
            |existing| {
                assert_feedback_not_owned_by_other_work_item(existing, work_item_id, Some(&state))
            },
            temp,
        )?;
        Ok((fields, written))
    })?;
    Ok(obj(vec![
        ("stage", sv(stage)),
        ("verdict", py_subscript(&fields, "status")?.clone()),
        (
            "review_content_id",
            py_subscript(&fields, "review_content_id")?.clone(),
        ),
        ("round", Value::Null),
        ("bundle_id", Value::Null),
        ("advisory", Value::Null),
        ("feedback_written", Value::Bool(written)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_item_is_written_back_on_the_path_python_read() {
        let mut d = json!({"wi": {"a": 1}});
        assert_eq!(item_mut(&mut d, &json!("wi")), Some(&mut json!({"a": 1})));
        assert_eq!(item_mut(&mut d, &json!(5)), None);
        let mut l = json!([{"a": 0}, {"a": 1}]);
        assert_eq!(item_mut(&mut l, &json!(0)).unwrap()["a"], 0);
        assert_eq!(item_mut(&mut l, &json!(-1)).unwrap()["a"], 1);
        assert_eq!(item_mut(&mut l, &json!(true)).unwrap()["a"], 1);
        assert_eq!(item_mut(&mut l, &json!(-3)), None);
        assert_eq!(item_mut(&mut l, &json!(2)), None);
        assert_eq!(item_mut(&mut l, &json!("0")), None);
    }
}
