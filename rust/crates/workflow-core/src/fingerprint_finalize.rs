//! The writing and closing half of a bundle generation in `workflow_fingerprint.py` (slice FG1,
//! plan row 5 of the step 7 Phase 0 plan): the four `MANIFEST.md` writers
//! (`write_manifest_with_verified_identifiers*`), the closing check two finalizers share
//! (`_closing_bundle_generation_check`), the in-place and the staged finalizer
//! (`finalize_bundle_generation`, `finalize_staged_plan_bundle_generation`) and the consumed plan
//! review content ids of a work item (`_consumed_plan_review_content_ids_of`).
//!
//! Each function names the Python function it ports (`scripts/workflow_fingerprint.py` of Workflow
//! 2.29.22 on CPython 3.14). Everything earlier steps ported is reused, never re-ported: the
//! manifest readers and the bundle identifier ([`crate::fingerprint_manifest`]), the plan-stage
//! resolver, the commit-source and worktree review content ids ([`crate::fingerprint_git`],
//! [`crate::fingerprint_worktree`]), the pin, staging and promotion
//! ([`crate::fingerprint_staging`]), the withdrawal and the marker ([`crate::fingerprint_io`]).
//! Git runs through the 4a seam; the clock-free seams are the scratch directory
//! ([`TempRoot`], `tempfile.TemporaryDirectory()`), the quarantine name ([`IdSource`],
//! `uuid.uuid4().hex`) and the temporary manifest's name (`pid`, `os.getpid()`). See
//! `docs/protocol/fg1.md`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fingerprint::{
    artifacts_path_for_work_item, render_manifest_md_implementation_stage, validate_work_item_type,
    ManifestFields,
};
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_from_pin::compute_review_content_id_plan_stage_from_pin;
use crate::fingerprint_git::{
    compute_review_content_id_implementation_stage_at_commit, current_worktree_root_and_head,
    load_implementation_stage_classification, load_workflow_state_work_items,
    resolve_plan_stage_metadata, valid_id, wf, ImplementationClassification, PlanClassification, R,
};
use crate::fingerprint_io::{clear_rejected_marker_if_present, withdraw_bundle};
use crate::fingerprint_manifest::{
    assert_manifest_binding_agrees, assert_review_request_states_review_content_id,
    assert_stage_completeness, assert_test_results_consistent_with_plan_review_request,
    compute_bundle_id, read_manifest_identifiers,
};
use crate::fingerprint_staging::{
    assert_plan_stage_document_matches_pin, discard_plan_stage_staging, pin_dir_for_work_item,
    promote_plan_stage_staging, PlanStageFields,
};
use crate::fingerprint_worktree::compute_review_content_id_plan_stage;
use crate::git::GitRunner;
use crate::git_fingerprint::resolve_base_value;
use crate::ids::IdSource;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_sort_by_key, py_sorted, Hashing, PyDict};
use crate::pyfmt::os::{
    oserror, path_text, py_is_dir, py_is_file, py_join, rmtree_ignore_errors, write_text,
};
use crate::pyfmt::{py_repr_list, py_repr_str, py_str_value, py_truthy, tarfile};
use crate::temp::TempRoot;
use crate::wferr::Error;

/// `REQUIRED_GENERATION_FILES` (workflow_fingerprint.py:4991), in `sorted()` order.
pub const REQUIRED_GENERATION_FILES: [&str; 4] = [
    "DIFF.patch",
    "PLAN.md",
    "REVIEW_REQUEST.md",
    "TEST_RESULTS.md",
];

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

/// `path / a / b / ...`.
fn join_all(base: &Path, parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(base.to_path_buf(), |p, part| py_join(&p, Path::new(part)))
}

/// `repo_root / ".ai-review" / work_item_id / "current"`.
fn scoped_current(repo_root: &Path, work_item_id: &str) -> PathBuf {
    join_all(repo_root, &[".ai-review", work_item_id, "current"])
}

/// `dict.get(key)` for a decoded key of any type: a dict that is not a dict raises the
/// `AttributeError` of `.get` first, an unhashable key the `TypeError` of the lookup; a key that is
/// not a `str` is never found (the keys of a decoded object are strings).
fn py_get_value<'a>(x: &'a Value, key: &Value) -> R<Option<&'a Value>> {
    let Value::Object(_) = x else {
        return Ok(py_get(x, "")?);
    };
    py_key(key, Hashing::DictKey)?;
    match key {
        Value::String(k) => Ok(py_get(x, k)?),
        _ => Ok(None),
    }
}

/// The three-line refusal of a bundle directory missing generation files:
/// `MissingRequiredBundleFileError(sorted(missing))`, whose text is the list's `repr`.
fn assert_required_generation_files(bundle_dir: &Path) -> R<()> {
    let missing: Vec<String> = REQUIRED_GENERATION_FILES
        .iter()
        .filter(|f| !py_is_file(&py_join(bundle_dir, Path::new(f))))
        .map(|f| (*f).to_owned())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(wf("MissingRequiredBundleFileError", py_repr_list(&missing)))
}

/// `str(exc)` of an exception raised with two arguments: the `repr` of the tuple.
fn pair_repr(a: &str, b: &str) -> String {
    format!("({}, {})", py_repr_str(a), py_repr_str(b))
}

/// The last three steps every writer shares: the temporary manifest `.MANIFEST.md.tmp-<pid>`
/// (`Path.write_text`), then `os.replace` onto `MANIFEST.md`. A failed replace leaves the
/// temporary file behind, as Python does.
fn replace_manifest(bundle_dir: &Path, content: &str, pid: u32) -> R<()> {
    let manifest_path = py_join(bundle_dir, Path::new(MANIFEST_FILENAME));
    let tmp_path = py_join(
        bundle_dir,
        Path::new(&format!(".{MANIFEST_FILENAME}.tmp-{pid}")),
    );
    write_text(&tmp_path, content)?;
    std::fs::rename(&tmp_path, &manifest_path)
        .map_err(|e| Error::Workflow(oserror(&e, Some(&tmp_path), Some(&manifest_path))))
}

/// The bundle identifier of `bundle_dir` with `placeholder` as its manifest, then the final text,
/// then the same identifier again with the final text (`BundleIdNotIdempotentError` when they
/// differ: only a concurrent writer of the bundle directory can make them differ).
fn bundle_id_of(
    bundle_dir: &Path,
    render: impl Fn(Option<&str>) -> R<String>,
) -> R<(String, String)> {
    let placeholder = render(None)?;
    let (bundle_id, _) = compute_bundle_id(bundle_dir, Some(placeholder.as_bytes()))?;
    let final_content = render(Some(&bundle_id))?;
    let (recomputed, _) = compute_bundle_id(bundle_dir, Some(final_content.as_bytes()))?;
    if recomputed != bundle_id {
        return Err(wf(
            "BundleIdNotIdempotentError",
            pair_repr(&bundle_id, &recomputed),
        ));
    }
    Ok((bundle_id, final_content))
}

// ---------------------------------------------------------------------------------------------
// The plan-stage manifest text
// ---------------------------------------------------------------------------------------------

/// One `- \`{path}\` -- {reason}` line per item of `sorted(mapping.items())`: the keys are unique,
/// so the sort compares keys only (a mixed-type pair is the `TypeError` of `<`); a key or a reason
/// that is not a `str` prints as `str()` prints it.
fn push_items(lines: &mut Vec<String>, mapping: &PyDict) -> R<()> {
    let keyed = mapping
        .items()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (path, reason) in py_sort_by_key(keyed)? {
        lines.push(format!(
            "- `{}` \u{2014} {}",
            py_str_value(&path),
            py_str_value(&reason)
        ));
    }
    Ok(())
}

/// `render_manifest_md(*, review_content_id, protected, excluded_paths, excluded_prefixes,
/// bundle_id, work_item_id, work_item_type, plan_revision, base_commit, worktree_root,
/// generation_head)` (workflow_fingerprint.py:4615) over the values the plan-stage writer holds:
/// the declaration's sets and mappings as loaded (a path or reason need not be a `str`) and the
/// decoded `plan_revision` (`f"plan_revision: {plan_revision}"`, omitted when `None`).
#[allow(clippy::too_many_arguments)]
pub fn render_plan_manifest(
    review_content_id: &str,
    class: &PlanClassification,
    bundle_id: Option<&str>,
    work_item_id: &str,
    work_item_type: &str,
    plan_revision: &Value,
    base_commit: &str,
    worktree_root: &str,
    generation_head: &str,
) -> R<String> {
    let mut lines: Vec<String> = vec![
        "# Bundle Manifest".into(),
        String::new(),
        "stage: plan".into(),
    ];
    if let Some(id) = bundle_id {
        lines.push(format!("bundle_id: {id}"));
    }
    lines.push(format!("review_content_id: {review_content_id}"));
    lines.push(format!("work_item_id: {work_item_id}"));
    lines.push(format!("work_item_type: {work_item_type}"));
    if !plan_revision.is_null() {
        lines.push(format!("plan_revision: {}", py_str_value(plan_revision)));
    }
    lines.push(format!("base_commit: {base_commit}"));
    lines.push(format!("worktree_root: {worktree_root}"));
    lines.push(format!("generation_head: {generation_head}"));
    lines.push(String::new());
    lines.push("## Protected paths".into());
    for path in py_sorted(&class.protected.order())? {
        lines.push(format!("- {}", py_str_value(&path)));
    }
    lines.push(String::new());
    lines.push("## Excluded paths (exact match)".into());
    push_items(&mut lines, &class.excluded_paths)?;
    lines.push(String::new());
    lines.push("## Excluded prefixes (directories)".into());
    if class.excluded_prefixes.is_empty() {
        lines.push("(none)".into());
    } else {
        push_items(&mut lines, &class.excluded_prefixes)?;
    }
    Ok(lines.join("\n") + "\n")
}

// ---------------------------------------------------------------------------------------------
// The four writers
// ---------------------------------------------------------------------------------------------

/// `write_manifest_with_verified_identifiers(repo_root, bundle_dir, base, work_item_type,
/// work_item_id, plan_revision, protected, excluded_paths, excluded_prefixes, *, allow_rebind,
/// pin_dir)` (workflow_fingerprint.py:4862): resolves `base`, checks the existing manifest's
/// binding (unless `allow_rebind`), computes `review_content_id` (from the pin when given, else
/// from the worktree), checks `REVIEW_REQUEST.md` states it, computes `bundle_id` over the
/// placeholder and then the final text, recomputes the worktree id from the original `base`, and
/// only then writes `.MANIFEST.md.tmp-<pid>` and replaces `MANIFEST.md`. Returns
/// `(review_content_id, bundle_id)`.
#[allow(clippy::too_many_arguments)]
pub fn write_manifest_with_verified_identifiers(
    git: &dyn GitRunner,
    repo_root: &Path,
    bundle_dir: &Path,
    base: &Value,
    work_item_type: &str,
    work_item_id: &str,
    plan_revision: &Value,
    class: &PlanClassification,
    allow_rebind: bool,
    pin_dir: Option<&Path>,
    pid: u32,
) -> R<(String, String)> {
    let manifest_path = py_join(bundle_dir, Path::new(MANIFEST_FILENAME));
    let base_full = resolve_base_value(git, repo_root, base)?;
    if !allow_rebind {
        assert_manifest_binding_agrees(&manifest_path, &s(work_item_id), &s(&base_full))?;
    }
    let (digest, _) = match pin_dir {
        Some(pin_dir) => compute_review_content_id_plan_stage_from_pin(
            git,
            repo_root,
            pin_dir,
            &s(&base_full),
            &s(work_item_type),
            &s(work_item_id),
            plan_revision,
            class,
        )?,
        None => compute_review_content_id_plan_stage(
            git,
            repo_root,
            &s(&base_full),
            work_item_type,
            work_item_id,
            plan_revision,
            class,
        )?,
    };
    assert_review_request_states_review_content_id(bundle_dir, &s(&digest))?;
    let (worktree_root, generation_head) = current_worktree_root_and_head(git, repo_root)?;
    let (bundle_id, final_content) = bundle_id_of(bundle_dir, |bundle_id| {
        render_plan_manifest(
            &digest,
            class,
            bundle_id,
            work_item_id,
            work_item_type,
            plan_revision,
            &base_full,
            &worktree_root,
            &generation_head,
        )
    })?;
    let (recomputed, _) = compute_review_content_id_plan_stage(
        git,
        repo_root,
        base,
        work_item_type,
        work_item_id,
        plan_revision,
        class,
    )?;
    if recomputed != digest {
        return Err(wf(
            "ReviewContentIdNotIdempotentError",
            pair_repr(&digest, &recomputed),
        ));
    }
    replace_manifest(bundle_dir, &final_content, pid)?;
    Ok((digest, bundle_id))
}

/// `write_manifest_with_verified_identifiers_for_work_item(repo_root, work_item_id, *, base,
/// allow_rebind, bundle_dir, pin_dir)` (workflow_fingerprint.py:4998): the bundle directory
/// (`.ai-review/<id>/current` unless given) must hold the four generation files; the item's
/// plan-stage metadata supplies everything else (`base` replaces its `base_commit`); a staged
/// generation (`bundle_dir` given) checks the live `current/MANIFEST.md`'s binding first; the pin
/// (`.ai-review/<id>/.pin` unless given) is used when it is a directory.
#[allow(clippy::too_many_arguments)]
pub fn write_manifest_with_verified_identifiers_for_work_item(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    base: Option<&Value>,
    allow_rebind: bool,
    bundle_dir: Option<&Path>,
    pin_dir: Option<&Path>,
    pid: u32,
) -> R<(String, String)> {
    let resolved_bundle_dir = bundle_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| scoped_current(repo_root, work_item_id));
    assert_required_generation_files(&resolved_bundle_dir)?;
    let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
    let base_to_use = base
        .cloned()
        .unwrap_or_else(|| metadata.base_commit.clone());
    let pin_dir = pin_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| pin_dir_for_work_item(repo_root, work_item_id));
    if bundle_dir.is_some() && !allow_rebind {
        let live_manifest = py_join(
            &scoped_current(repo_root, work_item_id),
            Path::new(MANIFEST_FILENAME),
        );
        let base_full = resolve_base_value(git, repo_root, &base_to_use)?;
        assert_manifest_binding_agrees(&live_manifest, &s(work_item_id), &s(&base_full))?;
    }
    let class = PlanClassification {
        protected: metadata.protected_paths,
        excluded_paths: metadata.excluded_paths,
        excluded_prefixes: metadata.excluded_prefixes,
    };
    write_manifest_with_verified_identifiers(
        git,
        repo_root,
        &resolved_bundle_dir,
        &base_to_use,
        &metadata.work_item_type,
        &metadata.work_item_id,
        &metadata.plan_revision,
        &class,
        allow_rebind,
        py_is_dir(&pin_dir).then_some(pin_dir.as_path()),
        pid,
    )
}

/// `write_manifest_with_verified_identifiers_implementation_stage(repo_root, bundle_dir, base,
/// head, work_item_type, work_item_id, protected_paths, protected_prefixes, excluded_paths,
/// excluded_prefixes, *, allow_rebind, implementation_revision, reviewed_implementation_head)`
/// (workflow_fingerprint.py:5162): the commit-source counterpart: `base` and `head` resolved
/// (both any decoded value), the binding check, `review_content_id` at `head`, the
/// `REVIEW_REQUEST.md` statement, the identifiers and the recompute (at the resolved commits), the
/// write. `work_item_type` is the decoded value a state entry holds; it is validated where the id
/// computation validates it. `implementation_revision` and `reviewed_implementation_head` are
/// written with `str()` and omitted when `None` (`null`).
#[allow(clippy::too_many_arguments)]
pub fn write_manifest_with_verified_identifiers_implementation_stage(
    git: &dyn GitRunner,
    repo_root: &Path,
    bundle_dir: &Path,
    base: &Value,
    head: &Value,
    work_item_type: &Value,
    work_item_id: &str,
    class: &ImplementationClassification,
    allow_rebind: bool,
    implementation_revision: &Value,
    reviewed_implementation_head: &Value,
    pid: u32,
) -> R<(String, String)> {
    let manifest_path = py_join(bundle_dir, Path::new(MANIFEST_FILENAME));
    let base_full = resolve_base_value(git, repo_root, base)?;
    let head_full = resolve_base_value(git, repo_root, head)?;
    if !allow_rebind {
        assert_manifest_binding_agrees(&manifest_path, &s(work_item_id), &s(&base_full))?;
    }
    // the id computation's own first two steps, so a type that is not a str is refused there
    valid_id(work_item_id)?;
    validate_work_item_type(work_item_type)?;
    let type_str = work_item_type
        .as_str()
        .expect("validate_work_item_type accepts strings only");
    let digest_at = || {
        compute_review_content_id_implementation_stage_at_commit(
            git,
            repo_root,
            &s(&base_full),
            &s(&head_full),
            type_str,
            work_item_id,
            class,
        )
    };
    let (digest, _) = digest_at()?;
    assert_review_request_states_review_content_id(bundle_dir, &s(&digest))?;
    let (worktree_root, generation_head) = current_worktree_root_and_head(git, repo_root)?;
    let shown = |v: &Value| (!v.is_null()).then(|| py_str_value(v));
    let (bundle_id, final_content) = bundle_id_of(bundle_dir, |bundle_id| {
        Ok(render_manifest_md_implementation_stage(
            &digest,
            &class.protected_paths,
            &class.protected_prefixes,
            &class.excluded_paths,
            &class.excluded_prefixes,
            &ManifestFields {
                bundle_id: bundle_id.map(str::to_owned),
                work_item_id: Some(work_item_id.to_owned()),
                work_item_type: Some(type_str.to_owned()),
                plan_revision: None,
                base_commit: Some(base_full.clone()),
                reviewed_implementation_head: shown(reviewed_implementation_head),
                implementation_revision: shown(implementation_revision),
                worktree_root: Some(worktree_root.clone()),
                generation_head: Some(generation_head.clone()),
            },
        )?)
    })?;
    let (recomputed, _) = digest_at()?;
    if recomputed != digest {
        return Err(wf(
            "ReviewContentIdNotIdempotentError",
            pair_repr(&digest, &recomputed),
        ));
    }
    replace_manifest(bundle_dir, &final_content, pid)?;
    Ok((digest, bundle_id))
}

/// `write_manifest_with_verified_identifiers_implementation_stage_for_work_item(repo_root,
/// work_item_id, base, *, head="HEAD", allow_rebind)` (workflow_fingerprint.py:5254): the four
/// generation files must be in `.ai-review/<id>/current`; the state entry supplies the type (a
/// missing entry or a `null` type is `UnknownWorkItemError`), the revision and the reviewed head;
/// the declaration supplies the classification.
pub fn write_manifest_with_verified_identifiers_implementation_stage_for_work_item(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    base: &Value,
    head: &Value,
    allow_rebind: bool,
    pid: u32,
) -> R<(String, String)> {
    let resolved_bundle_dir = scoped_current(repo_root, work_item_id);
    assert_required_generation_files(&resolved_bundle_dir)?;
    let (work_items, _active) = load_workflow_state_work_items(git, repo_root, None)?;
    let entry = match py_get(&work_items, work_item_id)? {
        None | Some(Value::Null) => return Err(wf("UnknownWorkItemError", work_item_id)),
        Some(entry) => entry,
    };
    let work_item_type = match py_get(entry, "work_item_type")? {
        None | Some(Value::Null) => {
            return Err(wf(
                "UnknownWorkItemError",
                format!(
                    "work_items[{}].work_item_type is null",
                    py_repr_str(work_item_id)
                ),
            ))
        }
        Some(t) => t,
    };
    let artifacts_path = artifacts_path_for_work_item(work_item_id)?;
    let class = load_implementation_stage_classification(git, repo_root, &artifacts_path, None)?;
    let field =
        |name: &str| -> R<Value> { Ok(py_get(entry, name)?.cloned().unwrap_or(Value::Null)) };
    write_manifest_with_verified_identifiers_implementation_stage(
        git,
        repo_root,
        &resolved_bundle_dir,
        base,
        head,
        work_item_type,
        work_item_id,
        &class,
        allow_rebind,
        &field("implementation_revision")?,
        &field("reviewed_implementation_head")?,
        pid,
    )
}

// ---------------------------------------------------------------------------------------------
// The closing check and the two finalizers
// ---------------------------------------------------------------------------------------------

/// `Err(e)` of class `class` as its message; any other error propagates.
fn caught(result: R<()>, class: &str) -> R<Option<String>> {
    match result {
        Ok(()) => Ok(None),
        Err(Error::Workflow(e)) if e.class() == class => Ok(Some(e.message().to_owned())),
        Err(e) => Err(e),
    }
}

/// `_closing_bundle_generation_check(repo_root, bundle_dir, archive_path, stage, work_item_id, *,
/// pin_dir=None)` (workflow_fingerprint.py:2852): `(recorded_bundle_id, mismatch_detail)`. The
/// manifest's recorded `bundle_id` (none: `(None, "MANIFEST.md has no recorded bundle_id")`), the
/// directory's and the archive's (extracted into a scratch directory, removed on every path) must
/// agree; then, at the plan stage with a work item, the pinned plan document (when the pin is a
/// directory) and `TEST_RESULTS.md` against this generation's `HEAD`; at the implementation and
/// post-fix stages, `IMPLEMENTATION_SUMMARY.md` against the item's (or the active item's)
/// `implementation_revision`. Only the named staleness errors become the mismatch; every other
/// error propagates.
#[allow(clippy::too_many_arguments)]
pub fn closing_bundle_generation_check(
    git: &dyn GitRunner,
    repo_root: &Path,
    bundle_dir: &Path,
    archive_path: &Path,
    stage: &str,
    work_item_id: Option<&str>,
    pin_dir: Option<&Path>,
    temp: &dyn TempRoot,
) -> R<(Option<String>, Option<String>)> {
    let recorded = read_manifest_identifiers(&py_join(bundle_dir, Path::new(MANIFEST_FILENAME)))?;
    let Some(recorded_bundle_id) = recorded
        .into_iter()
        .find_map(|(k, v)| (k == "bundle_id").then_some(v))
    else {
        return Ok((None, Some("MANIFEST.md has no recorded bundle_id".into())));
    };
    let (ondisk_bundle_id, _) = compute_bundle_id(bundle_dir, None)?;
    let tmp = temp
        .make_dir("tmp")
        .map_err(|e| Error::Workflow(oserror(&e, None, None)))?;
    let result = closing_checks_in(
        git,
        repo_root,
        bundle_dir,
        archive_path,
        stage,
        work_item_id,
        pin_dir,
        &tmp,
        &recorded_bundle_id,
        &ondisk_bundle_id,
    );
    rmtree_ignore_errors(&tmp);
    Ok((Some(recorded_bundle_id), result?))
}

/// The body of the `with tempfile.TemporaryDirectory() as tmp:` block.
#[allow(clippy::too_many_arguments)]
fn closing_checks_in(
    git: &dyn GitRunner,
    repo_root: &Path,
    bundle_dir: &Path,
    archive_path: &Path,
    stage: &str,
    work_item_id: Option<&str>,
    pin_dir: Option<&Path>,
    tmp: &Path,
    recorded_bundle_id: &str,
    ondisk_bundle_id: &str,
) -> R<Option<String>> {
    tarfile::extract_data(archive_path, tmp)?;
    let extracted_root = py_join(tmp, Path::new("current"));
    let (extracted_bundle_id, _) = compute_bundle_id(&extracted_root, None)?;
    if !(recorded_bundle_id == ondisk_bundle_id && ondisk_bundle_id == extracted_bundle_id) {
        return Ok(Some(format!(
            "bundle_id mismatch: manifest={recorded_bundle_id} ondisk={ondisk_bundle_id} \
             extracted={extracted_bundle_id}"
        )));
    }
    match (stage, work_item_id) {
        ("plan", Some(work_item_id)) => {
            let metadata = resolve_plan_stage_metadata(git, repo_root, work_item_id, None)?;
            let pin_dir = pin_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| pin_dir_for_work_item(repo_root, work_item_id));
            let mut mismatch = None;
            if py_is_dir(&pin_dir) {
                let protected = metadata.protected_paths.str_members();
                let fields = PlanStageFields {
                    plan_path: &metadata.plan_path,
                    plan_revision: &metadata.plan_revision,
                    protected_paths: &protected,
                };
                mismatch = caught(
                    assert_plan_stage_document_matches_pin(
                        &pin_dir,
                        bundle_dir,
                        &fields,
                        &extracted_root,
                    )
                    .map_err(Error::Workflow),
                    "PlanStageDocumentStaleError",
                )?;
            }
            if mismatch.is_none() {
                let (_, current_head) = current_worktree_root_and_head(git, repo_root)?;
                mismatch = caught(
                    assert_test_results_consistent_with_plan_review_request(
                        bundle_dir,
                        &metadata.plan_revision,
                        &s(&current_head),
                    )
                    .map_err(Error::Workflow),
                    "TestResultsStaleError",
                )?;
            }
            Ok(mismatch)
        }
        ("implementation" | "post-fix", _) => {
            let (work_items, active) = load_workflow_state_work_items(git, repo_root, None)?;
            let completeness_id = match work_item_id {
                Some(id) => s(id),
                None => active,
            };
            if completeness_id.is_null() {
                return Ok(Some(
                    "work_item_id was omitted and WORKFLOW_STATE.json has no active_work_item_id \
                     to resolve implementation_revision from -- cannot verify \
                     implementation/post-fix stage completeness"
                        .into(),
                ));
            }
            let entry = py_get_value(&work_items, &completeness_id)?;
            let implementation_revision = match entry {
                Some(entry) if py_truthy(entry) => {
                    py_get(entry, "implementation_revision")?.cloned()
                }
                _ => None,
            };
            caught(
                assert_stage_completeness(
                    bundle_dir,
                    &s(stage),
                    None,
                    Some(&implementation_revision.unwrap_or(Value::Null)),
                )
                .map_err(Error::Workflow),
                "StageCompletenessError",
            )
        }
        _ => Ok(None),
    }
}

/// What a finalizer returns: `{"status": ..., ...}`, keys in the order Python builds them.
pub type Outcome = Vec<(&'static str, Value)>;

/// `finalize_bundle_generation(repo_root, bundle_dir, archive_path, stage, work_item_id)`
/// (workflow_fingerprint.py:2947): the closing check; no recorded id is `{"status": "error"}`; a
/// mismatch withdraws the item's bundle (`withdraw_bundle`, which resolves the item's own bundle
/// directory) when a work item is named (`{"status": "withdrawn", ..., "quarantine"}`), else is
/// `{"status": "mismatch"}`; success clears the item's `REJECTED` marker (`{"status": "ok",
/// "bundle_id"}`).
#[allow(clippy::too_many_arguments)]
pub fn finalize_bundle_generation(
    git: &dyn GitRunner,
    repo_root: &Path,
    bundle_dir: &Path,
    archive_path: &Path,
    stage: &str,
    work_item_id: Option<&str>,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
) -> R<Outcome> {
    let (recorded_bundle_id, mismatch_detail) = closing_bundle_generation_check(
        git,
        repo_root,
        bundle_dir,
        archive_path,
        stage,
        work_item_id,
        None,
        temp,
    )?;
    let detail = |d: &Option<String>| d.clone().map_or(Value::Null, Value::String);
    let Some(recorded_bundle_id) = recorded_bundle_id else {
        return Ok(vec![
            ("status", s("error")),
            ("message", detail(&mismatch_detail)),
        ]);
    };
    if let Some(mismatch) = mismatch_detail {
        if let Some(work_item_id) = work_item_id {
            let quarantine = withdraw_bundle(repo_root, work_item_id, &mismatch, ids)?;
            return Ok(vec![
                ("status", s("withdrawn")),
                ("message", s(&mismatch)),
                ("quarantine", s(&path_text(&quarantine))),
            ]);
        }
        return Ok(vec![("status", s("mismatch")), ("message", s(&mismatch))]);
    }
    if let Some(work_item_id) = work_item_id {
        clear_rejected_marker_if_present(repo_root, work_item_id)?;
    }
    Ok(vec![
        ("status", s("ok")),
        ("bundle_id", s(&recorded_bundle_id)),
    ])
}

/// The note of a failed staged finalization.
pub const STAGED_FAILURE_NOTE: &str = "staging discarded; the previous current/, archive and .pin \
     are unchanged; no REJECTED marker written";

/// `finalize_staged_plan_bundle_generation(repo_root, work_item_id, token)`
/// (workflow_fingerprint.py:3173): the closing check over the staging bundle, archive and pin.
/// Any failure, the check's own exceptions included (`except Exception`, reported as
/// `"<Class>: <message>"`), discards the staging area and is `{"status": "failed", "message",
/// "note"}`; success promotes the staging generation and clears the `REJECTED` marker. An invalid
/// id or token raises before the check; a promotion failure raises. A refusal of the port's JSON
/// domain is not an exception of Python's and is never caught (it fails closed).
pub fn finalize_staged_plan_bundle_generation(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    token: &Value,
    temp: &dyn TempRoot,
) -> R<Outcome> {
    let paths =
        crate::fingerprint::plan_stage_staging_paths(&path_text(repo_root), work_item_id, token)?;
    let token = token.as_str().expect("a validated staging token is a str");
    let path_of = |key: &str| PathBuf::from(&paths[key]);
    let checked = closing_bundle_generation_check(
        git,
        repo_root,
        &path_of("bundle_dir"),
        &path_of("archive"),
        "plan",
        Some(work_item_id),
        Some(&path_of("pin_dir")),
        temp,
    );
    let (recorded_bundle_id, mismatch_detail) = match checked {
        Ok(pair) => pair,
        Err(e) if e.is_parity_domain_refusal() => return Err(e),
        Err(e) => (None, Some(format!("{}: {}", e.class_name(), e.message()))),
    };
    match (recorded_bundle_id, mismatch_detail) {
        (Some(bundle_id), None) => {
            promote_plan_stage_staging(repo_root, work_item_id, token)?;
            clear_rejected_marker_if_present(repo_root, work_item_id)?;
            Ok(vec![("status", s("ok")), ("bundle_id", s(&bundle_id))])
        }
        (_, mismatch_detail) => {
            discard_plan_stage_staging(repo_root, work_item_id, token)?;
            Ok(vec![
                ("status", s("failed")),
                (
                    "message",
                    mismatch_detail.map_or(Value::Null, Value::String),
                ),
                ("note", s(STAGED_FAILURE_NOTE)),
            ])
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The consumed plan review content ids
// ---------------------------------------------------------------------------------------------

/// `_consumed_plan_review_content_ids_of(repo_root, work_item_id)` (workflow_fingerprint.py:3240):
/// the `str` members of the entry's `consumed_plan_review_content_ids` (any iterable: a list's
/// elements, a dict's keys, a string's characters) and the `str` `review_content_id` of its
/// `plan_review_binding.consumed`, as a set (listed in first-seen order; Python's set order follows
/// the hash seed, so callers and the wrapper sort it).
pub fn consumed_plan_review_content_ids_of(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<Vec<String>> {
    let (work_items, _active) = load_workflow_state_work_items(git, repo_root, None)?;
    let empty = Value::Object(serde_json::Map::new());
    let work_item = match py_get(&work_items, work_item_id)? {
        Some(v) if py_truthy(v) => v,
        _ => &empty,
    };
    let mut ids: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !ids.iter().any(|x| x == id) {
            ids.push(id.to_owned());
        }
    };
    let listed = match py_get(work_item, "consumed_plan_review_content_ids")? {
        Some(v) if py_truthy(v) => py_iter(v)?,
        _ => Vec::new(),
    };
    for value in &listed {
        if let Value::String(id) = value {
            add(id);
        }
    }
    let binding = py_get(work_item, "plan_review_binding")?;
    let consumed = match binding {
        Some(b @ Value::Object(_)) => py_get(b, "consumed")?,
        _ => None,
    };
    if let Some(consumed @ Value::Object(_)) = consumed {
        if let Some(Value::String(id)) = py_get(consumed, "review_content_id")? {
            add(id);
        }
    }
    Ok(ids)
}
