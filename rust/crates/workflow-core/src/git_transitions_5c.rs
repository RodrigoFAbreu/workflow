//! The git- and IO-reaching history, verifier and commit helpers of `workflow_state.py` (port
//! step 5c, first part: the trailer discovery, the per-commit validators, the pinned evidence
//! checkout, the isolated verifier and the review-entry commit). The claim, guard, lock,
//! identity and configuration functions of the same slice are in
//! [`crate::git_transitions_5c_claims`]. Each function names its Python original and line
//! (Workflow 2.29.17); every git call goes through the 4a seam ([`crate::git`]), the scratch
//! directories through the [`TempRoot`] seam, and the interpreter of the isolated verifier
//! through the same [`GitRunner`] seam as slice 5a's drivers.
//!
//! `_static_import_closure` (workflow_state.py:13194), held back here for its parser, is ported
//! in step 5g over `workflow_pyast` ([`crate::git_transitions_5g::static_import_closure`]).
//!
//! Parameters that Python reads off a hand-written document stay `serde_json` [`Value`]s, so a
//! wrong type raises Python's own `TypeError`, `AttributeError` or `KeyError` (D-011): the work
//! item of `verify_checkpoint_completions`, its id, the work item id of the four
//! `discover_*` searches, the census and the evidence ids. The identifiers every call site takes
//! from a command line or a state key (`commit`, `trailer_key`, `base_commit`, `head`) are `&str`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{
    COMPLETION_OBLIGATION_CONFORMANCE, LEGACY_RETIREMENT_CONFIRMATION_PREFIX,
    LEGACY_RETIREMENT_FIELDS, LEGACY_RETIREMENT_TRAILER, ORDINARY_BUNDLE_GENERATION_RECORD_FIELDS,
    RECOVERED_BUNDLE_GENERATION_RECORD_FIELDS,
    RECOVERED_BUNDLE_GENERATION_RECORD_LEGAL_SOURCE_PHASES, RESUME_CONFIRMATION_PREFIX,
    RESUME_IMPLEMENTATION_FIELDS, REVIEW_STAGE_WRITE_COMMIT_FIELDS, REVIEW_SUBJECT_ROSTER,
    STATE_WRITER_SURFACE_PREFIXES, VERIFIER_ENTRY,
};
use crate::errors::is_workflow_class;
use crate::git::{hardened_run, hardened_run_bytes, run_text, GitEnv, GitFor, GitRunner};
use crate::git_state::{
    attr_get, blob_mode_and_sha_at_commit, hash_object, read_json_at_commit_or_empty,
    scoped_state_from, Scope, DEFAULT_STATE_PATH,
};
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::pure_state::bundle_generation::{
    bundle_generation_record_role, bundle_generation_recovered_role_legal_committed_phases,
    bundle_generation_target_phase,
};
use crate::pure_state::confirmation::validate_user_only_confirmation;
use crate::pure_state::literals::ambiguous_trailer_recovery_hint;
use crate::pure_state::paths::{
    ledger_status_path_for_work_item, wf8c_evidence_path_for_work_item,
};
use crate::pure_state::verifier::{
    build_verifier_driver, census_module_names, git_blob_sha1, module_candidate_paths,
    parse_review_subject_declarations, parse_state_writer_declarations,
};
use crate::pure_state::views::require_state_revision_step;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_sorted, py_subscript, Hashing};
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, oserror, py_is_symlink, py_join, read_bytes, rmtree_ignore_errors,
};
use crate::pyfmt::{
    is_space, py_eq, py_repr_code_points, py_repr_list, py_repr_str, py_repr_value, py_strip,
    py_truthy, py_type_name, splitlines,
};
use crate::state_reader::{load_json, py_path_str};
use crate::temp::TempRoot;
use crate::trailers::commit_trailers;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn malformed(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

fn str_value(s: &str) -> Value {
    Value::String(s.to_owned())
}

// ---------------------------------------------------------------------------
// The trailer search.
// ---------------------------------------------------------------------------

/// The role-specific tie-break of `_discover_trailer_commits`: `verify(repo_root, commit,
/// value, candidates)`.
pub type Verify<'a> = &'a mut dyn FnMut(&Path, &str, &str, &[String]) -> R<bool>;

/// `trailers.get("Workflow-Work-Item") != work_item_id`, negated: an absent trailer is `None`,
/// which equals only a `None` id; a trailer value is a `str`, which equals only the same `str`.
fn id_matches(trailer: Option<&str>, work_item_id: &Value) -> bool {
    match work_item_id {
        Value::String(s) => trailer == Some(s),
        Value::Null => trailer.is_none(),
        _ => false,
    }
}

/// `_discover_trailer_commits(repo_root, trailer_key, work_item_id, base_commit, head, *,
/// ambiguous_error_cls, verify=None)` (workflow_state.py:2148): `{trailer_value: commit}`, in
/// the order the values were first met, for the commits of `base_commit..head` that carry both
/// the trailer and the work-item trailer, after the first-parent tie-break and the optional
/// `verify`. `ambiguous_error_cls` is the name of the workflow exception class.
#[allow(clippy::too_many_arguments)]
pub fn discover_trailer_commits(
    git: &dyn GitRunner,
    repo_root: &Path,
    trailer_key: &str,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
    ambiguous_error_cls: &str,
    mut verify: Option<Verify<'_>>,
) -> R<Vec<(String, String)>> {
    assert!(
        is_workflow_class(ambiguous_error_cls),
        "{ambiguous_error_cls} is not a workflow exception class"
    );
    let out = run_text(
        git,
        &[
            "git",
            "log",
            "--format=%H",
            &format!("{base_commit}..{head}"),
        ],
        repo_root,
        GitEnv::Inherit,
    )?;
    let commits = t::nonempty_lines(&out);

    let mut matches_by_value: Vec<(String, Vec<String>)> = Vec::new();
    for commit in &commits {
        let trailers = commit_trailers(git, repo_root, commit)?;
        if !id_matches(trailers.get("Workflow-Work-Item"), work_item_id) {
            continue;
        }
        let Some(value) = trailers.get(trailer_key).filter(|v| !v.is_empty()) else {
            continue;
        };
        match matches_by_value.iter_mut().find(|(v, _)| v == value) {
            Some((_, list)) => list.push(commit.clone()),
            None => matches_by_value.push((value.to_owned(), vec![commit.clone()])),
        }
    }

    let first_parent: BTreeSet<String> = t::first_parent_commits_ordered(git, repo_root, head)?
        .into_iter()
        .collect();
    let mut resolved = Vec::new();
    for (value, candidates) in &matches_by_value {
        if candidates.len() == 1 {
            resolved.push((value.clone(), candidates[0].clone()));
            continue;
        }
        let tie_broken: Vec<String> = candidates
            .iter()
            .filter(|c| first_parent.contains(*c))
            .cloned()
            .collect();
        if tie_broken.len() == 1 {
            resolved.push((value.clone(), tie_broken[0].clone()));
            continue;
        }
        let hint = ambiguous_trailer_recovery_hint(&str_value(trailer_key));
        if tie_broken.len() > 1 {
            if let Some(verify) = verify.as_mut() {
                let mut verified = Vec::new();
                for c in &tie_broken {
                    if verify(repo_root, c, value, &tie_broken)? {
                        verified.push(c.clone());
                    }
                }
                if verified.len() == 1 {
                    resolved.push((value.clone(), verified[0].clone()));
                    continue;
                }
                return Err(malformed(
                    ambiguous_error_cls,
                    format!(
                        "{trailer_key} {} for work item {} has {} trailer matches in \
                         {base_commit}..{head}, {} first-parent-ancestor candidates, and {} that \
                         pass role-specific verification (candidates: {}); {hint}",
                        py_repr_str(value),
                        py_repr_value(work_item_id),
                        candidates.len(),
                        tie_broken.len(),
                        verified.len(),
                        py_repr_list(candidates)
                    ),
                ));
            }
        }
        return Err(malformed(
            ambiguous_error_cls,
            format!(
                "{trailer_key} {} for work item {} has {} trailer matches in \
                 {base_commit}..{head}, and {} remain after the first-parent-ancestor tie-break \
                 (candidates: {}); {hint}",
                py_repr_str(value),
                py_repr_value(work_item_id),
                candidates.len(),
                tie_broken.len(),
                py_repr_list(candidates)
            ),
        ));
    }
    Ok(resolved)
}

/// `dict.get(key, {})` of a decoded JSON dict by an arbitrary key: a dict has only `str` keys,
/// so any other hashable key finds nothing, an unhashable one is a `TypeError`, a non-dict an
/// `AttributeError`.
fn dict_get_or_empty(container: &Value, key: &Value) -> R<Value> {
    let empty = Value::Object(Map::new());
    match (container, key) {
        (Value::Object(m), Value::String(s)) => Ok(m.get(s).cloned().unwrap_or(empty)),
        (Value::Object(_), Value::Array(_) | Value::Object(_)) => {
            py_key(key, Hashing::DictKey)?;
            Ok(empty)
        }
        (Value::Object(_), _) => Ok(empty),
        _ => {
            py_get(container, "")?;
            Ok(empty)
        }
    }
}

/// `_checkpoint_commit_claims_complete(...)` for a work item id of any JSON type (a hand-edited
/// `work_item["work_item_id"]` reaches it through `verify_checkpoint_completions`).
pub fn claims_complete(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    checkpoint_id: &str,
    work_item_id: &Value,
) -> R<bool> {
    if let Value::String(id) = work_item_id {
        return t::checkpoint_commit_claims_complete(git, repo_root, commit, checkpoint_id, id);
    }
    let state = read_json_at_commit_or_empty(git, repo_root, commit, DEFAULT_STATE_PATH)?;
    let items = dict_get_or_empty(&state, &str_value("work_items"))?;
    let item = dict_get_or_empty(&items, work_item_id)?;
    let checkpoints = dict_get_or_empty(&item, &str_value("checkpoints"))?;
    let entry = dict_get_or_empty(&checkpoints, &str_value(checkpoint_id))?;
    Ok(matches!(attr_get(&entry, "status")?, Some(Value::String(s)) if s == "COMPLETE"))
}

/// `discover_checkpoint_commits(repo_root, work_item_id, base_commit, head="HEAD")`
/// (workflow_state.py:2255): `{checkpoint_id: commit}`, ties broken by the committed state that
/// records the checkpoint `COMPLETE`.
pub fn discover_checkpoint_commits(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
) -> R<Vec<(String, String)>> {
    let mut verify = |root: &Path, commit: &str, checkpoint_id: &str, _candidates: &[String]| {
        claims_complete(git, root, commit, checkpoint_id, work_item_id)
    };
    discover_trailer_commits(
        git,
        repo_root,
        "Workflow-Checkpoint",
        work_item_id,
        base_commit,
        head,
        "AmbiguousCheckpointTrailerError",
        Some(&mut verify),
    )
}

/// `discover_approval_commits(repo_root, trailer_key, work_item_id, base_commit, head="HEAD")`
/// (workflow_state.py:2279): `{review_content_id: commit}` of the approval trailer family.
pub fn discover_approval_commits(
    git: &dyn GitRunner,
    repo_root: &Path,
    trailer_key: &str,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
) -> R<Vec<(String, String)>> {
    discover_trailer_commits(
        git,
        repo_root,
        trailer_key,
        work_item_id,
        base_commit,
        head,
        "AmbiguousApprovalTrailerError",
        None,
    )
}

/// `matches.get(key)` of a `{str: str}` dict by a decoded JSON key.
fn dict_get_str(matches: &[(String, String)], key: &Value) -> R<Option<String>> {
    py_key(key, Hashing::DictKey)?;
    Ok(match key {
        Value::String(s) => matches.iter().find(|(k, _)| k == s).map(|(_, v)| v.clone()),
        _ => None,
    })
}

/// `discover_plan_approval_commit(repo_root, work_item_id, review_content_id, base_commit,
/// head="HEAD")` (workflow_state.py:2296).
pub fn discover_plan_approval_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    review_content_id: &Value,
    base_commit: &str,
    head: &str,
) -> R<Option<String>> {
    let matches = discover_approval_commits(
        git,
        repo_root,
        "Workflow-Plan-Approval",
        work_item_id,
        base_commit,
        head,
    )?;
    dict_get_str(&matches, review_content_id)
}

/// `discover_technical_approval_commit(...)` (workflow_state.py:2306).
pub fn discover_technical_approval_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    review_content_id: &Value,
    base_commit: &str,
    head: &str,
) -> R<Option<String>> {
    let matches = discover_approval_commits(
        git,
        repo_root,
        "Workflow-Technical-Approval",
        work_item_id,
        base_commit,
        head,
    )?;
    dict_get_str(&matches, review_content_id)
}

/// `discover_bundle_generation_record_commits(repo_root, work_item_id, base_commit,
/// head="HEAD")` (workflow_state.py:15470): the chain tip breaks a tie.
pub fn discover_bundle_generation_record_commits(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
) -> R<Vec<(String, String)>> {
    let mut verify = |root: &Path, commit: &str, value: &str, candidates: &[String]| {
        t::bundle_generation_record_chain_tip(git, root, commit, value, candidates)
    };
    discover_trailer_commits(
        git,
        repo_root,
        "Workflow-Bundle-Generation-Record",
        work_item_id,
        base_commit,
        head,
        "AmbiguousBundleGenerationRecordTrailerError",
        Some(&mut verify),
    )
}

/// `discover_functional_checklist_commits(repo_root, work_item_id, base_commit,
/// head="HEAD")` (workflow_state.py:16336).
pub fn discover_functional_checklist_commits(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
) -> R<Vec<(String, String)>> {
    discover_trailer_commits(
        git,
        repo_root,
        "Workflow-Functional-Checklist",
        work_item_id,
        base_commit,
        head,
        "AmbiguousFunctionalChecklistTrailerError",
        None,
    )
}

/// `verify_checkpoint_completions(work_item, repo_root, base_commit, head="HEAD")`
/// (workflow_state.py:2399): every checkpoint recorded `COMPLETE` has a reachable trailer
/// commit (`CheckpointNotReachableError`).
pub fn verify_checkpoint_completions(
    git: &dyn GitRunner,
    work_item: &Value,
    repo_root: &Path,
    base_commit: &str,
    head: &str,
) -> R<()> {
    let work_item_id = py_subscript(work_item, "work_item_id")?;
    let discovered = discover_checkpoint_commits(git, repo_root, work_item_id, base_commit, head)?;
    let empty = Value::Object(Map::new());
    let checkpoints = py_get(work_item, "checkpoints")?.unwrap_or(&empty);
    for (checkpoint_id, entry) in crate::pyfmt::ops::py_items(checkpoints)? {
        let complete =
            matches!(py_get(entry, "status")?, Some(Value::String(s)) if s == "COMPLETE");
        if complete && !discovered.iter().any(|(k, _)| k == checkpoint_id) {
            return Err(malformed(
                "CheckpointNotReachableError",
                format!(
                    "{}/{checkpoint_id} is COMPLETE in state but no commit in \
                     {base_commit}..{head} carries a matching \
                     Workflow-Checkpoint/Workflow-Work-Item trailer pair",
                    crate::pyfmt::py_str_value(work_item_id)
                ),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The writer surface and the review-subject roster.
// ---------------------------------------------------------------------------

/// The `Discovery` of `discover_state_writers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub surface_census: Vec<t::TreeBlob>,
    pub writers: Vec<String>,
    pub publisher: String,
    pub non_writers: Vec<String>,
}

/// `discover_state_writers(repo_root, commit)` (workflow_state.py:11761): the complete census of
/// the two writer surfaces at `commit`, the declared writers, the sole publisher and the
/// declared non-writers (`StateWriterDeclarationError` for a missing or contradictory
/// declaration).
pub fn discover_state_writers(git: &dyn GitRunner, repo_root: &Path, commit: &str) -> R<Discovery> {
    let mut census: Vec<t::TreeBlob> = Vec::new();
    for prefix in STATE_WRITER_SURFACE_PREFIXES {
        for entry in t::ls_tree_at_commit(git, repo_root, commit, prefix)? {
            if *prefix == "scripts/" && entry.path.ends_with("_test.py") {
                continue;
            }
            census.push(entry);
        }
    }
    census.sort_by(|a, b| a.path.cmp(&b.path));

    let declaration_error = |m: String| malformed("StateWriterDeclarationError", m);
    let mut writers = Vec::new();
    let mut non_writers = Vec::new();
    let mut publisher: Option<String> = None;
    for entry in &census {
        let text = hardened_run(git, &["cat-file", "blob", &entry.blob], repo_root)?;
        let declared = parse_state_writer_declarations(&Value::String(text))?;
        let distinct: BTreeSet<&String> = declared.iter().collect();
        if distinct.len() != 1 {
            return Err(declaration_error(format!(
                "{} at {commit} has a missing or contradictory state_writer declaration \
                 (found: {})",
                py_repr_str(&entry.path),
                py_repr_list(&declared)
            )));
        }
        let value = distinct.into_iter().next().cloned().unwrap_or_default();
        match value.as_str() {
            "true" => writers.push(entry.path.clone()),
            "false" => non_writers.push(entry.path.clone()),
            _ => {
                if let Some(first) = &publisher {
                    return Err(declaration_error(format!(
                        "more than one file declares state_writer: \"publisher\" ({} and {}) -- \
                         exactly one is required",
                        py_repr_str(first),
                        py_repr_str(&entry.path)
                    )));
                }
                publisher = Some(entry.path.clone());
            }
        }
    }
    let Some(publisher) = publisher else {
        return Err(declaration_error(
            "no file on any declared surface declares state_writer: \"publisher\"".to_owned(),
        ));
    };
    if publisher != VERIFIER_ENTRY {
        return Err(declaration_error(format!(
            "the declared publisher {} is not {}, the serialization helper the projection names",
            py_repr_str(&publisher),
            py_repr_str(VERIFIER_ENTRY)
        )));
    }
    writers.sort();
    non_writers.sort();
    Ok(Discovery {
        surface_census: census,
        writers,
        publisher,
        non_writers,
    })
}

/// `discover_review_subject_declarations(repo_root, commit)` (workflow_state.py:11943): the
/// declared `review-subject:` of every roster file at `commit`, keyed by path in sorted order.
pub fn discover_review_subject_declarations(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> R<Vec<(String, String)>> {
    let declaration_error = |m: String| malformed("ReviewSubjectDeclarationError", m);
    let mut roster: Vec<&str> = REVIEW_SUBJECT_ROSTER.to_vec();
    roster.sort();
    let mut declarations = Vec::new();
    for path in roster {
        let Some((_mode, blob)) = blob_mode_and_sha_at_commit(git, repo_root, commit, path)? else {
            return Err(declaration_error(format!(
                "{} does not exist at {commit}",
                py_repr_str(path)
            )));
        };
        let text = hardened_run(git, &["cat-file", "blob", &blob], repo_root)?;
        let declared = parse_review_subject_declarations(&Value::String(text))?;
        let distinct: BTreeSet<&String> = declared.iter().collect();
        if distinct.len() != 1 {
            return Err(declaration_error(format!(
                "{} at {commit} has a missing or contradictory review-subject declaration \
                 (found: {})",
                py_repr_str(path),
                py_repr_list(&declared)
            )));
        }
        let value = distinct.into_iter().next().cloned().unwrap_or_default();
        declarations.push((path.to_owned(), value));
    }
    Ok(declarations)
}

/// `re.search(...) is not None` for `_DIRECT_WRITE_VIOLATION_RE`
/// (`_publish_state_file | open\([^)]*WORKFLOW_STATE\.json[^)]*['"]w |
/// >{1,2}\s*\S*WORKFLOW_STATE\.json | sed\s+-i[^\n]*WORKFLOW_STATE\.json`).
pub fn direct_write_violation(text: &str) -> bool {
    const NAME: &str = "WORKFLOW_STATE.json";
    if text.contains("_publish_state_file") {
        return true;
    }
    // open\([^)]*NAME[^)]*['"]w : inside one `open(` argument run (no `)`), the name, then a
    // quote and `w` after it.
    for (at, _) in text.match_indices("open(") {
        let rest = &text[at + 5..];
        let region = rest.split(')').next().unwrap_or(rest);
        if let Some(q) = region.find(NAME) {
            let after = &region[q + NAME.len()..];
            if after.contains("'w") || after.contains("\"w") {
                return true;
            }
        }
    }
    // >{1,2}\s*\S*NAME : after a `>`, blanks, then a run of non-blanks that holds the name.
    for (at, _) in text.match_indices('>') {
        let rest = text[at + 1..].trim_start_matches(is_space);
        let run = rest.split(is_space).next().unwrap_or("");
        if run.contains(NAME) {
            return true;
        }
    }
    // sed\s+-i[^\n]*NAME
    for (at, _) in text.match_indices("sed") {
        let rest = &text[at + 3..];
        let tail = rest.trim_start_matches(is_space);
        if tail.len() < rest.len() {
            if let Some(after_flag) = tail.strip_prefix("-i") {
                let line = after_flag.split('\n').next().unwrap_or(after_flag);
                if line.contains(NAME) {
                    return true;
                }
            }
        }
    }
    false
}

/// `_NON_WRITER_VIOLATION_RE` is the direct-write pattern or `state_transaction\s*\(`.
pub fn non_writer_violation(text: &str) -> bool {
    if direct_write_violation(text) {
        return true;
    }
    text.match_indices("state_transaction").any(|(at, m)| {
        text[at + m.len()..]
            .trim_start_matches(is_space)
            .starts_with('(')
    })
}

fn fail_dict(failing: &[String]) -> Value {
    let mut m = Map::new();
    m.insert("status".into(), str_value("FAIL"));
    m.insert("detail".into(), Value::String(failing.join("; ")));
    m.insert(
        "failing_assertions".into(),
        Value::Array(failing.iter().map(|f| str_value(f)).collect()),
    );
    Value::Object(m)
}

/// `verify_wfo_state_serialization(repo_root, commit)` (workflow_state.py:12489): the bound
/// conformance of `WFO-STATE-SERIALIZATION`, `{status, detail, failing_assertions}`.
pub fn verify_wfo_state_serialization(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> R<Value> {
    let discovery = match discover_state_writers(git, repo_root, commit) {
        Ok(d) => d,
        Err(Error::Workflow(e)) if e.class() == "StateWriterDeclarationError" => {
            return Ok(fail_dict(&[e.message().to_owned()]))
        }
        Err(e) => return Err(e),
    };
    let blob_of = |path: &str| {
        discovery
            .surface_census
            .iter()
            .find(|e| e.path == path)
            .map(|e| e.blob.clone())
    };
    let mut failing: Vec<String> = Vec::new();
    for path in &discovery.writers {
        let blob = blob_of(path).unwrap_or_default();
        let text = hardened_run(git, &["cat-file", "blob", &blob], repo_root)?;
        if !text.contains("state_transaction") && !text.contains("state_lock") {
            failing.push(format!(
                "{path}: declared state_writer: true but its documented procedure does not name \
                 state_transaction/state_lock"
            ));
        }
        if direct_write_violation(&text) {
            failing.push(format!(
                "{path}: declared state_writer: true but its documented procedure also \
                 describes a direct write of the state path outside \
                 state_transaction/_publish_state_file"
            ));
        }
    }
    for path in &discovery.non_writers {
        let blob = blob_of(path).unwrap_or_default();
        let text = hardened_run(git, &["cat-file", "blob", &blob], repo_root)?;
        if non_writer_violation(&text) {
            failing.push(format!(
                "{path}: declared state_writer: false but references the publisher or a \
                 write-mode open of the state path"
            ));
        }
    }
    match blob_of(&discovery.publisher) {
        None => failing.push(format!(
            "declared publisher {} not found in the surface census",
            py_repr_str(&discovery.publisher)
        )),
        Some(blob) => {
            let text = hardened_run(git, &["cat-file", "blob", &blob], repo_root)?;
            if !text.contains("def state_lock(") || !text.contains("def state_transaction(") {
                failing.push(format!(
                    "declared publisher {} does not define state_lock/state_transaction",
                    py_repr_str(&discovery.publisher)
                ));
            }
        }
    }
    if !failing.is_empty() {
        return Ok(fail_dict(&failing));
    }
    let mut m = Map::new();
    m.insert("status".into(), str_value("PASS"));
    m.insert(
        "detail".into(),
        Value::String(format!(
            "{} writer(s), 1 publisher, {} non-writer(s) all conform",
            discovery.writers.len(),
            discovery.non_writers.len()
        )),
    );
    m.insert("failing_assertions".into(), Value::Array(Vec::new()));
    Ok(Value::Object(m))
}

// ---------------------------------------------------------------------------
// Pinned reads of the reconciliation evidence and the committed item view.
// ---------------------------------------------------------------------------

/// One `{item: evidence}` dict in insertion order (`True` and `1` are one key).
fn collect_evidence(out: &mut Vec<(Value, String)>, document: &Value, only_new: bool) -> R<()> {
    let Value::Object(_) = document else {
        return Ok(());
    };
    let empty = Value::Array(Vec::new());
    for record in py_iter(py_get(document, "entries")?.unwrap_or(&empty))? {
        if !record.is_object() {
            continue;
        }
        let item = py_get(&record, "item")?.unwrap_or(&Value::Null);
        let ev = py_get(&record, "evidence")?.unwrap_or(&Value::Null);
        let is_int = matches!(item, Value::Number(_) | Value::Bool(_));
        let Value::String(text) = ev else { continue };
        if !is_int || text.is_empty() {
            continue;
        }
        let key = py_key(item, Hashing::DictKey)?;
        let at = out
            .iter()
            .position(|(k, _)| py_key(k, Hashing::DictKey).ok().as_ref() == Some(&key));
        match at {
            Some(_) if only_new => {}
            Some(i) => out[i].1 = text.clone(),
            None => out.push((item.clone(), text.clone())),
        }
    }
    Ok(())
}

/// `_reconciliation_evidence_ids_at_commit(repo_root, commit, work_item_id)`
/// (workflow_state.py:12604): `{item: evidence_test_id}` from the ledger status (its entry
/// evidence wins) and the WF8c companion file, both read at `commit`.
pub fn reconciliation_evidence_ids_at_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &Value,
) -> R<Vec<(Value, String)>> {
    let mut evidence = Vec::new();
    let ledger_path = ledger_status_path_for_work_item(work_item_id)?;
    if let Some(ledger) =
        t::git_show_json_at_commit(git, repo_root, commit, &py_path_str(&ledger_path))?
    {
        collect_evidence(&mut evidence, &ledger, false)?;
    }
    let companion_path = wf8c_evidence_path_for_work_item(work_item_id)?;
    if let Some(companion) =
        t::git_show_json_at_commit(git, repo_root, commit, &py_path_str(&companion_path))?
    {
        collect_evidence(&mut evidence, &companion, true)?;
    }
    Ok(evidence)
}

/// `_committed_item_view(cwd, rev, work_item_id)` (workflow_state.py:8045): the item view of the
/// state committed at `rev`, `None` when the revision or the file does not exist. `cwd` is a
/// `str` (`worktree["path"]`).
pub fn committed_item_view(
    git: &dyn GitRunner,
    cwd: &Path,
    rev: &str,
    work_item_id: &Value,
) -> R<Option<Value>> {
    let Some(raw) = t::committed_blob(git, cwd, rev, DEFAULT_STATE_PATH)? else {
        return Ok(None);
    };
    let where_ = format!("{}:{rev}:{DEFAULT_STATE_PATH}", py_path_str(cwd));
    let state = crate::pure_state::views::parse_state_bytes(&raw, &where_)?;
    let view = crate::pure_state::views::item_view(Some(&state), work_item_id, &where_)?;
    Ok(view.map(|v| v.to_value()))
}

// ---------------------------------------------------------------------------
// The per-commit validators.
// ---------------------------------------------------------------------------

fn state_phase(state: &Value, work_item_id: &str) -> R<Value> {
    let items = t_get_or_empty(state, "work_items")?;
    let item = t_get_or_empty(&items, work_item_id)?;
    Ok(py_get(&item, "phase")?.cloned().unwrap_or(Value::Null))
}

fn t_get_or_empty(value: &Value, key: &str) -> R<Value> {
    let empty = Value::Object(Map::new());
    Ok(py_get(value, key)?.cloned().unwrap_or(empty))
}

/// `value in <frozenset of str>`: an unhashable value is the `TypeError` of CPython.
fn in_str_set(value: &Value, members: &[&str]) -> R<bool> {
    py_key(value, Hashing::SetElement)?;
    Ok(matches!(value, Value::String(s) if members.contains(&s.as_str())))
}

fn has_field(diff: &[Value], name: &str) -> bool {
    diff.iter()
        .any(|k| matches!(k, Value::String(s) if s == name))
}

fn subset_of(diff: &[Value], allowed: &[&str]) -> bool {
    diff.iter()
        .all(|k| matches!(k, Value::String(s) if allowed.contains(&s.as_str())))
}

fn repr_sorted_fields(diff: &[Value]) -> R<String> {
    Ok(t::repr_values(&py_sorted(diff)?))
}

fn repr_sorted_strs(items: &[&str]) -> String {
    let mut v: Vec<String> = items.iter().map(|s| (*s).to_owned()).collect();
    v.sort();
    py_repr_list(&v)
}

/// `{sorted(paths)}` of the `!= {state_rel}` message: the set difference reported as a list.
fn changed_paths_sorted(paths: &BTreeSet<String>) -> String {
    py_repr_list(&paths.iter().cloned().collect::<Vec<_>>())
}

/// `validate_bundle_generation_record_commit(repo_root, commit, work_item_id)`
/// (workflow_state.py:15678): the role-specific contract of a `Workflow-Bundle-Generation-Record`
/// commit (`MalformedBundleGenerationRecordCommitError`).
pub fn validate_bundle_generation_record_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<()> {
    let bad = |m: String| malformed("MalformedBundleGenerationRecordCommitError", m);
    let id = py_repr_str(work_item_id);
    let state_rel = DEFAULT_STATE_PATH;
    let changed_paths = b::commit_own_changed_paths(git, repo_root, commit)?;
    if changed_paths.len() != 1 || !changed_paths.contains(state_rel) {
        return Err(bad(format!(
            "{commit} carries a Workflow-Bundle-Generation-Record trailer but touches {}, not \
             exactly {{{}}}",
            changed_paths_sorted(&changed_paths),
            py_repr_str(state_rel)
        )));
    }
    if let Some(outside) = t::forbidden_state_mutation(git, repo_root, commit, work_item_id)? {
        return Err(bad(format!(
            "{commit} carries a Workflow-Bundle-Generation-Record trailer for {id} but also \
             changed {outside} -- a generation-record commit may only ever touch its own work \
             item's fields (item 267)"
        )));
    }
    let trailers = commit_trailers(git, repo_root, commit)?;
    let trailer_keys: Vec<Value> = trailers.iter().map(|(k, _)| str_value(k)).collect();
    let role = bundle_generation_record_role(&Value::Array(trailer_keys.clone()))?;
    let Some(role) = role else {
        return Err(bad(format!(
            "{commit} carries trailer set {}, not exactly the ordinary \
             {{'Workflow-Bundle-Generation-Record', 'Workflow-Work-Item'}} set or the recovered \
             {{'Workflow-Bundle-Generation-Record', 'Workflow-Work-Item', 'Workflow-Supersedes'}} \
             set; every line of the final paragraph counts, so put \
             Co-Authored-By:/Claude-Session: lines in an earlier paragraph; while this commit is \
             still the unpublished HEAD, rewrite its message, because a later recovery cannot \
             supersede it",
            repr_sorted_fields(&trailer_keys)?
        )));
    };
    let field_diff = t::work_item_field_diff_set(git, repo_root, commit, work_item_id)?;
    let after = read_json_at_commit_or_empty(git, repo_root, commit, state_rel)?;
    let items = t_get_or_empty(&after, "work_items")?;
    let committed_item = t_get_or_empty(&items, work_item_id)?;
    let committed_phase = py_get(&committed_item, "phase")?
        .cloned()
        .unwrap_or(Value::Null);
    let governing = py_get(&committed_item, "governing_workflow_version")?
        .cloned()
        .unwrap_or(Value::Null);
    if role == "ordinary" {
        let allowed = ORDINARY_BUNDLE_GENERATION_RECORD_FIELDS;
        if field_diff.is_empty() || !subset_of(&field_diff, allowed) {
            return Err(bad(format!(
                "{commit}'s own {id} field changes are {}, not a non-empty subset of {} \
                 (ordinary role)",
                repr_sorted_fields(&field_diff)?,
                repr_sorted_strs(allowed)
            )));
        }
        if !has_field(&field_diff, "phase") {
            return Err(bad(format!(
                "{commit}'s own {id} field changes {} do not include 'phase' -- an ordinary \
                 bundle-generation-record commit must always transition phase (OPUS-R101-001)",
                repr_sorted_fields(&field_diff)?
            )));
        }
        let required = bundle_generation_target_phase(&str_value("implementation"), &governing)?;
        if !py_eq(&committed_phase, &str_value(required)) {
            return Err(bad(format!(
                "{commit} sets {id}'s phase to {}, not the required target {} \
                 (governing_workflow_version {})",
                py_repr_value(&committed_phase),
                py_repr_str(required),
                py_repr_value(&governing)
            )));
        }
        return Ok(());
    }
    let allowed = RECOVERED_BUNDLE_GENERATION_RECORD_FIELDS;
    if field_diff.is_empty() || !subset_of(&field_diff, allowed) {
        return Err(bad(format!(
            "{commit}'s own {id} field changes are {}, not a non-empty subset of {} (recovered \
             role) -- reviewed_implementation_head/implementation_revision must never change in \
             a recovered-role commit. Keep this commit's state change to the listed fields and \
             put any other change in its own commit; if the repository was moved back to a \
             release older than the one that wrote this commit, update to that release or later \
             and run the command again",
            repr_sorted_fields(&field_diff)?,
            repr_sorted_strs(allowed)
        )));
    }
    let legal = bundle_generation_recovered_role_legal_committed_phases(&governing);
    if !in_str_set(&committed_phase, legal)? {
        return Err(bad(format!(
            "{commit} sets {id}'s phase to {}, not one of the required target phases {} \
             (governing_workflow_version {})",
            py_repr_value(&committed_phase),
            repr_sorted_strs(legal),
            py_repr_value(&governing)
        )));
    }
    let parent = t::parent_of(git, repo_root, commit)?;
    let before = read_json_at_commit_or_empty(git, repo_root, &parent, state_rel)?;
    let parent_phase = state_phase(&before, work_item_id)?;
    if !in_str_set(
        &parent_phase,
        RECOVERED_BUNDLE_GENERATION_RECORD_LEGAL_SOURCE_PHASES,
    )? {
        return Err(bad(format!(
            "{commit}'s parent {parent} has {id}'s phase as {}, not one of the legal \
             recovered-role source phases {}",
            py_repr_value(&parent_phase),
            repr_sorted_strs(RECOVERED_BUNDLE_GENERATION_RECORD_LEGAL_SOURCE_PHASES)
        )));
    }
    Ok(())
}

/// `_assert_generation_record_terminal_chain_continuity(repo_root, work_item_id,
/// terminal_commit, last_generation_record_commit)` (workflow_state.py:15904): the terminal
/// member of a provenance interval continues the supersession chain.
pub fn assert_generation_record_terminal_chain_continuity(
    git: &dyn GitRunner,
    repo_root: &Path,
    _work_item_id: &str,
    terminal_commit: &str,
    last_generation_record_commit: Option<&str>,
) -> R<()> {
    let bad = |m: String| malformed("MalformedProvenanceSupersessionChainError", m);
    let trailers = commit_trailers(git, repo_root, terminal_commit)?;
    let keys: Vec<Value> = trailers.iter().map(|(k, _)| str_value(k)).collect();
    let role = bundle_generation_record_role(&Value::Array(keys))?;
    if role == Some("ordinary") {
        if let Some(last) = last_generation_record_commit {
            return Err(bad(format!(
                "{terminal_commit} is an ordinary-role terminal \
                 Workflow-Bundle-Generation-Record commit, but {last} already precedes it in the \
                 provenance interval -- only the chain's earliest member may be ordinary-role"
            )));
        }
        return Ok(());
    }
    let supersedes = trailers.get("Workflow-Supersedes");
    if last_generation_record_commit.is_none() || supersedes != last_generation_record_commit {
        return Err(bad(format!(
            "{terminal_commit}'s Workflow-Supersedes trailer names {}, but the immediately \
             preceding generation-record commit in the provenance interval is {}",
            supersedes.map_or("None".to_owned(), py_repr_str),
            last_generation_record_commit.map_or("None".to_owned(), py_repr_str)
        )));
    }
    Ok(())
}

/// The body lines of `git log -1 --format=%B` that start with `prefix`, stripped after it.
fn confirmation_lines(body: &str, prefix: &str) -> Vec<String> {
    splitlines(body, false)
        .into_iter()
        .filter(|l| l.starts_with(prefix))
        .map(|l| py_strip(&l[prefix.len()..]).to_owned())
        .collect()
}

fn revalidate_confirmation(
    recorded: &str,
    work_item_id: &str,
    stage: &str,
    commit: &str,
    class: &str,
) -> R<()> {
    match validate_user_only_confirmation(
        &str_value(recorded),
        &str_value(work_item_id),
        &str_value(stage),
    ) {
        Ok(()) => Ok(()),
        Err(e) if e.class() == "UserConfirmationRejectedError" => Err(malformed(
            class,
            format!(
                "{commit}'s recorded confirmation is invalid: {}",
                e.message()
            ),
        )),
        Err(e) => Err(e.into()),
    }
}

/// `validate_legacy_retirement_commit(repo_root, commit, work_item_id)`
/// (workflow_state.py:19043): a legacy retirement commit touches only the state file, only its
/// own item, moves `LEGACY_READY` to `MILESTONE_COMPLETE` and records one valid confirmation.
pub fn validate_legacy_retirement_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<()> {
    let class = "MalformedLegacyRetirementCommitError";
    let bad = |m: String| malformed(class, m);
    let id = py_repr_str(work_item_id);
    let state_rel = DEFAULT_STATE_PATH;
    let changed_paths = b::commit_own_changed_paths(git, repo_root, commit)?;
    if changed_paths.len() != 1 || !changed_paths.contains(state_rel) {
        return Err(bad(format!(
            "{commit} touches {}, not exactly {{{}}}",
            changed_paths_sorted(&changed_paths),
            py_repr_str(state_rel)
        )));
    }
    if let Some(outside) = t::forbidden_state_mutation(git, repo_root, commit, work_item_id)? {
        return Err(bad(format!(
            "{commit} also changed {outside} -- a retirement commit may only change its own \
             work item's fields"
        )));
    }
    let trailers = commit_trailers(git, repo_root, commit)?;
    for key in [LEGACY_RETIREMENT_TRAILER, "Workflow-Work-Item"] {
        if trailers.get(key) != Some(work_item_id) {
            return Err(bad(format!(
                "{commit}'s {key} trailer is {}, not {id}",
                trailers.get(key).map_or("None".to_owned(), py_repr_str)
            )));
        }
    }
    let field_diff = t::work_item_field_diff_set(git, repo_root, commit, work_item_id)?;
    if !has_field(&field_diff, "phase") || !subset_of(&field_diff, LEGACY_RETIREMENT_FIELDS) {
        return Err(bad(format!(
            "{commit}'s own {id} field changes are {}, not a set containing 'phase' within {}",
            repr_sorted_fields(&field_diff)?,
            repr_sorted_strs(LEGACY_RETIREMENT_FIELDS)
        )));
    }
    let parent = t::parent_of(git, repo_root, commit)?;
    let before = read_json_at_commit_or_empty(git, repo_root, &parent, state_rel)?;
    let after = read_json_at_commit_or_empty(git, repo_root, commit, state_rel)?;
    let before_phase = state_phase(&before, work_item_id)?;
    let after_phase = state_phase(&after, work_item_id)?;
    if !(py_eq(&before_phase, &str_value("LEGACY_READY"))
        && py_eq(&after_phase, &str_value("MILESTONE_COMPLETE")))
    {
        return Err(bad(format!(
            "{commit} moves {id} from {} to {}, not LEGACY_READY to MILESTONE_COMPLETE",
            py_repr_value(&before_phase),
            py_repr_value(&after_phase)
        )));
    }
    let after_items = t_get_or_empty(&after, "work_items")?;
    let after_item = t_get_or_empty(&after_items, work_item_id)?;
    let current = py_get(&after_item, "current_checkpoint_id")?;
    if let Some(v) = current.filter(|v| !v.is_null()) {
        return Err(bad(format!(
            "{commit} leaves {id}'s current_checkpoint_id {}, not None",
            py_repr_value(v)
        )));
    }
    let before_items = t_get_or_empty(&before, "work_items")?;
    let before_item = t_get_or_empty(&before_items, work_item_id)?;
    require_state_revision_step(&str_value(commit), &before_item, &after_item, class)?;
    let body = run_text(
        git,
        &["git", "log", "-1", "--format=%B", commit],
        repo_root,
        GitEnv::Inherit,
    )?;
    let recorded = confirmation_lines(&body, LEGACY_RETIREMENT_CONFIRMATION_PREFIX);
    if recorded.len() != 1 {
        return Err(bad(format!(
            "{commit} records {} {} lines, not exactly one",
            recorded.len(),
            py_repr_str(LEGACY_RETIREMENT_CONFIRMATION_PREFIX)
        )));
    }
    revalidate_confirmation(&recorded[0], work_item_id, "retirement", commit, class)
}

/// `validate_resume_implementation_commit(repo_root, commit, work_item_id)`
/// (workflow_state.py:19195): a `/resume-implementation` commit.
pub fn validate_resume_implementation_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<()> {
    let class = "MalformedResumeImplementationCommitError";
    let bad = |m: String| malformed(class, m);
    let id = py_repr_str(work_item_id);
    let state_rel = DEFAULT_STATE_PATH;
    let changed_paths = b::commit_own_changed_paths(git, repo_root, commit)?;
    if changed_paths.len() != 1 || !changed_paths.contains(state_rel) {
        return Err(bad(format!(
            "{commit} touches {}, not exactly {{{}}}",
            changed_paths_sorted(&changed_paths),
            py_repr_str(state_rel)
        )));
    }
    if let Some(outside) = t::forbidden_state_mutation(git, repo_root, commit, work_item_id)? {
        return Err(bad(format!(
            "{commit} also changed {outside} -- a resume commit may only change its own work \
             item's fields"
        )));
    }
    let trailers = commit_trailers(git, repo_root, commit)?;
    if trailers.get("Workflow-Work-Item") != Some(work_item_id) {
        return Err(bad(format!(
            "{commit}'s Workflow-Work-Item trailer is {}, not {id}",
            trailers
                .get("Workflow-Work-Item")
                .map_or("None".to_owned(), py_repr_str)
        )));
    }
    let field_diff = t::work_item_field_diff_set(git, repo_root, commit, work_item_id)?;
    if !has_field(&field_diff, "phase") || !subset_of(&field_diff, RESUME_IMPLEMENTATION_FIELDS) {
        return Err(bad(format!(
            "{commit}'s own {id} field changes are {}, not a set containing 'phase' within {}",
            repr_sorted_fields(&field_diff)?,
            repr_sorted_strs(RESUME_IMPLEMENTATION_FIELDS)
        )));
    }
    let parent = t::parent_of(git, repo_root, commit)?;
    let before = read_json_at_commit_or_empty(git, repo_root, &parent, state_rel)?;
    let after = read_json_at_commit_or_empty(git, repo_root, commit, state_rel)?;
    let before_items = t_get_or_empty(&before, "work_items")?;
    let before_item = t_get_or_empty(&before_items, work_item_id)?;
    let after_items = t_get_or_empty(&after, "work_items")?;
    let after_item = t_get_or_empty(&after_items, work_item_id)?;
    let before_phase = py_get(&before_item, "phase")?
        .cloned()
        .unwrap_or(Value::Null);
    let after_phase = py_get(&after_item, "phase")?
        .cloned()
        .unwrap_or(Value::Null);
    if !(py_eq(&before_phase, &str_value("AWAITING_FUNCTIONAL_REVIEW"))
        && py_eq(&after_phase, &str_value("IMPLEMENTING")))
    {
        return Err(bad(format!(
            "{commit} moves {id} from {} to {}, not AWAITING_FUNCTIONAL_REVIEW to IMPLEMENTING",
            py_repr_value(&before_phase),
            py_repr_value(&after_phase)
        )));
    }
    let before_approval = py_get(&before_item, "technical_approval")?
        .cloned()
        .unwrap_or(Value::Null);
    let Value::Object(approval) = &before_approval else {
        return Err(bad(format!(
            "{commit}'s parent holds no technical approval record for {id} to mark STALE"
        )));
    };
    let mut stale = approval.clone();
    stale.insert("status".into(), str_value("STALE"));
    let after_approval = py_get(&after_item, "technical_approval")?
        .cloned()
        .unwrap_or(Value::Null);
    if !py_eq(&after_approval, &Value::Object(stale)) {
        return Err(bad(format!(
            "{commit} does not leave {id}'s technical approval as the parent's record with only \
             its status changed to STALE"
        )));
    }
    require_state_revision_step(&str_value(commit), &before_item, &after_item, class)?;
    let body = run_text(
        git,
        &["git", "log", "-1", "--format=%B", commit],
        repo_root,
        GitEnv::Inherit,
    )?;
    let recorded = confirmation_lines(&body, RESUME_CONFIRMATION_PREFIX);
    if recorded.len() != 1 {
        return Err(bad(format!(
            "{commit} records {} {} lines, not exactly one",
            recorded.len(),
            py_repr_str(RESUME_CONFIRMATION_PREFIX)
        )));
    }
    revalidate_confirmation(&recorded[0], work_item_id, "resumption", commit, class)
}

// ---------------------------------------------------------------------------
// The review-entry commit.
// ---------------------------------------------------------------------------

/// `commit_pending_applying_review_feedback_entry(repo_root, work_item_id, *, attribution=())`
/// (workflow_state.py:21070): commits the pending `APPLYING_REVIEW_FEEDBACK` entry alone and
/// returns the new commit, or `None` when there is nothing to commit.
pub fn commit_pending_applying_review_feedback_entry(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    attribution: &[String],
) -> R<Option<String>> {
    let bad = |m: String| malformed("ReviewStageWriteNotCommittableError", m);
    let id = py_repr_str(work_item_id);
    let state_rel = DEFAULT_STATE_PATH;
    let head_state = read_json_at_commit_or_empty(git, repo_root, "HEAD", state_rel)?;
    let working = load_json(&py_join(repo_root, Path::new(state_rel)))?;
    let head_items = t_get_or_empty(&head_state, "work_items")?;
    // a JSON null is Python's `None` (`dict.get` answers it the same way as a missing key)
    let head_item = py_get(&head_items, work_item_id)?
        .filter(|v| !v.is_null())
        .cloned();
    let work_item = match &working {
        Some(w @ Value::Object(_)) => {
            let items = t_get_or_empty(w, "work_items")?;
            py_get(&items, work_item_id)?
                .filter(|v| !v.is_null())
                .cloned()
        }
        _ => None,
    };
    let Some(work_item) = work_item else {
        return Err(bad(format!(
            "{id} has no work item entry in the working-tree {state_rel}"
        )));
    };
    if let Some(h) = &head_item {
        if py_eq(h, &work_item) {
            return Ok(None);
        }
    }
    let Some(head_item) = head_item else {
        return Err(bad(format!(
            "{id} has no entry in HEAD's {state_rel}; nothing to commit alone"
        )));
    };
    let head_phase = py_get(&head_item, "phase")?.cloned().unwrap_or(Value::Null);
    let working_phase = py_get(&work_item, "phase")?.cloned().unwrap_or(Value::Null);
    if py_eq(&head_phase, &str_value("APPLYING_REVIEW_FEEDBACK")) {
        return Ok(None);
    }
    let governing = py_get(&work_item, "governing_workflow_version")?
        .cloned()
        .unwrap_or(Value::Null);
    let legal = bundle_generation_recovered_role_legal_committed_phases(&governing);
    if !py_eq(&working_phase, &str_value("APPLYING_REVIEW_FEEDBACK"))
        || !in_str_set(&head_phase, legal)?
    {
        return Err(bad(format!(
            "the pending write moves {id} from {} (HEAD) to {} (working tree), not into \
             APPLYING_REVIEW_FEEDBACK from one of {}; an APPROVE-shaped review-stage write is \
             never committed on its own -- leave it uncommitted for the approval commit \
             (REVIEW_PROTOCOL.md, commit rule)",
            py_repr_value(&head_phase),
            py_repr_value(&working_phase),
            repr_sorted_strs(legal)
        )));
    }
    // A key present with a null value differs from an absent key.
    let (Value::Object(h), Value::Object(w)) = (&head_item, &work_item) else {
        unreachable!("`.get` above refused anything that is not a dict")
    };
    let mut keys: Vec<&String> = h.keys().collect();
    for k in w.keys() {
        if !h.contains_key(k) {
            keys.push(k);
        }
    }
    let field_diff: Vec<String> = keys
        .into_iter()
        .filter(|k| {
            h.contains_key(*k) != w.contains_key(*k)
                || !py_eq(
                    h.get(*k).unwrap_or(&Value::Null),
                    w.get(*k).unwrap_or(&Value::Null),
                )
        })
        .cloned()
        .collect();
    let mut stray: Vec<String> = field_diff
        .iter()
        .filter(|f| !REVIEW_STAGE_WRITE_COMMIT_FIELDS.contains(&f.as_str()))
        .cloned()
        .collect();
    if !stray.is_empty() {
        stray.sort();
        let pin_remedy = format!(
            "a crash-left technical_review_block_pins entry is committed by staging the state \
             file with workflow_state.stage_scoped_state(repo_root, {id}) (when it returns \
             False, stage exactly {state_rel}), committing it with a Workflow-Work-Item trailer \
             as the final paragraph, then re-running this step; never stage the whole file \
             while another work item holds uncommitted state"
        );
        let not_pure = "the write is not a pure review-stage entry; investigate those fields, \
                        and commit or revert them deliberately, then re-run this step";
        let other: Vec<String> = stray
            .iter()
            .filter(|f| *f != "technical_review_block_pins")
            .cloned()
            .collect();
        let remedy = if !stray.iter().any(|f| f == "technical_review_block_pins") {
            not_pure.to_owned()
        } else if other.is_empty() {
            pin_remedy
        } else {
            format!(
                "{not_pure}; only once {} are resolved, {pin_remedy}",
                py_repr_list(&other)
            )
        };
        return Err(bad(format!(
            "the pending write also changes {} of {id}, outside {}; {remedy}",
            py_repr_list(&stray),
            repr_sorted_strs(REVIEW_STAGE_WRITE_COMMIT_FIELDS)
        )));
    }
    let working = working.expect("a work item was read from it");
    let scope = Scope::WorkItem(work_item_id.to_owned());
    let outside_equal = py_eq(&scoped_state_from(&head_state, &working, &scope)?, &working);
    let expected = if outside_equal {
        let raw = read_bytes(&py_join(repo_root, Path::new(state_rel)))
            .map_err(|f| f.exception(&py_join(repo_root, Path::new(state_rel))))?;
        hash_object(git, repo_root, &raw)?
    } else {
        let scoped = scoped_state_from(&head_state, &working, &scope)?;
        let bytes = crate::state_io::serialize_state(&scoped)?;
        hash_object(git, repo_root, &bytes)?
    };
    let out = run_text(
        git,
        &["git", "diff", "--name-only", "--cached"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let staged = t::nonempty_lines(&out);
    if !staged.is_empty() {
        let own = staged.len() == 1 && staged[0] == state_rel;
        let matches_expected = own && {
            let sha = run_text(
                git,
                &["git", "rev-parse", &format!(":{state_rel}")],
                repo_root,
                GitEnv::Inherit,
            )?;
            py_strip(&sha) == expected
        };
        if !matches_expected {
            let mut shown = staged.clone();
            shown.sort();
            return Err(malformed(
                "DirtyIndexBeforeStagingError",
                format!(
                    "the index holds staged content other than this helper's own staging of \
                     {state_rel}: {} -- unstage it before this commit",
                    py_repr_list(&shown)
                ),
            ));
        }
    } else {
        t::stage_state_for_commit(git, repo_root, &scope)?;
    }
    let mut argv: Vec<String> = vec![
        "git".into(),
        "commit".into(),
        "-q".into(),
        "-m".into(),
        format!("chore(workflow): record entry into APPLYING_REVIEW_FEEDBACK for {work_item_id}"),
    ];
    if !attribution.is_empty() {
        argv.push("-m".into());
        argv.push(attribution.join("\n"));
    }
    argv.push("-m".into());
    argv.push(format!("Workflow-Work-Item: {work_item_id}"));
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_text(git, &refs, repo_root, GitEnv::Inherit)?;
    Ok(Some(t::head_sha(git, repo_root)?))
}

// ---------------------------------------------------------------------------
// The pinned evidence checkout.
// ---------------------------------------------------------------------------

fn integrity(m: String) -> Error {
    malformed("PinnedEvidenceWorktreeIntegrityError", m)
}

/// `repr` of a path segment that may hold non-UTF-8 bytes (`as_posix()` of an `os.walk` name).
fn repr_name(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => py_repr_str(s),
        Err(_) => py_repr_code_points(&t::fsdecode(bytes)),
    }
}

/// One `os.walk` level: `(dirs, files)` in directory order, or `None` when `scandir` fails
/// (`onerror=None`: nothing is yielded for it).
fn walk_level(dir: &Path) -> Option<(Vec<std::ffi::OsString>, Vec<std::ffi::OsString>)> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { return None };
        let is_dir = std::fs::metadata(entry.path())
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if is_dir {
            dirs.push(entry.file_name());
        } else {
            files.push(entry.file_name());
        }
    }
    Some((dirs, files))
}

/// `_verify_pinned_worktree_clean(scratch_dir, commit)` (workflow_state.py:12690): fails closed
/// (`PinnedEvidenceWorktreeIntegrityError`) unless the checkout is byte-identical to `commit`'s
/// tree and detached exactly at it.
pub fn verify_pinned_worktree_clean(
    git: &dyn GitRunner,
    scratch_dir: &Path,
    commit: &str,
) -> R<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let shown = py_path_str(scratch_dir);
    let hooks_dir = py_join(scratch_dir, Path::new(".git/hooks"));
    let hooks = format!("core.hooksPath={}", py_path_str(&hooks_dir));
    let resolved = py_strip(&hardened_run(
        git,
        &["-c", &hooks, "rev-parse", commit],
        scratch_dir,
    )?)
    .to_owned();
    let head = py_strip(&hardened_run(
        git,
        &["-c", &hooks, "rev-parse", "HEAD"],
        scratch_dir,
    )?)
    .to_owned();
    if head != resolved {
        return Err(integrity(format!(
            "pinned evidence checkout at {shown} has HEAD {}, expected {} (commit {})",
            py_repr_str(&head),
            py_repr_str(&resolved),
            py_repr_str(commit)
        )));
    }

    let expected = t::git_ls_tree_blobs(git, scratch_dir, commit)?;
    let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
    let mut stack: Vec<(PathBuf, Vec<u8>)> = vec![(scratch_dir.to_path_buf(), Vec::new())];
    while let Some((dir, rel_dir)) = stack.pop() {
        let Some((mut dirs, files)) = walk_level(&dir) else {
            continue;
        };
        let at_top = rel_dir.is_empty();
        if at_top {
            dirs.retain(|d| d.as_bytes() != b".git");
        } else if dirs.is_empty() && files.is_empty() {
            return Err(integrity(format!(
                "pinned evidence checkout at {shown} has untracked empty directory {} \
                 -- commit {}'s own tree cannot produce one",
                repr_name(&rel_dir),
                py_repr_str(commit)
            )));
        }
        for name in &files {
            let full = dir.join(name);
            let mut rel = rel_dir.clone();
            if !at_top {
                rel.push(b'/');
            }
            rel.extend_from_slice(name.as_bytes());
            seen.insert(rel.clone());
            let rel_text = std::str::from_utf8(&rel).ok();
            let Some((mode, blob)) = rel_text.and_then(|r| expected.get(r)) else {
                return Err(integrity(format!(
                    "pinned evidence checkout at {shown} has untracked path {} not present in \
                     commit {}'s tree",
                    repr_name(&rel),
                    py_repr_str(commit)
                )));
            };
            if py_is_symlink(&full) || !(mode == "100644" || mode == "100755") {
                return Err(integrity(format!(
                    "pinned evidence checkout at {shown} path {} is not a plain regular file at \
                     commit {} (mode {})",
                    repr_name(&rel),
                    py_repr_str(commit),
                    py_repr_str(mode)
                )));
            }
            let meta = std::fs::metadata(&full).map_err(|e| oserror(&e, Some(&full), None))?;
            let st_mode = meta.mode();
            if st_mode & 0o170000 != 0o100000 {
                return Err(integrity(format!(
                    "pinned evidence checkout at {shown} path {} is not a regular file on disk \
                     at commit {} (st_mode {st_mode:#o})",
                    repr_name(&rel),
                    py_repr_str(commit)
                )));
            }
            let actual_mode = if st_mode & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            };
            if actual_mode != mode {
                return Err(integrity(format!(
                    "pinned evidence checkout at {shown} path {} has mode {}, commit {} declares \
                     {}",
                    repr_name(&rel),
                    py_repr_str(actual_mode),
                    py_repr_str(commit),
                    py_repr_str(mode)
                )));
            }
            let data = read_bytes(&full).map_err(|f| f.exception(&full))?;
            let actual_blob = git_blob_sha1(&data);
            if &actual_blob != blob {
                return Err(integrity(format!(
                    "pinned evidence checkout at {shown} path {} does not match commit {}'s own \
                     blob (expected {blob}, found {actual_blob})",
                    repr_name(&rel),
                    py_repr_str(commit)
                )));
            }
        }
        for name in dirs.iter().rev() {
            let child = dir.join(name);
            if !py_is_symlink(&child) {
                let mut rel = rel_dir.clone();
                if !at_top {
                    rel.push(b'/');
                }
                rel.extend_from_slice(name.as_bytes());
                stack.push((child, rel));
            }
        }
    }
    let missing: Vec<String> = expected
        .keys()
        .filter(|p| !seen.contains(p.as_bytes()))
        .cloned()
        .collect();
    if !missing.is_empty() {
        return Err(integrity(format!(
            "pinned evidence checkout at {shown} is missing tracked path(s) from commit {}: {}",
            py_repr_str(commit),
            py_repr_list(&missing)
        )));
    }
    Ok(())
}

/// `_materialize_pinned_worktree_at_commit(repo_root, commit)` (workflow_state.py:12803): a
/// detached, hook-sanitized clone of `repo_root` at `commit` in a new scratch directory, verified
/// byte-identical; a partial scratch directory is removed on failure.
pub fn materialize_pinned_worktree_at_commit(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    commit: &str,
) -> R<PathBuf> {
    let scratch = make_dir(temp, "wfo-ledger-evidence-worktree-")?;
    let attempt = (|| -> R<()> {
        let clone_hooks = make_dir(temp, "wfo-ledger-evidence-clone-hooks-")?;
        let cloned = run_text(
            git,
            &[
                "git",
                "-c",
                &format!("core.hooksPath={}", py_path_str(&clone_hooks)),
                "clone",
                "--quiet",
                "--no-hardlinks",
                "--dissociate",
                "--no-checkout",
                &py_path_str(repo_root),
                &py_path_str(&scratch),
            ],
            repo_root,
            GitEnv::Inherit,
        );
        rmtree_ignore_errors(&clone_hooks);
        cloned?;
        let hooks_dir = py_join(&scratch, Path::new(".git/hooks"));
        rmtree_ignore_errors(&hooks_dir);
        mkdir_parents_exist_ok(&hooks_dir)?;
        let git = &GitFor {
            git,
            root: repo_root,
        };
        hardened_run(
            git,
            &[
                "-c",
                &format!("core.hooksPath={}", py_path_str(&hooks_dir)),
                "checkout",
                "--quiet",
                "--detach",
                commit,
            ],
            &scratch,
        )?;
        verify_pinned_worktree_clean(git, &scratch, commit)
    })();
    if let Err(e) = attempt {
        rmtree_ignore_errors(&scratch);
        return Err(e);
    }
    Ok(scratch)
}

fn make_dir(temp: &dyn TempRoot, prefix: &str) -> R<PathBuf> {
    t::make_driver_dir(temp, prefix)
}

// ---------------------------------------------------------------------------
// The isolated verifier.
// ---------------------------------------------------------------------------

/// `_execute_verifier_isolated(repo_root, commit, census, conformance_name, *, extra_env=None)`
/// (workflow_state.py:13353): materializes the census, runs the named conformance function in
/// an isolated interpreter, and always removes the scratch directory.
#[allow(clippy::too_many_arguments)]
pub fn execute_verifier_isolated(
    git: &dyn GitRunner,
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    commit: &str,
    census: &Value,
    conformance_name: &str,
    extra_env: &[(String, String)],
) -> R<Value> {
    let scratch = make_dir(temp, "wfo-verifier-scratch-")?;
    let run = (|| -> R<Value> {
        let entries = py_iter(census)?;
        t::materialize_census(git, &scratch, repo_root, &entries)?;
        let entry_module = Path::new(VERIFIER_ENTRY)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let names = census_module_names(census)?;
        let driver_src = build_verifier_driver(
            &py_path_str(&scratch),
            &str_value(&entry_module),
            &str_value(conformance_name),
            &py_path_str(repo_root),
            &str_value(commit),
            &Value::Array(names.iter().map(|n| str_value(n)).collect()),
        );
        t::run_verifier_driver(python, temp, &scratch, &driver_src, extra_env)
    })();
    rmtree_ignore_errors(&scratch);
    run
}

/// `replay_completion_obligation(repo_root, obligation_id, recorded)`
/// (workflow_state.py:13373): re-executes the recorded census and reproduces the recorded
/// verdict; `UNKNOWN_OBLIGATION` and `REPLAY_UNRESOLVABLE` are returned, never raised.
pub fn replay_completion_obligation(
    git: &dyn GitRunner,
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    obligation_id: &Value,
    recorded: &Value,
) -> R<Value> {
    let conformance_name = match obligation_id {
        Value::String(id) => conformance_of(id),
        other => {
            py_key(other, Hashing::DictKey)?;
            None
        }
    };
    let Some(conformance_name) = conformance_name else {
        let mut m = Map::new();
        m.insert("status".into(), str_value("UNKNOWN_OBLIGATION"));
        return Ok(Value::Object(m));
    };
    let census = py_subscript(recorded, "verifier_census")?;
    let scratch = make_dir(temp, "wfo-verifier-replay-")?;
    let run = (|| -> R<Value> {
        let unresolvable = |detail: String| {
            let mut m = Map::new();
            m.insert("status".into(), str_value("REPLAY_UNRESOLVABLE"));
            m.insert("detail".into(), Value::String(detail));
            Value::Object(m)
        };
        let entries = py_iter(census)?;
        match t::materialize_census(git, &scratch, repo_root, &entries) {
            Ok(()) => {}
            Err(e) if e.is_called_process() => return Ok(unresolvable(e.message())),
            Err(e) => return Err(e),
        }
        let entry_module = Path::new(VERIFIER_ENTRY)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let names = census_module_names(census)?;
        let source_commit = py_subscript(recorded, "source_commit")?;
        let driver_src = build_verifier_driver(
            &py_path_str(&scratch),
            &str_value(&entry_module),
            &str_value(conformance_name),
            &py_path_str(repo_root),
            source_commit,
            &Value::Array(names.iter().map(|n| str_value(n)).collect()),
        );
        match t::run_verifier_driver(python, temp, &scratch, &driver_src, &[]) {
            Ok(v) => Ok(v),
            Err(Error::Workflow(e)) if e.class() == "VerifierExecutionError" => {
                Ok(unresolvable(e.message().to_owned()))
            }
            Err(e) => Err(e),
        }
    })();
    rmtree_ignore_errors(&scratch);
    run
}

/// `COMPLETION_OBLIGATION_CONFORMANCE.get(obligation_id)`.
pub(crate) fn conformance_of(id: &str) -> Option<&'static str> {
    use crate::pyconst::Lit;
    let Lit::Map(entries) = COMPLETION_OBLIGATION_CONFORMANCE else {
        return None;
    };
    entries.iter().find_map(|(k, v)| match (k, v) {
        (Lit::Str(k), Lit::Str(v)) if *k == id => Some(*v),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// The import-follower of the static closure.
// ---------------------------------------------------------------------------

/// `_follow_import_name(repo_root, commit, source_root, dotted_name, pending, seen)`
/// (workflow_state.py:13168): resolves the top-level component of an imported name against
/// `source_root` at `commit` and queues the module, or the package and its tracked subtree. A
/// name that resolves nowhere is a standard-library or third-party import and queues nothing.
pub fn follow_import_name(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    source_root: &Value,
    dotted_name: &str,
    pending: &mut Vec<String>,
    seen: &BTreeSet<String>,
) -> R<()> {
    let top = dotted_name.split('.').next().unwrap_or("");
    let candidates = module_candidate_paths(source_root, &str_value(top))?;
    for candidate in candidates {
        if !crate::git_state::blob_exists_at_commit(git, repo_root, commit, &candidate)? {
            continue;
        }
        if let Some(package_dir) = candidate.strip_suffix("/__init__.py") {
            if !seen.contains(&candidate) {
                pending.push(candidate.clone());
            }
            for sub in b::package_tracked_subtree(git, repo_root, commit, package_dir)? {
                if !seen.contains(&sub) && sub != candidate {
                    pending.push(sub);
                }
            }
        } else if !seen.contains(&candidate) {
            pending.push(candidate);
        }
        return Ok(());
    }
    Ok(())
}

/// The bytes `_hardened_run_bytes` would read, kept for the parity shim's census helper.
pub fn blob_bytes(git: &dyn GitRunner, repo_root: &Path, blob: &str) -> R<Vec<u8>> {
    Ok(hardened_run_bytes(
        git,
        &["cat-file", "blob", blob],
        repo_root,
    )?)
}

/// A `repo_root` argument given as a bare `str` or `Path` (`Path(repo_root)`).
pub fn path_of(value: &Value) -> R<PathBuf> {
    match value {
        Value::String(s) => Ok(PathBuf::from(s)),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "argument should be a str or an os.PathLike object where __fspath__ returns a \
                 str, not '{}'",
                py_type_name(other)
            ),
        )),
    }
}

/// Truthiness used by the callers that test a decoded value (`if not x`).
pub fn truthy(v: &Value) -> bool {
    py_truthy(v)
}

/// The `repr` of a `serde_json` string list, for the shim's error texts.
pub fn repr_list_value(items: &[Value]) -> String {
    py_repr_value(&Value::Array(items.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_write_pattern_alternatives() {
        assert!(direct_write_violation("call _publish_state_file(x)"));
        assert!(direct_write_violation("open(a, WORKFLOW_STATE.json, 'w')"));
        assert!(direct_write_violation(
            "open(\"WORKFLOW_STATE.json\", \"w\")"
        ));
        assert!(!direct_write_violation("open(WORKFLOW_STATE.json) 'w'"));
        assert!(!direct_write_violation("open(WORKFLOW_STATE.json 'x')"));
        assert!(direct_write_violation("echo x > docs/WORKFLOW_STATE.json"));
        assert!(direct_write_violation("echo x >>WORKFLOW_STATE.json"));
        assert!(direct_write_violation("x >   \t../WORKFLOW_STATE.json"));
        assert!(!direct_write_violation("x > out WORKFLOW_STATE.json"));
        assert!(direct_write_violation(
            "sed  -i 's/a/b/' WORKFLOW_STATE.json"
        ));
        assert!(!direct_write_violation("sed -i x\nWORKFLOW_STATE.json"));
        assert!(!direct_write_violation("sed-i WORKFLOW_STATE.json"));
        assert!(!direct_write_violation("nothing here"));
    }

    #[test]
    fn non_writer_pattern_adds_the_publisher_call() {
        assert!(non_writer_violation("state_transaction("));
        assert!(non_writer_violation("state_transaction \t\n("));
        assert!(!non_writer_violation("state_transaction"));
        assert!(!non_writer_violation("a state_transaction x("));
        assert!(non_writer_violation("_publish_state_file"));
    }

    #[test]
    fn evidence_keeps_the_first_key_object() {
        let mut out = Vec::new();
        let doc: Value = serde_json::json!({"entries": [
            {"item": 1, "evidence": "a"}, {"item": true, "evidence": "b"}, "skip",
            {"item": 2, "evidence": ""}, {"item": "3", "evidence": "c"}]});
        collect_evidence(&mut out, &doc, false).unwrap();
        assert_eq!(out, vec![(Value::from(1), "b".to_owned())]);
        let companion: Value = serde_json::json!({"entries": [{"item": 1, "evidence": "z"}, {"item": 4, "evidence": "d"}]});
        collect_evidence(&mut out, &companion, true).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].1, "b");
    }
}
