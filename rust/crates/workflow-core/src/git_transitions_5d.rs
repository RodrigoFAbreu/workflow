//! The generation-record and functional-checklist lookups, the claim and guard transitions, the
//! amendment-witness writers and the registry writer of `workflow_state.py` that reach git or
//! the claims directory (port step 5d: 23 functions). Each function names its Python original
//! and line (Workflow 2.29.18). Every git call goes through the 4a seam ([`crate::git`]), the
//! files through the 3d primitives ([`crate::claims_io`], [`crate::state_io`]), the history
//! lookups and claim readers of 5a, 5b and 5c are called and never re-implemented, and the
//! 3c helpers (`bundle_generation_record_role`, `claim_reference`, the authorization literals,
//! `_validate_witness`, the registry validators) are in `crate::pure_state`.
//!
//! Randomness and temp names come from the seams: `acquire_guard` draws the lease id from the
//! [`IdSource`] (`secrets.token_hex(16)`), the witness writer stages through the [`TempRoot`].
//!
//! Locks are closures (`with guard_mutation_lock(...): body()`), and `owner_mutation` is one
//! too: acquire, assert, run the body, release on every exit, an error of the release replacing
//! the body's own (a `finally` clause).
//!
//! Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5d".

use std::path::Path;

use serde_json::{Map, Value};

use crate::claims_io::{
    assert_not_symlink, describe_unreadable_record, guard_observation_id,
    local_identity_observation, observation_id, read_claim_bytes, unreadable_observation_id,
};
use crate::constants::{
    ABSENT_OBSERVATION, DEFAULT_STATE_PATH, GUARD_STEP_CLASSES, ORDINARY,
    PLAN_APPROVAL_OUTCOME_AMBIGUOUS, PLAN_APPROVAL_OUTCOME_COMMITTED,
    PLAN_APPROVAL_OUTCOME_NOT_COMMITTED, REPLACEABLE_UNREADABLE_KINDS, WORKTREE_IDENTITY_PATH,
};
use crate::errors::WorkflowError;
use crate::fingerprint::{classify_path_implementation_stage, unclassified_path_message};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_state::checkpoint_entry_at;
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5b::PathClasses;
use crate::git_transitions_5c as h;
use crate::git_transitions_5c_claims as c;
use crate::ids::IdSource;
use crate::pure_state::amendment::{none_witness, witness_without_previous};
use crate::pure_state::bundle_generation::bundle_generation_record_role;
use crate::pure_state::literals::{
    claim_reference, guard_clearance_authorization_literal, guard_release_authorization_literal,
};
use crate::pure_state::registry::{
    validate_registry_mapping_coverage, validate_registry_topological_order,
};
use crate::pure_state::views::validate_witness;
use crate::pyfmt::dumps::{dumps_indent2, dumps_indent2_sorted};
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_subscript, Hashing, PyDict, PySet};
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, path_text, py_exists, py_join, py_parent, read_text, unlink_missing_ok,
    write_text, ReadTextFail,
};
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_str, py_repr_value, py_split_ws, py_str_value, py_truthy,
};
use crate::state_io::{
    drop_guard_lock, fsync_dir, make_temp, note_primitive_released, replace, write_flush_fsync,
};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn unavailable(msg: String) -> Error {
    Error::workflow("CheckpointOwnershipUnavailableError", msg)
}

fn mismatch(msg: String) -> Error {
    Error::workflow("CheckpointOwnershipStateMismatchError", msg)
}

fn other_worktree(msg: String) -> Error {
    Error::workflow("CheckpointOwnedByOtherWorktreeError", msg)
}

fn takeover_refused(msg: String) -> Error {
    Error::workflow("CheckpointClaimTakeoverRefusedError", msg)
}

fn str_value(s: &str) -> Value {
    Value::String(s.to_owned())
}

/// `x.get(key)` as a value: a missing key is `None`; a non-dict is the `AttributeError`.
fn get_or_null(x: &Value, key: &str) -> R<Value> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

/// `repr(x.get(key))`.
fn repr_of_get(x: &Value, key: &str) -> R<String> {
    Ok(py_repr_value(&get_or_null(x, key)?))
}

/// `trailers.get("Workflow-Work-Item") == work_item_id` for an id of any JSON type: an absent
/// trailer is `None`, which equals only a `None` id; a trailer value is a `str`.
fn id_matches(trailer: Option<&str>, work_item_id: &Value) -> bool {
    match work_item_id {
        Value::String(s) => trailer == Some(s),
        Value::Null => trailer.is_none(),
        _ => false,
    }
}

/// `f"{work_item_id}/{implementation_revision}"`.
fn pair_text(work_item_id: &Value, implementation_revision: &Value) -> String {
    format!(
        "{}/{}",
        py_str_value(work_item_id),
        py_str_value(implementation_revision)
    )
}

// ---------------------------------------------------------------------------
// The generation-record and functional-checklist lookups.
// ---------------------------------------------------------------------------

/// `discover_current_bundle_generation_record_commit(repo_root, work_item_id, base_commit, head,
/// implementation_revision)` (workflow_state.py:15493): the generation-record commit of the
/// work item's current `implementation_revision`, `None` when none is reachable.
pub fn discover_current_bundle_generation_record_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
    implementation_revision: &Value,
) -> R<Option<String>> {
    let matches = h::discover_bundle_generation_record_commits(
        git,
        repo_root,
        work_item_id,
        base_commit,
        head,
    )?;
    let key = pair_text(work_item_id, implementation_revision);
    Ok(matches.into_iter().find(|(k, _)| *k == key).map(|(_, v)| v))
}

/// `_classify_generation_record_interval(repo_root, work_item_id, implementation_revision,
/// chronological_commits, impl_classification)` (workflow_state.py:15814): D-Commit-Provenance
/// condition 3 by role over `chronological_commits` (oldest first). Returns the last
/// generation-record commit found in the walk.
pub fn classify_generation_record_interval(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    implementation_revision: &Value,
    chronological_commits: &[String],
    classes: &PathClasses<'_>,
) -> R<Option<String>> {
    let bad = |class: &str, m: String| Error::workflow(class, m);
    let pair_value = pair_text(work_item_id, implementation_revision);
    let mut last: Option<String> = None;
    for commit in chronological_commits {
        let out = run_text(
            git,
            &["git", "rev-parse", &format!("{commit}^@")],
            repo_root,
            GitEnv::Inherit,
        )?;
        let parents = py_split_ws(&out);
        if parents.len() != 1 {
            return Err(bad(
                "NonFirstParentProvenanceIntervalError",
                format!(
                    "{commit} in the provenance interval is a merge commit ({} parents) -- the \
                     interval must be a plain first-parent chain",
                    parents.len()
                ),
            ));
        }
        let trailers = crate::trailers::commit_trailers(git, repo_root, commit)?;
        if id_matches(trailers.get("Workflow-Work-Item"), work_item_id)
            && trailers.get("Workflow-Bundle-Generation-Record") == Some(pair_value.as_str())
        {
            let Value::String(id) = work_item_id else {
                return Err(Error::builtin(
                    "TypeError",
                    "a generation-record trailer matched a work item id that is not a str \
                     (outside the parity domain, D-007: a state key is always a str)",
                ));
            };
            h::validate_bundle_generation_record_commit(git, repo_root, commit, id)?;
            let keys: Vec<Value> = trailers.iter().map(|(k, _)| str_value(k)).collect();
            let role = bundle_generation_record_role(&Value::Array(keys))?;
            if role == Some("ordinary") {
                if let Some(prior) = &last {
                    return Err(bad(
                        "MalformedProvenanceSupersessionChainError",
                        format!(
                            "{commit} is an ordinary-role Workflow-Bundle-Generation-Record \
                             commit for {}, but {prior} already precedes it in this provenance \
                             interval -- only the chain's earliest member may be ordinary-role",
                            py_repr_str(&pair_value)
                        ),
                    ));
                }
            } else {
                let supersedes = trailers.get("Workflow-Supersedes");
                if last.is_none() || supersedes != last.as_deref() {
                    return Err(bad(
                        "MalformedProvenanceSupersessionChainError",
                        format!(
                            "{commit}'s Workflow-Supersedes trailer names {}, but the \
                             immediately preceding generation-record commit in this provenance \
                             interval is {}",
                            supersedes.map_or("None".to_owned(), py_repr_str),
                            last.as_deref().map_or("None".to_owned(), py_repr_str)
                        ),
                    ));
                }
            }
            last = Some(commit.clone());
            continue;
        }
        for path in b::commit_own_changed_paths(git, repo_root, commit)? {
            let classification = match classify_path_implementation_stage(
                &path,
                classes.protected_paths,
                classes.protected_prefixes,
                classes.excluded_paths,
                classes.excluded_prefixes,
            ) {
                Ok(c) => c,
                Err(e) if e.class() == "UnclassifiedPathError" => {
                    let id = match work_item_id {
                        Value::Null => None,
                        other => Some(py_str_value(other)),
                    };
                    return Err(bad(
                        "ProtectedPathInProvenanceIntervalError",
                        format!(
                            "{commit} in the provenance interval touches {}, classified \
                             'unclassified', not excluded: {}",
                            py_repr_str(&path),
                            unclassified_path_message(
                                &path,
                                id.as_deref(),
                                "implementation",
                                true,
                                None
                            )
                        ),
                    ));
                }
                Err(e) => return Err(e.into()),
            };
            if classification != "excluded" {
                return Err(bad(
                    "ProtectedPathInProvenanceIntervalError",
                    format!(
                        "{commit} in the provenance interval touches {}, classified {}, not \
                         excluded",
                        py_repr_str(&path),
                        py_repr_str(classification)
                    ),
                ));
            }
        }
    }
    Ok(last)
}

/// `_other_revision_found_suffix(repo_root, work_item_id, base_commit, head,
/// implementation_revision)` (workflow_state.py:15936): names the generation-record trailer
/// values found for another revision.
pub fn other_revision_found_suffix(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
    implementation_revision: &Value,
) -> R<String> {
    let current = pair_text(work_item_id, implementation_revision);
    let mut other: Vec<String> = h::discover_bundle_generation_record_commits(
        git,
        repo_root,
        work_item_id,
        base_commit,
        head,
    )?
    .into_iter()
    .map(|(v, _)| v)
    .filter(|v| *v != current)
    .collect();
    other.sort();
    if other.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(" (found instead: {})", other.join(", ")))
}

/// `discover_current_functional_checklist_evidence(repo_root, work_item_id, base_commit, head,
/// implementation_revision)` (workflow_state.py:16354): the round's current evidence,
/// `(commit_sha, blob)`, the entry nearest `head` on its first-parent chain; `None` when the
/// round has none.
pub fn discover_current_functional_checklist_evidence(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    base_commit: &str,
    head: &str,
    implementation_revision: &Value,
) -> R<Option<(String, String)>> {
    let matches =
        h::discover_functional_checklist_commits(git, repo_root, work_item_id, base_commit, head)?;
    let prefix = format!("{}/", pair_text(work_item_id, implementation_revision));
    // `{commit: value[len(prefix):]}`: a later value of one commit replaces an earlier one.
    let mut commit_to_blob: Vec<(String, String)> = Vec::new();
    for (value, commit) in &matches {
        let Some(blob) = value.strip_prefix(&prefix) else {
            continue;
        };
        match commit_to_blob.iter_mut().find(|(c, _)| c == commit) {
            Some(slot) => slot.1 = blob.to_owned(),
            None => commit_to_blob.push((commit.clone(), blob.to_owned())),
        }
    }
    if commit_to_blob.is_empty() {
        return Ok(None);
    }
    for commit in t::first_parent_commits_ordered(git, repo_root, head)? {
        if let Some((_, blob)) = commit_to_blob.iter().find(|(c, _)| *c == commit) {
            return Ok(Some((commit, blob.clone())));
        }
    }
    let mut commits: Vec<String> = commit_to_blob.iter().map(|(c, _)| c.clone()).collect();
    commits.sort();
    Err(Error::workflow(
        "NonFirstParentFunctionalChecklistEvidenceError",
        format!(
            "{} evidence commit(s) found for {} in {base_commit}..{head}, but none is on \
             {head}'s first-parent chain: {} -- re-commit the checklist evidence directly on \
             the first-parent line",
            commit_to_blob.len(),
            prefix.trim_end_matches('/'),
            py_repr_list(&commits)
        ),
    ))
}

/// `classify_plan_approval_outcome(repo_root, journal)` (workflow_state.py:3430): whether the
/// transaction `journal` describes landed, from durable git state alone: `COMMITTED`,
/// `NOT_COMMITTED` or `AMBIGUOUS`.
pub fn classify_plan_approval_outcome(
    git: &dyn GitRunner,
    repo_root: &Path,
    journal: &Value,
) -> R<&'static str> {
    let work_item_id = py_subscript(journal, "work_item_id")?;
    let review_content_id = py_subscript(journal, "expected_review_content_id")?;
    let base_commit = py_str_value(py_subscript(journal, "base_commit")?);
    let commit = match h::discover_plan_approval_commit(
        git,
        repo_root,
        work_item_id,
        review_content_id,
        &base_commit,
        "HEAD",
    ) {
        Ok(commit) => commit,
        Err(e) if e.class_name() == "AmbiguousApprovalTrailerError" => {
            return Ok(PLAN_APPROVAL_OUTCOME_AMBIGUOUS)
        }
        Err(e) => return Err(e),
    };
    let live_head = crate::pyfmt::py_strip(&run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?)
    .to_owned();
    let Some(commit) = commit else {
        let pre = py_subscript(journal, "pre_procedure_head")?;
        return Ok(if py_eq(&Value::String(live_head), pre) {
            PLAN_APPROVAL_OUTCOME_NOT_COMMITTED
        } else {
            PLAN_APPROVAL_OUTCOME_AMBIGUOUS
        });
    };
    let first_parent = t::parent_of(git, repo_root, &commit)?;
    let pre = py_subscript(journal, "pre_procedure_head")?;
    Ok(if py_eq(&Value::String(first_parent), pre) {
        PLAN_APPROVAL_OUTCOME_COMMITTED
    } else {
        PLAN_APPROVAL_OUTCOME_AMBIGUOUS
    })
}

// ---------------------------------------------------------------------------
// Claims: refusal on a contended publication, the start classification, the release.
// ---------------------------------------------------------------------------

/// `_claim_or_refuse(repo_root, work_item_id, record)` (workflow_state.py:6255): publishes
/// `record` exclusively; on a contended name returns the claim already there when it is this
/// worktree's own for the same checkpoint, refuses otherwise.
pub fn claim_or_refuse(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    record: &Value,
) -> R<Value> {
    let path = b::claim_path(git, repo_root, work_item_id)?;
    match crate::claims_io::publish_claim_exclusive(&path, record, None, temp) {
        Ok(()) => return Ok(record.clone()),
        Err(e) if e.class() == "FileExistsError" => {}
        Err(e) => return Err(e.into()),
    }
    let existing = c::resolve_claim(git, repo_root, work_item_id)?;
    let worktree_root = py_subscript(record, "worktree_root")?;
    if let Some(existing) = &existing {
        if !b::claim_is_this_worktree(git, repo_root, existing)? {
            return Err(other_worktree(format!(
                "{} checkpoint {} is already claimed by worktree {} (this worktree is {}) -- \
                 resume it there, or take the claim over explicitly",
                py_repr_str(work_item_id),
                repr_of_get(existing, "checkpoint_id")?,
                repr_of_get(existing, "worktree_root")?,
                py_repr_value(worktree_root)
            )));
        }
        let wanted = py_subscript(record, "checkpoint_id")?;
        if !py_eq(&get_or_null(existing, "checkpoint_id")?, wanted) {
            return Err(mismatch(format!(
                "this worktree already claims {} checkpoint {}; refusing to silently repoint \
                 it at {}",
                py_repr_str(work_item_id),
                repr_of_get(existing, "checkpoint_id")?,
                py_repr_value(wanted)
            )));
        }
    }
    Ok(existing.unwrap_or_else(|| record.clone()))
}

/// What `_classify_checkpoint_start` answers: `(kind, working_entry, baseline, claim)`.
pub type CheckpointStart = (&'static str, Option<Value>, Option<Value>, Value);

fn not_in_progress_locally(msg: String) -> Error {
    Error::workflow("CheckpointNotInProgressLocallyError", msg)
}

/// `(state.get("work_items") or {}).get(work_item_id)` for an id of any JSON type: a dict has only
/// `str` keys, so any other hashable id finds nothing and an unhashable one is a `TypeError`.
fn work_item_of(state: &Value, work_item_id: &Value) -> R<Option<Value>> {
    let empty = Value::Object(Map::new());
    let items = match py_get(state, "work_items")? {
        Some(v) if py_truthy(v) => v,
        _ => &empty,
    };
    match work_item_id {
        Value::String(s) => Ok(py_get(items, s)?.cloned()),
        other => {
            py_get(items, "")?;
            py_key(other, Hashing::DictKey)?;
            Ok(None)
        }
    }
}

/// `_load_json(repo_root / DEFAULT_STATE_PATH) or {}`.
fn load_state_or_empty(repo_root: &Path) -> R<Value> {
    let loaded = load_json(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))?;
    Ok(match loaded {
        Some(v) if py_truthy(&v) => v,
        _ => Value::Object(Map::new()),
    })
}

/// `item.get("checkpoints") if isinstance(item, dict) else None`.
fn checkpoints_of(item: Option<&Value>) -> R<Option<Value>> {
    match item {
        Some(i @ Value::Object(_)) => Ok(py_get(i, "checkpoints")?.cloned()),
        _ => Ok(None),
    }
}

/// `entries.get(checkpoint_id)` kept only when it is a dict.
fn working_entry(entries: &Value, checkpoint_id: &str) -> R<Option<Value>> {
    Ok(py_get(entries, checkpoint_id)?
        .filter(|v| v.is_object())
        .cloned())
}

/// `_classify_checkpoint_start(repo_root, work_item_id, checkpoint_id, state=None)`
/// (workflow_state.py:6404): what `release_checkpoint_start` would release, from fresh reads.
/// Refuses, writing nothing, every case that is not a working `IN_PROGRESS` entry or a working
/// entry equal to the committed baseline. `state` is the already loaded state, as
/// `observe_checkpoint_start_release` passes it.
pub fn classify_checkpoint_start(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    checkpoint_id: &str,
    state: Option<&Value>,
) -> R<CheckpointStart> {
    let loaded;
    let state = match state {
        Some(s) => s,
        None => {
            loaded = load_state_or_empty(repo_root)?;
            &loaded
        }
    };
    let state_rel = DEFAULT_STATE_PATH;
    let item = work_item_of(state, work_item_id)?;
    let Some(item @ Value::Object(_)) = &item else {
        return Err(not_in_progress_locally(format!(
            "{} has no entry in this worktree's {state_rel} -- there is no checkpoint start to \
             release",
            py_repr_value(work_item_id)
        )));
    };
    // A found entry means the id is a `str` (a decoded dict has only `str` keys).
    let work_item_id = work_item_id.as_str().expect("a work item found by its key");
    let entries = py_get(item, "checkpoints")?.cloned();
    let working = match &entries {
        Some(e @ Value::Object(_)) => working_entry(e, checkpoint_id)?,
        _ => None,
    };
    let status = match &working {
        Some(w) => get_or_null(w, "status")?,
        None => Value::Null,
    };
    let claim = c::resolve_claim(git, repo_root, work_item_id)?;
    let Some(claim) = claim else {
        if status.as_str() == Some("IN_PROGRESS") {
            return Err(mismatch(format!(
                "{} checkpoint {} is IN_PROGRESS here but nothing claims it, so nothing fences \
                 it -- step 1c adopts it only when current_checkpoint_id names it; with that \
                 pointer absent or naming another checkpoint it is not adopted, and the entry \
                 is not releasable until state and claim agree; refusing to release",
                py_repr_str(work_item_id),
                py_repr_str(checkpoint_id)
            )));
        }
        return Err(not_in_progress_locally(format!(
            "{} holds no claim and {} is not IN_PROGRESS here -- there is nothing to release",
            py_repr_str(work_item_id),
            py_repr_str(checkpoint_id)
        )));
    };
    if !b::claim_is_this_worktree(git, repo_root, &claim)? {
        return Err(other_worktree(format!(
            "{}'s claim is held by worktree {}; a start is released only from the worktree that \
             holds it -- to take another worktree's claim use the explicit takeover, never this \
             function",
            py_repr_str(work_item_id),
            repr_of_get(&claim, "worktree_root")?
        )));
    }
    if !py_eq(
        &get_or_null(&claim, "checkpoint_id")?,
        &str_value(checkpoint_id),
    ) {
        return Err(mismatch(format!(
            "{}'s claim is for checkpoint {}, not {} -- refusing to release",
            py_repr_str(work_item_id),
            repr_of_get(&claim, "checkpoint_id")?,
            py_repr_str(checkpoint_id)
        )));
    }
    let baseline = checkpoint_entry_at(git, repo_root, "HEAD", work_item_id, checkpoint_id, true)?;
    if let Some(base) = &baseline {
        if !py_eq(
            &get_or_null(base, "status")?,
            &str_value("NEEDS_REVALIDATION"),
        ) {
            return Err(mismatch(format!(
                "the state committed at HEAD records {} checkpoint {} as {}: it is committed \
                 past a start, so there is no uncommitted start to release. If it is COMPLETE, \
                 step 1c releases this worktree's claim",
                py_repr_str(work_item_id),
                py_repr_str(checkpoint_id),
                repr_of_get(base, "status")?
            )));
        }
    }
    if status.as_str() == Some("IN_PROGRESS") {
        return Ok(("entry", working, baseline, claim));
    }
    let as_value = |v: &Option<Value>| v.clone().unwrap_or(Value::Null);
    if py_eq(&as_value(&working), &as_value(&baseline)) {
        return Ok(("baseline", working, baseline, claim));
    }
    Err(not_in_progress_locally(format!(
        "{} checkpoint {} is {} in this worktree, not IN_PROGRESS -- there is no start to \
         release. If a completion is committed, step 1c releases the claim; if it is an \
         uncommitted one (an owner died in 1f-commit after persisting it and before \
         committing), resume step 1f in the owner's worktree",
        py_repr_str(work_item_id),
        py_repr_str(checkpoint_id),
        py_repr_value(&status)
    )))
}

/// `observe_checkpoint_start_release(repo_root, work_item_id, checkpoint_id)`
/// (workflow_state.py:6612): what `/release-checkpoint-start` shows before it asks for
/// anything. Read-only. Answers `kind` (`entry`, `baseline`, or the terminal `released`), the
/// observed `claim` (`None` for `released`) with its `claim_ref`, the `guard` body and whether
/// its holder is `running`.
pub fn observe_checkpoint_start_release(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    checkpoint_id: &str,
) -> R<Value> {
    let state = load_state_or_empty(repo_root)?;
    let item = work_item_of(&state, work_item_id)?;
    let entries = checkpoints_of(item.as_ref())?;
    if let (Some(entries @ Value::Object(_)), Some(work_item_id)) =
        (&entries, work_item_id.as_str())
    {
        if c::resolve_claim(git, repo_root, work_item_id)?.is_none() {
            let working = working_entry(entries, checkpoint_id)?;
            let working_status = match &working {
                Some(w) => get_or_null(w, "status")?,
                None => Value::Null,
            };
            if working.is_none() || working_status.as_str() != Some("IN_PROGRESS") {
                let baseline =
                    checkpoint_entry_at(git, repo_root, "HEAD", work_item_id, checkpoint_id, true)?;
                let as_value = |v: &Option<Value>| v.clone().unwrap_or(Value::Null);
                let baseline_ok = match &baseline {
                    None => true,
                    Some(base) => py_eq(
                        &get_or_null(base, "status")?,
                        &str_value("NEEDS_REVALIDATION"),
                    ),
                };
                if py_eq(&as_value(&working), &as_value(&baseline)) && baseline_ok {
                    let guard = read_guard_value(git, repo_root, work_item_id)?;
                    let running = guard_holder_is_running(git, repo_root, work_item_id)?;
                    return Ok(object(vec![
                        ("kind", str_value("released")),
                        ("claim", Value::Null),
                        ("claim_ref", Value::Null),
                        ("guard", guard),
                        ("running", Value::Bool(running)),
                    ]));
                }
            }
        }
    }
    let (kind, _, _, claim) =
        classify_checkpoint_start(git, repo_root, work_item_id, checkpoint_id, Some(&state))?;
    let claim_ref = claim_reference(&claim)?;
    let work_item_id = work_item_id
        .as_str()
        .expect("a classified work item has a str id");
    let guard = read_guard_value(git, repo_root, work_item_id)?;
    let running = guard_holder_is_running(git, repo_root, work_item_id)?;
    Ok(object(vec![
        ("kind", str_value(kind)),
        ("claim", claim),
        ("claim_ref", Value::String(claim_ref)),
        ("guard", guard),
        ("running", Value::Bool(running)),
    ]))
}

fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn read_guard_value(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<Value> {
    Ok(b::read_guard(git, repo_root, work_item_id)?.unwrap_or(Value::Null))
}

/// `_current_owner_token(repo_root, work_item_id)` (workflow_state.py:6787): `(current
/// owner_token, epoch_is_decidable)`. A `None` token with `True` means there is genuinely no
/// claim; an undecidable claim answers `(None, False)`.
pub fn current_owner_token(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<(Value, bool)> {
    match c::resolve_claim(git, repo_root, work_item_id) {
        Ok(Some(claim)) => Ok((get_or_null(&claim, "owner_token")?, true)),
        Ok(None) => Ok((Value::Null, true)),
        Err(e) if e.class_name() == "CheckpointOwnershipUnavailableError" => {
            Ok((Value::Null, false))
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// The guard: acquisition, release, the recovery and the window.
// ---------------------------------------------------------------------------

/// The arguments of `acquire_guard` after the work item: who holds the guard, for which
/// checkpoint and step, and the role.
#[derive(Debug, Clone, Copy)]
pub struct GuardRequest<'a> {
    pub holder_owner_token: Option<&'a str>,
    pub checkpoint_id: Option<&'a str>,
    pub step: &'a str,
    pub step_class: &'a str,
    pub now: &'a str,
    pub role: &'a str,
    pub authorized_lease_id: Option<&'a str>,
}

fn opt_value(v: Option<&str>) -> Value {
    v.map_or(Value::Null, str_value)
}

/// The `step_class` check of `acquire_guard`.
fn guard_step_class(step_class: &str) -> R<()> {
    if !GUARD_STEP_CLASSES.contains(&step_class) {
        return Err(unavailable(format!(
            "unknown guard step_class {}",
            py_repr_str(step_class)
        )));
    }
    Ok(())
}

/// What `acquire_guard` does before it reaches the work item id (`.encode()` in the path
/// builders): the git call of `_worktree_git_dir` (answered), then the `step_class` check.
/// The shim runs it for a `work_item_id` that is not a `str`, so the git calls and the first
/// error come in Python's order (`GIT_INVOCATION.md`, "Step 5d").
pub fn guard_preamble(git: &dyn GitRunner, repo_root: &Path, step_class: &str) -> R<String> {
    let git_dir = t::worktree_git_dir(git, repo_root)?;
    guard_step_class(step_class)?;
    Ok(git_dir)
}

/// `acquire_guard(repo_root, work_item_id, *, holder_owner_token, checkpoint_id, step,
/// step_class, now, role="owner", authorized_lease_id=None)` (workflow_state.py:6799): one
/// acquisition attempt, no retry loop, no timeout, no wall clock. Returns the guard body (the
/// lease).
pub fn acquire_guard(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &str,
    request: &GuardRequest<'_>,
) -> R<Value> {
    let lease_id = ids.next_hex()?;
    let git_dir = guard_preamble(git, repo_root, request.step_class)?;
    let body = object(vec![
        ("lease_id", Value::String(lease_id)),
        ("holder_owner_token", opt_value(request.holder_owner_token)),
        ("holder_worktree_git_dir", Value::String(git_dir)),
        ("work_item_id", str_value(work_item_id)),
        ("checkpoint_id", opt_value(request.checkpoint_id)),
        ("step", str_value(request.step)),
        ("step_class", str_value(request.step_class)),
        ("acquired_at", str_value(request.now)),
    ]);
    c::guard_mutation_lock(git, repo_root, work_item_id, || {
        acquire_guard_locked(git, temp, repo_root, work_item_id, &body, request)
    })
}

fn is_file_exists(e: &Error) -> bool {
    e.class_name() == "FileExistsError"
}

/// `_acquire_guard_locked(repo_root, work_item_id, *, body, holder_owner_token, role,
/// authorized_lease_id)` (workflow_state.py:6865): `acquire_guard`'s decision and publication,
/// run under `guard_mutation_lock`. Reclaims a guard of a superseded epoch or this worktree's
/// own leftover, refuses every other held guard; the role `takeover` or `recovery` breaks only
/// the guard the authorization named.
pub fn acquire_guard_locked(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    body: &Value,
    request: &GuardRequest<'_>,
) -> R<Value> {
    match b::publish_guard(git, temp, repo_root, work_item_id, body) {
        Ok(()) => return Ok(body.clone()),
        Err(e) if is_file_exists(&e) => {}
        Err(e) => return Err(e),
    }
    let Some(held) = b::read_guard(git, repo_root, work_item_id)? else {
        // released between the two operations
        b::publish_guard(git, temp, repo_root, work_item_id, body)?;
        return Ok(body.clone());
    };
    let holder = opt_value(request.holder_owner_token);
    let role = request.role;
    let (current, decidable) = current_owner_token(git, repo_root, work_item_id)?;
    let held_holder = get_or_null(&held, "holder_owner_token")?;
    let held_git_dir = get_or_null(&held, "holder_worktree_git_dir")?;
    let this_git_dir = || -> R<Value> { Ok(Value::String(t::worktree_git_dir(git, repo_root)?)) };
    let held_text = |key: &str| repr_of_get(&held, key);
    let mut reclaim = false;
    if decidable && (current.is_null() || !py_eq(&held_holder, &current)) {
        reclaim = true;
    } else if role == "owner"
        && get_or_null(&held, "step")?.as_str() == Some("takeover")
        && py_eq(&held_holder, &holder)
        && py_eq(&held_git_dir, &this_git_dir()?)
    {
        return Err(unavailable(format!(
            "{}'s mutation guard (lease {}) is a takeover's, and it carries this session's own \
             owner token: a takeover of this claim is in progress, or was left by one that died \
             before it rotated the claim, so this session must not enter its own window. Let a \
             running takeover finish (this session's next ownership check then refuses); to \
             clear a leftover one, re-run it: `workflow_state.takeover_evidence`, then \
             `workflow_state.take_over_claim` with the takeover literal and the guard-release \
             literal {}",
            py_repr_str(work_item_id),
            held_text("lease_id")?,
            py_repr_str(&guard_release_authorization_literal(&held)?)
        )));
    } else if role == "owner"
        && py_eq(&held_holder, &holder)
        && py_eq(&held_git_dir, &this_git_dir()?)
    {
        let guard_file = b::guard_path(git, repo_root, work_item_id)?;
        let lease = held_lease(&held)?;
        if crate::plan_guard::guard_held_by_another_process(&guard_file, lease, None)? {
            let guard_file = b::guard_path(git, repo_root, work_item_id)?;
            return Err(unavailable(crate::plan_guard::live_holder_message(
                &format!("{}'s mutation guard", py_repr_str(work_item_id)),
                &held,
                &guard_file,
            )));
        }
        reclaim = true;
    } else if role == "owner" && py_eq(&held_holder, &holder) {
        let head = format!(
            "{}'s mutation guard is held by worktree {} (lease {}, step {}, class {}); this \
             worktree is {} -- presenting the claim's token is not being the holder, and no \
             worktree breaks another worktree's window here",
            py_repr_str(work_item_id),
            held_text("holder_worktree_git_dir")?,
            held_text("lease_id")?,
            held_text("step")?,
            held_text("step_class")?,
            py_repr_value(&this_git_dir()?),
        );
        let tail = if get_or_null(&held, "step")?.as_str() == Some("takeover") {
            format!(
                "; that guard is a takeover's: let a running takeover finish, or, if it died, \
                 re-run it: `workflow_state.takeover_evidence`, then \
                 `workflow_state.take_over_claim` with the takeover literal and the \
                 guard-release literal {}",
                py_repr_str(&guard_release_authorization_literal(&held)?)
            )
        } else if get_or_null(&held, "step_class")?.as_str() == Some(crate::constants::DESTRUCTIVE)
        {
            "; let that worktree finish its step, or, if its session died, resume there (its \
             next entry reclaims its own leftover guard), or, if that worktree is gone, use the \
             abandoned-guard recovery; then run this again"
                .to_owned()
        } else {
            format!(
                "; let that worktree finish its step, or, if its session died, resume there \
                 (its next entry reclaims its own leftover guard), or, if that worktree is \
                 gone, take the claim over: `workflow_state.takeover_evidence`, then \
                 `workflow_state.take_over_claim` with the takeover literal and the \
                 guard-release literal {}; then run this again",
                py_repr_str(&guard_release_authorization_literal(&held)?)
            )
        };
        return Err(unavailable(format!("{head}{tail}")));
    } else if role == "takeover" {
        if get_or_null(&held, "step_class")?.as_str() == Some(crate::constants::DESTRUCTIVE) {
            return Err(takeover_refused(format!(
                "{}'s owner is inside the destructive step {} (lease {}) -- no takeover \
                 authorization breaks that window; resume in the owning session, or, if that \
                 worktree is gone, use the abandoned-guard recovery",
                py_repr_str(work_item_id),
                held_text("step")?,
                held_text("lease_id")?
            )));
        }
        if authorized_matches(request.authorized_lease_id, &held)? {
            reclaim = true;
        } else {
            return Err(takeover_refused(format!(
                "{}'s mutation guard is held (lease {}, step {}) and does not match the \
                 authorized lease {} -- the owner is live; refusing to break it",
                py_repr_str(work_item_id),
                held_text("lease_id")?,
                held_text("step")?,
                py_repr_value(&opt_value(request.authorized_lease_id))
            )));
        }
    } else if role == "recovery" {
        if authorized_matches(request.authorized_lease_id, &held)? {
            reclaim = true;
        } else {
            return Err(takeover_refused(format!(
                "{}'s mutation guard (lease {}) is no longer the abandoned one the recovery \
                 authorized ({}) -- refusing, having mutated nothing",
                py_repr_str(work_item_id),
                held_text("lease_id")?,
                py_repr_value(&opt_value(request.authorized_lease_id))
            )));
        }
    }
    if !reclaim {
        return Err(unavailable(format!(
            "{}'s mutation guard is held by lease {} (step {}, class {}) -- refusing to mutate \
             checkpoint state concurrently with its owner",
            py_repr_str(work_item_id),
            held_text("lease_id")?,
            held_text("step")?,
            held_text("step_class")?
        )));
    }
    b::release_guard_path_locked(
        git,
        repo_root,
        &str_value(work_item_id),
        &get_or_null(&held, "lease_id")?,
    )?;
    match b::publish_guard(git, temp, repo_root, work_item_id, body) {
        Ok(()) => Ok(body.clone()),
        Err(e) if is_file_exists(&e) => Err(unavailable(format!(
            "{}'s mutation guard was re-acquired by another session during reclamation -- \
             refusing, having mutated nothing",
            py_repr_str(work_item_id)
        ))),
        Err(e) => Err(e),
    }
}

/// `authorized_lease_id is not None and authorized_lease_id == held.get("lease_id")`.
fn authorized_matches(authorized: Option<&str>, held: &Value) -> R<bool> {
    let Some(a) = authorized else {
        return Ok(false);
    };
    Ok(py_eq(&str_value(a), &get_or_null(held, "lease_id")?))
}

/// `held["lease_id"]`: a guard `read_guard` returned always has a `str` one.
fn held_lease(held: &Value) -> R<&str> {
    match py_subscript(held, "lease_id")? {
        Value::String(s) => Ok(s),
        _ => unreachable!("read_guard refuses a guard whose lease_id is not a str"),
    }
}

/// `_release_guard_path(repo_root, work_item_id, lease_id)` (workflow_state.py:7016):
/// compare-and-delete under the guard mutation lock.
pub fn release_guard_path(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    lease_id: &Value,
) -> R<()> {
    c::guard_mutation_lock(git, repo_root, work_item_id, || {
        b::release_guard_path_locked(git, repo_root, &str_value(work_item_id), lease_id)
    })
}

/// `release_guard(repo_root, work_item_id, lease)` (workflow_state.py:7092): releases the
/// lease; on every exit this process's holder lock and the primitive are forgotten.
pub fn release_guard(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    lease: &Value,
) -> R<()> {
    let released = get_or_null(lease, "lease_id")
        .and_then(|lease_id| release_guard_path(git, repo_root, work_item_id, &lease_id));
    // `finally:` evaluates `lease.get("lease_id")` again, so its error replaces the first.
    let lease_id = get_or_null(lease, "lease_id")?;
    if let Value::String(id) = &lease_id {
        drop_guard_lock(Some(id));
        note_primitive_released("5", id);
    }
    released
}

/// `guard_holder_is_running(repo_root, work_item_id)` (workflow_state.py:7100): is a guarded
/// window of the work item running in another process now? An undecidable guard raises.
pub fn guard_holder_is_running(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<bool> {
    c::guard_mutation_lock(git, repo_root, work_item_id, || {
        let Some(held) = b::read_guard(git, repo_root, work_item_id)? else {
            return Ok(false);
        };
        let file = b::guard_path(git, repo_root, work_item_id)?;
        Ok(crate::plan_guard::guard_held_by_another_process(
            &file,
            held_lease(&held)?,
            None,
        )?)
    })
}

/// `clear_malformed_guard(repo_root, work_item_id, *, user_authorization)`
/// (workflow_state.py:7045): the explicit, authorized and observation-bound removal of a guard
/// this implementation cannot have written. A guard that is a directory is refused.
pub fn clear_malformed_guard(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    user_authorization: &Value,
) -> R<()> {
    let path = b::guard_path(git, repo_root, work_item_id)?;
    let observed = guard_observation_id(&path)?;
    let evidence = object(vec![
        ("work_item_id", str_value(work_item_id)),
        ("guard_observation_id", Value::String(observed.clone())),
    ]);
    let literal = guard_clearance_authorization_literal(&evidence)?;
    if !py_eq(user_authorization, &Value::String(literal)) {
        return Err(takeover_refused(format!(
            "clearing a malformed mutation guard requires the literal authorization {} -- \
             refusing to remove a guard on an inference",
            py_repr_str(&guard_clearance_authorization_literal(&evidence)?)
        )));
    }
    c::guard_mutation_lock(git, repo_root, work_item_id, || {
        let current = guard_observation_id(&path)?;
        if current != observed {
            return Err(takeover_refused(format!(
                "{}'s mutation guard changed between the evidence the user authorized ({}) and \
                 this clearance ({}) -- refusing, having removed nothing",
                py_repr_str(work_item_id),
                observed,
                current
            )));
        }
        match b::read_guard(git, repo_root, work_item_id) {
            Ok(_) => {}
            Err(e) if e.class_name() == "CheckpointOwnershipUnavailableError" => {
                let descriptor = describe_unreadable_record(&path);
                if let Some(d) = &descriptor {
                    let kind = get_or_null(d, "kind")?;
                    if !kind
                        .as_str()
                        .is_some_and(|k| REPLACEABLE_UNREADABLE_KINDS.contains(&k))
                    {
                        return Err(takeover_refused(format!(
                            "{}'s mutation guard at {} is a {} -- this operation never removes \
                             that kind of object; clear it by hand once that is independently \
                             established",
                            py_repr_str(work_item_id),
                            path_text(&path),
                            py_repr_value(&kind)
                        )));
                    }
                }
                unlink_missing_ok(&path)?;
                return Ok(true);
            }
            Err(e) => return Err(e),
        }
        Ok(false)
    })
    .and_then(|cleared| {
        if cleared {
            return Ok(());
        }
        Err(takeover_refused(format!(
            "{}'s mutation guard is well-formed -- this operation only ever removes an \
             undecidable record; use the ordinary takeover contract instead",
            py_repr_str(work_item_id)
        )))
    })
}

/// `assert_claim_owner(repo_root, work_item_id, owner_token)` (workflow_state.py:7123):
/// re-reads the claim and requires its `owner_token` to equal the token this session holds.
pub fn assert_claim_owner(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    owner_token: &str,
) -> R<Value> {
    let Some(claim) = c::resolve_claim(git, repo_root, work_item_id)? else {
        return Err(mismatch(format!(
            "this session holds {} owner token {} but no claim record exists -- refusing to \
             mutate",
            py_repr_str(work_item_id),
            py_repr_str(owner_token)
        )));
    };
    if !py_eq(
        &get_or_null(&claim, "owner_token")?,
        &str_value(owner_token),
    ) {
        if !b::claim_is_this_worktree(git, repo_root, &claim)? {
            return Err(other_worktree(format!(
                "{}'s claim now belongs to worktree {} with owner token {}; this session holds \
                 {} and is therefore no longer the owner -- refusing to write authoritative \
                 state or commit",
                py_repr_str(work_item_id),
                repr_of_get(&claim, "worktree_root")?,
                repr_of_get(&claim, "owner_token")?,
                py_repr_str(owner_token)
            )));
        }
        return Err(mismatch(format!(
            "{}'s claim carries owner token {}, not the {} this session holds -- ownership was \
             rotated; refusing to mutate",
            py_repr_str(work_item_id),
            repr_of_get(&claim, "owner_token")?,
            py_repr_str(owner_token)
        )));
    }
    Ok(claim)
}

/// The fixed shape of an ownership-bearing window: which checkpoint and step it is for.
#[derive(Debug, Clone, Copy)]
pub struct OwnerWindow<'a> {
    pub checkpoint_id: Option<&'a str>,
    pub step: &'a str,
    pub step_class: &'a str,
    pub now: &'a str,
}

/// `with owner_mutation(repo_root, work_item_id, owner_token, *, checkpoint_id, step,
/// step_class, now) as claim: body(claim)` (workflow_state.py:7153): acquire the guard, assert
/// the claim owner under it, run the body, release the guard. A failure of the release replaces
/// the body's own.
#[allow(clippy::too_many_arguments)]
pub fn owner_mutation<T>(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &str,
    owner_token: &str,
    window: &OwnerWindow<'_>,
    body: impl FnOnce(&Value) -> R<T>,
) -> R<T> {
    let lease = acquire_guard(
        git,
        temp,
        ids,
        repo_root,
        work_item_id,
        &GuardRequest {
            holder_owner_token: Some(owner_token),
            checkpoint_id: window.checkpoint_id,
            step: window.step,
            step_class: window.step_class,
            now: window.now,
            role: "owner",
            authorized_lease_id: None,
        },
    )?;
    let result = assert_claim_owner(git, repo_root, work_item_id, owner_token)
        .and_then(|claim| body(&claim));
    release_guard(git, repo_root, work_item_id, &lease)?;
    result
}

/// `release_checkpoint(repo_root, work_item_id, checkpoint_id, *, owner_token,
/// now="release")` (workflow_state.py:6346): releases this session's own claim by a
/// compare-and-delete inside the owner window.
#[allow(clippy::too_many_arguments)]
pub fn release_checkpoint(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    owner_token: &str,
    now: &str,
) -> R<()> {
    let Some(existing) = c::resolve_claim(git, repo_root, work_item_id)? else {
        return Ok(());
    };
    if !b::claim_is_this_worktree(git, repo_root, &existing)? {
        return Err(other_worktree(format!(
            "refusing to release {}'s claim held by {} from a different worktree",
            py_repr_str(work_item_id),
            repr_of_get(&existing, "worktree_root")?
        )));
    }
    let window = OwnerWindow {
        checkpoint_id: Some(checkpoint_id),
        step: "1f-release",
        step_class: ORDINARY,
        now,
    };
    owner_mutation(
        git,
        temp,
        ids,
        repo_root,
        work_item_id,
        owner_token,
        &window,
        |_claim| {
            unlink_missing_ok(&b::claim_path(git, repo_root, work_item_id)?)?;
            Ok(())
        },
    )
    .map_err(|e| {
        if crate::errors::is_a(e.class_name(), "OSError") {
            unavailable(format!(
                "cannot release {}'s claim ({}) -- the checkpoint's own completion is \
                 unaffected; the claim is released on the next invocation from this worktree \
                 once the completion is durable",
                py_repr_str(work_item_id),
                e.message()
            ))
        } else {
            e
        }
    })
}

// ---------------------------------------------------------------------------
// The takeover evidence.
// ---------------------------------------------------------------------------

/// `takeover_evidence(repo_root, work_item_id)` (workflow_state.py:7285): everything a human
/// needs to decide a takeover, gathered without changing anything.
pub fn takeover_evidence(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<Value> {
    let path = b::claim_path(git, repo_root, work_item_id)?;
    let (oid, claim, error, unreadable) = c::observe_claim(git, repo_root, work_item_id)?;
    let gpath = b::guard_path(git, repo_root, work_item_id)?;
    let guard_oid = match read_claim_bytes(&gpath) {
        Ok(raw) => observation_id(raw.as_deref()),
        Err(e) if e.class() == "CheckpointOwnershipUnavailableError" => {
            match describe_unreadable_record(&gpath) {
                Some(d) => unreadable_observation_id(&d)?,
                None => ABSENT_OBSERVATION.to_owned(),
            }
        }
        Err(e) => return Err(e.into()),
    };
    let replaceable = match &unreadable {
        None => true,
        Some(d) => get_or_null(d, "kind")?
            .as_str()
            .is_some_and(|k| REPLACEABLE_UNREADABLE_KINDS.contains(&k)),
    };
    let observed = |key: &str| -> R<Value> {
        match &claim {
            Some(cl) if py_truthy(cl) => get_or_null(cl, key),
            _ => Ok(Value::Null),
        }
    };
    let observed_checkpoint_id = observed("checkpoint_id")?;
    let observed_owner_token = observed("owner_token")?;
    let local_identity = local_identity_observation(repo_root, Path::new(WORKTREE_IDENTITY_PATH))?;
    let mut evidence = Map::new();
    let mut put = |k: &str, v: Value| {
        evidence.insert(k.to_owned(), v);
    };
    put("claim_path", Value::String(path_text(&path)));
    put("readable", Value::Bool(error.is_none()));
    put("claim", Value::Null);
    put("holder_path_exists", Value::Null);
    put("holder_registered", Value::Null);
    put("holder_current_path", Value::Null);
    put("claim_observation_id", Value::String(oid));
    put("claim_unreadable", unreadable.unwrap_or(Value::Null));
    put("claim_replaceable", Value::Bool(replaceable));
    put("observed_checkpoint_id", observed_checkpoint_id);
    put("observed_owner_token", observed_owner_token);
    put("work_item_id", str_value(work_item_id));
    put("guard", Value::Null);
    put("guard_observation_id", Value::String(guard_oid));
    put("guard_holder_registered", Value::Null);
    put("guard_holder_current_path", Value::Null);
    put("guard_error", Value::Null);
    put("local_identity", local_identity);
    let mut evidence = Value::Object(evidence);
    let set = |ev: &mut Value, k: &str, v: Value| {
        if let Value::Object(m) = ev {
            m.insert(k.to_owned(), v);
        }
    };
    let guard = match b::read_guard(git, repo_root, work_item_id) {
        Ok(g) => g,
        Err(e) if e.class_name() == "CheckpointOwnershipUnavailableError" => {
            set(&mut evidence, "guard_error", Value::String(e.message()));
            None
        }
        Err(e) => return Err(e),
    };
    set(&mut evidence, "guard", guard.clone().unwrap_or(Value::Null));
    let rows = t::registered_worktrees(git, repo_root)?;
    let registered_match = |recorded_root: Option<&Value>,
                            recorded_git_dir: &Value|
     -> R<(bool, Option<String>)> {
        for entry in &rows {
            let Some(Value::String(wt_path)) = entry.get("worktree") else {
                continue;
            };
            let admin = if py_exists(Path::new(wt_path)) {
                match t::worktree_git_dir(git, Path::new(wt_path)) {
                    Ok(dir) => Some(dir),
                    Err(e) if e.is_called_process() => None,
                    Err(e) => return Err(e),
                }
            } else {
                None
            };
            let root_hit = recorded_root.is_some_and(|r| py_eq(&Value::String(wt_path.clone()), r));
            let admin_hit = admin.as_deref().is_some_and(|a| {
                !a.is_empty()
                    && py_truthy(recorded_git_dir)
                    && py_eq(&Value::String(a.to_owned()), recorded_git_dir)
            });
            if root_hit || admin_hit {
                return Ok((true, Some(wt_path.clone())));
            }
        }
        Ok((false, None))
    };
    if let Some(guard) = &guard {
        let (found, current) =
            registered_match(None, &get_or_null(guard, "holder_worktree_git_dir")?)?;
        set(&mut evidence, "guard_holder_registered", Value::Bool(found));
        set(
            &mut evidence,
            "guard_holder_current_path",
            current.map_or(Value::Null, Value::String),
        );
    }
    if let Some(error) = error {
        set(&mut evidence, "error", Value::String(error));
        return Ok(evidence);
    }
    let Some(claim) = claim else {
        return Ok(evidence);
    };
    set(&mut evidence, "claim", claim.clone());
    let root = py_subscript(&claim, "worktree_root")?;
    let Value::String(root_text) = root else {
        unreachable!("validate_claim refuses a claim whose worktree_root is not a str")
    };
    set(
        &mut evidence,
        "holder_path_exists",
        Value::Bool(py_exists(Path::new(root_text))),
    );
    let (matched, wt_path) =
        registered_match(Some(root), py_subscript(&claim, "worktree_git_dir")?)?;
    set(&mut evidence, "holder_registered", Value::Bool(matched));
    if matched {
        set(
            &mut evidence,
            "holder_current_path",
            wt_path.map_or(Value::Null, Value::String),
        );
    }
    Ok(evidence)
}

// ---------------------------------------------------------------------------
// The amendment witness.
// ---------------------------------------------------------------------------

/// `read_amendment_witness(repo_root, work_item_id)` (workflow_state.py:8220): the witness, or
/// `None` when none has ever been written. A torn, symlinked, unknown-schema or
/// unknown-status witness refuses (`AmendmentWitnessUnavailableError`), never reads as absent.
pub fn read_amendment_witness(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<Option<Value>> {
    let Some(raw) = b::read_amendment_witness_bytes(git, repo_root, work_item_id)? else {
        return Ok(None);
    };
    let path = b::amendment_witness_path(git, repo_root, work_item_id)?;
    let data = match crate::state_io::loads_raw(&raw) {
        Ok(d) => d,
        Err(crate::state_io::LoadFail::Other(e)) => return Err(e.into()),
        Err(crate::state_io::LoadFail::Decode(text))
        | Err(crate::state_io::LoadFail::Unicode(text)) => {
            return Err(Error::Workflow(WorkflowError::lifecycle_refusal(
                "AmendmentWitnessUnavailableError",
                format!(
                    "the amendment witness {} is torn or unparseable ({text}) -- refusing \
                     (INV-3)",
                    path_text(&path)
                ),
                Some(object(vec![(
                    "witness_path",
                    Value::String(path_text(&path)),
                )])),
            )));
        }
    };
    validate_witness(&path, &data, &str_value(work_item_id))?;
    Ok(Some(data))
}

/// `_publish_amendment_witness(repo_root, work_item_id, witness)` (workflow_state.py:8237):
/// a temp file and `os.replace` in the claims directory, then a sync of the directory. Only
/// called while holding the lifecycle lock (9).
pub fn publish_amendment_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    witness: &Value,
) -> R<()> {
    b::assert_lifecycle_lock_held(git, repo_root, work_item_id)?;
    let path = b::amendment_witness_path(git, repo_root, work_item_id)?;
    validate_witness(&path, witness, &str_value(work_item_id))?;
    let parent = py_parent(&path);
    assert_not_symlink(&parent, "claims directory")?;
    assert_not_symlink(&path, "amendment witness")?;
    mkdir_parents_exist_ok(&parent)?;
    let payload = format!("{}\n", dumps_indent2_sorted(witness)?);
    write_witness_bytes(temp, &path, payload.as_bytes())
}

fn write_witness_bytes(temp: &dyn TempRoot, path: &Path, payload: &[u8]) -> R<()> {
    let parent = py_parent(path);
    let (tmp, mut file) = make_temp(temp, &parent, ".amendment-", ".tmp")?;
    let attempt = (|| -> Result<(), WorkflowError> {
        write_flush_fsync(&mut file, payload)
            .map_err(|e| crate::pyfmt::os::oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, path)
    })();
    if let Err(e) = attempt {
        unlink_missing_ok(&tmp)?;
        return Err(e.into());
    }
    fsync_dir(&parent)?;
    Ok(())
}

/// Put the witness file back to `before`, its bytes before a request opened it (`None`: there was
/// no file), only while it still holds `opened`, the bytes that request wrote. When another witness
/// had taken the place of `before` by then, that one (the opened witness's `previous`) goes back
/// instead. Only called while holding the lifecycle lock (9).
pub fn withdraw_opened_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    opened: &[u8],
    before: Option<&[u8]>,
) -> R<()> {
    b::assert_lifecycle_lock_held(git, repo_root, work_item_id)?;
    if b::read_amendment_witness_bytes(git, repo_root, work_item_id)?.as_deref() != Some(opened) {
        return Ok(());
    }
    let Some(witness) = read_amendment_witness(git, repo_root, work_item_id)? else {
        return Ok(());
    };
    let replaced = match before {
        // a request that finds no file replaces the empty witness
        None => Some(none_witness(&str_value(work_item_id))),
        Some(bytes) => crate::state_io::loads_raw(bytes)
            .ok()
            .and_then(|w| witness_without_previous(&w).ok()),
    };
    if !replaced.is_some_and(|w| py_eq(&w, &witness["previous"])) {
        return rollback_witness(git, temp, repo_root, work_item_id, &witness).map(drop);
    }
    let path = b::amendment_witness_path(git, repo_root, work_item_id)?;
    if let Some(bytes) = before {
        return write_witness_bytes(temp, &path, bytes);
    }
    unlink_missing_ok(&path)?;
    Ok(fsync_dir(&py_parent(&path))?)
}

/// `_rollback_witness(repo_root, work_item_id, witness, probe)` (workflow_state.py:8602):
/// rewrites `witness` to the `previous` object it replaced, never to "absent". `probe` is not
/// read. Returns the restored witness.
pub fn rollback_witness(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    witness: &Value,
) -> R<Value> {
    let previous = PyDict::of(py_subscript(witness, "previous")?)?;
    let mut restored = Map::new();
    let mut foreign_keys = false;
    for (k, v) in previous.items() {
        match k {
            Value::String(s) => {
                restored.insert(s.clone(), v.clone());
            }
            _ => foreign_keys = true,
        }
    }
    let restored = Value::Object(restored);
    if foreign_keys {
        // Validation reads only `str` keys, so a document whose own keys fail it raises exactly as
        // Python does; one that passes while carrying a non-`str` key is outside the domain.
        validate_witness(
            &b::amendment_witness_path(git, repo_root, work_item_id)?,
            &restored,
            &str_value(work_item_id),
        )?;
        return Err(Error::builtin(
            "TypeError",
            "a restored witness with a non-str key (outside the parity domain, D-007)",
        ));
    }
    publish_amendment_witness(git, temp, repo_root, work_item_id, &restored)?;
    Ok(restored)
}

// ---------------------------------------------------------------------------
// The registry and mapping writer.
// ---------------------------------------------------------------------------

/// `write_registry_and_mapping(repo_root, registry_path, mapping_path, registry, mapping)`
/// (workflow_state.py:10510): the sole writer of either file. Re-validates, refuses a
/// checkpoint id new to this revision that the origination reference does not admit, creates
/// the directories and writes both files, `json.dumps(..., indent=2)` plus a newline.
pub fn write_registry_and_mapping(
    git: &dyn GitRunner,
    repo_root: &Path,
    registry_path: &Path,
    mapping_path: &Path,
    registry: &Value,
    mapping: &Value,
) -> R<()> {
    validate_registry_topological_order(registry)?;
    validate_registry_mapping_coverage(registry, mapping)?;
    let full_registry_path = py_join(repo_root, registry_path);
    let mut previous_ids = PySet::new();
    if py_exists(&full_registry_path) {
        let text = read_text(&full_registry_path).map_err(|f| match f {
            ReadTextFail::Os(f) => Error::Workflow(f.exception(&full_registry_path)),
            ReadTextFail::Decode(e) => Error::builtin("UnicodeDecodeError", e.to_string()),
        })?;
        let previous = crate::pyjson::loads(&text)?;
        let empty = Value::Array(Vec::new());
        let checkpoints = py_get(&previous, "checkpoints")?.unwrap_or(&empty);
        for checkpoint in py_iter(checkpoints)? {
            previous_ids.add(py_subscript(&checkpoint, "id")?)?;
        }
    }
    let empty = Value::Array(Vec::new());
    let mut new_ids: Vec<Value> = Vec::new();
    for checkpoint in py_iter(py_get(registry, "checkpoints")?.unwrap_or(&empty))? {
        let id = py_subscript(&checkpoint, "id")?;
        if !previous_ids.contains(id)? {
            new_ids.push(id.clone());
        }
    }
    let work_item_id = get_or_null(registry, "work_item_id")?;
    for checkpoint_id in &new_ids {
        let (Value::String(wid), Value::String(cid)) = (&work_item_id, checkpoint_id) else {
            return Err(Error::builtin(
                "TypeError",
                "a registry whose work_item_id or new checkpoint id is not a str reaches the \
                 origination scan (outside the parity domain, D-007)",
            ));
        };
        c::identity_reference_admits(git, repo_root, wid, Some(cid), None)?;
    }
    let full_mapping_path = py_join(repo_root, mapping_path);
    mkdir_parents_exist_ok(&py_parent(&full_registry_path))?;
    mkdir_parents_exist_ok(&py_parent(&full_mapping_path))?;
    write_text(
        &full_registry_path,
        &format!("{}\n", dumps_indent2(registry)?),
    )?;
    write_text(
        &full_mapping_path,
        &format!("{}\n", dumps_indent2(mapping)?),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{GitCommand, GitOutput, RunFailure, SystemGit};
    use crate::ids::SequenceIds;
    use crate::temp::FixedRootTemp;
    use crate::testdir::TestDir;
    use serde_json::json;
    use std::sync::Mutex;

    /// Runs every command against the real git and writes down what it was.
    struct Recording {
        inner: SystemGit,
        calls: Mutex<Vec<String>>,
    }

    impl Recording {
        fn new() -> Self {
            Recording {
                inner: SystemGit::default(),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.calls.lock().unwrap())
        }
    }

    impl GitRunner for Recording {
        fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
            let code = match cmd.args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["rev-parse", "--absolute-git-dir"] => "abs".to_owned(),
                ["rev-parse", "--show-toplevel"] => "top".to_owned(),
                ["rev-parse", "--git-common-dir"] => "common".to_owned(),
                ["worktree", "list", "--porcelain"] => "wl".to_owned(),
                _ => cmd.args.join(" "),
            };
            self.calls.lock().unwrap().push(code);
            self.inner.run(cmd)
        }
    }

    fn init(dir: &Path) {
        let ok = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    }

    fn claim(token: &str, root: &Path, git_dir: &str) -> Value {
        let top = path_text(root);
        json!({
            "schema_version": 3, "work_item_id": "w1", "checkpoint_id": "cp1", "repo_root": top,
            "git_common_dir": format!("{top}/.git"), "worktree_root": top, "worktree_git_dir": git_dir,
            "claimed_at": "t", "owner_token": token
        })
    }

    fn put(path: &Path, value: &Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn real(dir: &Path) -> String {
        path_text(&std::fs::canonicalize(dir).unwrap())
    }

    /// The repository, its claim of `tok1` and the paths of the claim and the guard.
    fn repo_with_claim(tag: &str) -> (TestDir, std::path::PathBuf, std::path::PathBuf, String) {
        let dir = TestDir::new(tag);
        init(&dir);
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = SystemGit::default();
        let claim_file = b::claim_path(&git, &root, "w1").unwrap();
        let guard_file = b::guard_path(&git, &root, "w1").unwrap();
        let git_dir = format!("{}/.git", real(&dir));
        put(&claim_file, &claim("tok1", &root, &git_dir));
        (dir, claim_file, guard_file, git_dir)
    }

    fn body(git_dir: &str) -> Value {
        json!({
            "lease_id": "a".repeat(32), "holder_owner_token": "tok1",
            "holder_worktree_git_dir": git_dir, "work_item_id": "w1", "checkpoint_id": "cp1",
            "step": "s", "step_class": "ordinary", "acquired_at": "t"
        })
    }

    fn request() -> GuardRequest<'static> {
        GuardRequest {
            holder_owner_token: Some("tok1"),
            checkpoint_id: Some("cp1"),
            step: "s",
            step_class: "ordinary",
            now: "n",
            role: "owner",
            authorized_lease_id: None,
        }
    }

    /// `n` of the `top`, `common` pairs every path builder runs (`claims_dir`).
    fn pairs(n: usize) -> Vec<&'static str> {
        (0..n).flat_map(|_| ["top", "common"]).collect()
    }

    #[test]
    fn acquire_guard_git_calls_follow_the_python_sequence() {
        // Sequences recorded from workflow_state.py 2.29.18 with `subprocess.run` patched, in
        // a repository with one claim of `tok1` (see the parity notes in GIT_INVOCATION.md).
        let (dir, _claim, guard_file, git_dir) = repo_with_claim("5d-acquire-calls");
        let git = Recording::new();
        let temp = FixedRootTemp::new(".");
        let ids = SequenceIds::starting_after(0x5d00);
        let root = std::fs::canonicalize(&dir).unwrap();
        // A fresh acquisition: the body's git dir, then the lock path and the publication path.
        let lease = acquire_guard(&git, &temp, &ids, &root, "w1", &request()).unwrap();
        let mut want = vec!["abs"];
        want.extend(pairs(2));
        assert_eq!(git.take(), want);
        // The caller's own leftover, not held by another process: reclaimed.
        release_guard(&git, &root, "w1", &lease).unwrap();
        git.take();
        put(&guard_file, &body(&git_dir));
        acquire_guard(&git, &temp, &ids, &root, "w1", &request()).unwrap();
        let mut want = vec!["abs"];
        want.extend(pairs(4));
        want.push("abs");
        want.extend(pairs(4));
        assert_eq!(git.take(), want);
        // The same token, another worktree: refused after naming this worktree twice.
        std::fs::remove_file(&guard_file).unwrap();
        put(&guard_file, &body("/else/.git"));
        let e = acquire_guard(&git, &temp, &ids, &root, "w1", &request()).unwrap_err();
        assert_eq!(e.class_name(), "CheckpointOwnershipUnavailableError");
        let mut want = vec!["abs"];
        want.extend(pairs(4));
        want.extend(["abs", "abs"]);
        assert_eq!(git.take(), want);
    }

    #[test]
    fn acquire_guard_draws_the_lease_before_its_first_git_call() {
        // `secrets.token_hex(16)` is the first expression of the body dict, before
        // `_worktree_git_dir`: a failing git call has already consumed one id.
        let git = crate::git::FakeGit::new();
        git.push(Err(RunFailure::Spawn(crate::git::SpawnError {
            errno: 2,
            filename_repr: "'git'".to_owned(),
        })));
        let ids = SequenceIds::new();
        let temp = FixedRootTemp::new(".");
        let e = acquire_guard(&git, &temp, &ids, Path::new("/repo"), "w1", &request());
        assert!(e.is_err());
        assert_eq!(ids.next_hex().unwrap(), "00000000000000000000000000000002");
    }

    #[test]
    fn own_takeover_guard_refuses_after_one_worktree_comparison() {
        let (dir, _claim, guard_file, git_dir) = repo_with_claim("5d-own-takeover");
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = Recording::new();
        let mut guard = body(&git_dir);
        guard["step"] = json!("takeover");
        put(&guard_file, &guard);
        let temp = FixedRootTemp::new(".");
        let ids = SequenceIds::starting_after(0x5d10);
        let e = acquire_guard(&git, &temp, &ids, &root, "w1", &request()).unwrap_err();
        assert!(e.message().contains("is a takeover's"), "{}", e.message());
        let mut want = vec!["abs"];
        want.extend(pairs(4));
        want.push("abs");
        assert_eq!(git.take(), want);
    }

    #[test]
    fn claim_readers_make_the_python_git_calls() {
        let (dir, _claim, _guard, _git_dir) = repo_with_claim("5d-claim-calls");
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = Recording::new();
        assert_eq!(
            assert_claim_owner(&git, &root, "w1", "tok1").unwrap()["owner_token"],
            "tok1"
        );
        assert_eq!(git.take(), pairs(1));
        assert_claim_owner(&git, &root, "w1", "tok2").unwrap_err();
        assert_eq!(git.take(), pairs(2));
        current_owner_token(&git, &root, "w1").unwrap();
        assert_eq!(git.take(), pairs(1));
        assert!(!guard_holder_is_running(&git, &root, "w1").unwrap());
        assert_eq!(git.take(), pairs(2));
        takeover_evidence(&git, &root, "w1").unwrap();
        let mut want = pairs(4);
        want.extend(["wl", "abs"]);
        assert_eq!(git.take(), want);
        let record = claim("new", &root, &format!("{}/.git", real(&dir)));
        let kept = claim_or_refuse(&git, &FixedRootTemp::new("."), &root, "w1", &record).unwrap();
        assert_eq!(kept["owner_token"], "tok1");
        assert_eq!(git.take(), pairs(3));
    }

    #[test]
    fn release_checkpoint_makes_the_python_git_calls_and_removes_the_claim() {
        let (dir, claim_file, _guard, _git_dir) = repo_with_claim("5d-release-calls");
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = Recording::new();
        let ids = SequenceIds::starting_after(0x5d20);
        release_checkpoint(
            &git,
            &FixedRootTemp::new("."),
            &ids,
            &root,
            "w1",
            "cp1",
            "tok1",
            "release",
        )
        .unwrap();
        // resolve, this-worktree test, then the window: abs, the lock, the publication, the
        // assertion's resolve, the claim path of the unlink, the release's lock, its guard path
        // and its read of the guard (7 pairs; recorded from Python 2.29.18).
        let mut want = pairs(2);
        want.push("abs");
        want.extend(pairs(7));
        assert_eq!(git.take(), want);
        assert!(!claim_file.exists());
    }

    /// Reads the guard file at every git command, which is the only way to see the guard of
    /// `release_checkpoint`'s window: it is gone when the function returns.
    struct WatchGuard {
        inner: SystemGit,
        guard: std::path::PathBuf,
        seen: Mutex<Vec<Value>>,
    }

    impl GitRunner for WatchGuard {
        fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
            if let Ok(bytes) = std::fs::read(&self.guard) {
                if let Ok(body) = serde_json::from_slice::<Value>(&bytes) {
                    self.seen.lock().unwrap().push(body);
                }
            }
            self.inner.run(cmd)
        }
    }

    #[test]
    fn release_checkpoint_holds_an_ordinary_1f_release_guard_for_its_window() {
        let (dir, _claim, guard_file, _git_dir) = repo_with_claim("5d-release-window-guard");
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = WatchGuard {
            inner: SystemGit::default(),
            guard: guard_file.clone(),
            seen: Mutex::new(Vec::new()),
        };
        let ids = SequenceIds::starting_after(0x5d80);
        release_checkpoint(
            &git,
            &FixedRootTemp::new("."),
            &ids,
            &root,
            "w1",
            "cp9",
            "tok1",
            "the-time",
        )
        .unwrap();
        let seen = git.seen.lock().unwrap();
        assert!(!seen.is_empty(), "the guard was never observed");
        for body in seen.iter() {
            assert_eq!(body["step"], "1f-release");
            assert_eq!(body["step_class"], "ordinary");
            assert_eq!(body["checkpoint_id"], "cp9");
            assert_eq!(body["acquired_at"], "the-time");
            assert_eq!(body["holder_owner_token"], "tok1");
        }
        assert!(!guard_file.exists());
    }

    #[test]
    fn release_checkpoint_turns_an_os_error_of_the_window_into_the_ownership_refusal() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if std::fs::metadata("/proc/self")
            .map(|m| m.uid())
            .unwrap_or(0)
            == 0
        {
            return; // root ignores directory permissions
        }
        let (dir, claim_file, _guard, _git_dir) = repo_with_claim("5d-release-oserror");
        let root = std::fs::canonicalize(&dir).unwrap();
        let claims = claim_file.parent().unwrap().to_owned();
        std::fs::set_permissions(&claims, std::fs::Permissions::from_mode(0o555)).unwrap();
        let ids = SequenceIds::starting_after(0x5d30);
        let e = release_checkpoint(
            &SystemGit::default(),
            &FixedRootTemp::new("."),
            &ids,
            &root,
            "w1",
            "cp1",
            "tok1",
            "release",
        )
        .unwrap_err();
        std::fs::set_permissions(&claims, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.class_name(), "CheckpointOwnershipUnavailableError");
        assert!(
            e.message()
                .starts_with("cannot release 'w1''s claim ([Errno 13] Permission denied"),
            "{}",
            e.message()
        );
        assert!(claim_file.exists());
    }

    #[test]
    fn owner_mutation_releases_the_guard_and_returns_the_body_error() {
        let (dir, _claim, guard_file, _git_dir) = repo_with_claim("5d-owner-window");
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = SystemGit::default();
        let ids = SequenceIds::starting_after(0x5d40);
        let window = OwnerWindow {
            checkpoint_id: Some("cp1"),
            step: "s",
            step_class: "ordinary",
            now: "n",
        };
        let temp = FixedRootTemp::new(".");
        let seen = owner_mutation(&git, &temp, &ids, &root, "w1", "tok1", &window, |claim| {
            assert!(
                guard_file.exists(),
                "the guard is published inside the window"
            );
            Ok(claim["owner_token"].clone())
        })
        .unwrap();
        assert_eq!(seen, "tok1");
        assert!(!guard_file.exists());
        let lease = std::cell::RefCell::new(String::new());
        let e = owner_mutation::<()>(&git, &temp, &ids, &root, "w1", "tok1", &window, |_| {
            *lease.borrow_mut() = lease_id_of(&guard_file);
            Err(Error::builtin("RuntimeError", "boom"))
        })
        .unwrap_err();
        assert_eq!(
            (e.class_name(), e.message().as_str()),
            ("RuntimeError", "boom")
        );
        assert!(!guard_file.exists());
        assert!(!primitive_5_held(&lease.borrow()));
    }

    /// The `lease_id` of the guard file; the held-primitive registry is process-wide, so a
    /// test names its own lease rather than asking whether any `5` is held.
    fn lease_id_of(guard_file: &Path) -> String {
        let body: Value = serde_json::from_slice(&std::fs::read(guard_file).unwrap()).unwrap();
        body["lease_id"].as_str().unwrap().to_owned()
    }

    fn primitive_5_held(lease_id: &str) -> bool {
        crate::state_io::held_primitives()
            .iter()
            .any(|(p, id)| p == "5" && id == lease_id)
    }

    fn is_root() -> bool {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self")
            .map(|m| m.uid())
            .unwrap_or(0)
            == 0
    }

    #[test]
    fn an_error_of_the_guard_release_replaces_the_result_of_the_window() {
        use std::os::unix::fs::PermissionsExt;
        if is_root() {
            return; // root ignores directory permissions
        }
        let (dir, claim_file, guard_file, _git_dir) = repo_with_claim("5d-owner-release-error");
        let root = std::fs::canonicalize(&dir).unwrap();
        let claims = claim_file.parent().unwrap().to_owned();
        let git = SystemGit::default();
        let temp = FixedRootTemp::new(".");
        let ids = SequenceIds::starting_after(0x5d50);
        let window = OwnerWindow {
            checkpoint_id: Some("cp1"),
            step: "s",
            step_class: "ordinary",
            now: "n",
        };
        // The body leaves the claims directory unwritable, so the guard cannot be unlinked:
        // `finally: release_guard(...)` raises, and that error replaces both a result and the
        // body's own error.
        let lease = std::cell::RefCell::new(String::new());
        let lock = |ok: bool| {
            let claims = claims.clone();
            let guard_file = guard_file.clone();
            let lease = &lease;
            move |_: &Value| -> R<()> {
                *lease.borrow_mut() = lease_id_of(&guard_file);
                std::fs::set_permissions(&claims, std::fs::Permissions::from_mode(0o555)).unwrap();
                if ok {
                    Ok(())
                } else {
                    Err(Error::builtin("RuntimeError", "boom"))
                }
            }
        };
        let after_ok = owner_mutation(&git, &temp, &ids, &root, "w1", "tok1", &window, lock(true));
        std::fs::set_permissions(&claims, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(after_ok.unwrap_err().class_name(), "PermissionError");
        assert!(guard_file.exists(), "the guard could not be unlinked");
        std::fs::remove_file(&guard_file).unwrap();
        let after_err =
            owner_mutation(&git, &temp, &ids, &root, "w1", "tok1", &window, lock(false));
        std::fs::set_permissions(&claims, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(after_err.unwrap_err().class_name(), "PermissionError");
        assert!(!primitive_5_held(&lease.borrow()));
    }

    #[test]
    fn release_guard_closes_the_holder_lock_of_the_lease() {
        let (dir, _claim, guard_file, _git_dir) = repo_with_claim("5d-release-forgets-lock");
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = SystemGit::default();
        let temp = FixedRootTemp::new(".");
        let ids = SequenceIds::starting_after(0x5d60);
        let lease = acquire_guard(&git, &temp, &ids, &root, "w1", &request()).unwrap();
        let id = lease["lease_id"].as_str().unwrap().to_owned();
        assert!(crate::state_io::guard_lock_is_ours(&id));
        release_guard(&git, &root, "w1", &lease).unwrap();
        assert!(!guard_file.exists());
        assert!(!crate::state_io::guard_lock_is_ours(&id));
        // The guard is gone before the release (removed by another session): the compare and
        // delete finds nothing and drops nothing, so the `finally:` of `release_guard` is what
        // closes the holder lock and forgets the primitive.
        let ids = SequenceIds::starting_after(0x5d70);
        let lease = acquire_guard(&git, &temp, &ids, &root, "w1", &request()).unwrap();
        let id = lease["lease_id"].as_str().unwrap().to_owned();
        std::fs::remove_file(&guard_file).unwrap();
        assert!(crate::state_io::guard_lock_is_ours(&id));
        release_guard(&git, &root, "w1", &lease).unwrap();
        assert!(!crate::state_io::guard_lock_is_ours(&id));
        assert!(!primitive_5_held(&id));
    }

    #[test]
    fn a_null_work_item_id_equals_an_absent_trailer_only() {
        assert!(id_matches(None, &Value::Null));
        assert!(!id_matches(Some("w1"), &Value::Null));
        assert!(id_matches(Some("w1"), &json!("w1")));
        assert!(!id_matches(None, &json!("w1")));
        assert!(!id_matches(Some("5"), &json!(5)));
        assert!(!id_matches(None, &json!(false)));
    }

    #[test]
    fn a_request_that_found_no_witness_file_gives_back_what_it_replaced() {
        let dir = TestDir::new("withdraw");
        init(&dir);
        let root = std::fs::canonicalize(&dir).unwrap();
        let (git, temp) = (SystemGit::default(), FixedRootTemp::new(&root));
        let path = b::amendment_witness_path(&git, &root, "w1").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // The lock itself would refuse while another test of this process holds one.
        let lock = b::lifecycle_lock_path(&git, &root, "w1").unwrap();
        let _held = crate::state_io::PrimitiveHeld::new("9", &path_text(&lock));
        let none = none_witness(&json!("w1"));
        let witness = |seq: i64, status: &str, previous: &Value| {
            let mut w = none.clone();
            w["amendment_seq"] = json!(seq);
            w["status"] = json!(status);
            w["amendment_base_commit"] = json!("0".repeat(40));
            w["request_projection_sha256"] = json!("1".repeat(64));
            w["requested_at"] = json!("t");
            w["previous"] = previous.clone();
            w
        };
        let mut resolved = witness(1, "RESOLVED", &Value::Null);
        resolved["resolved_at_plan_revision"] = json!(2);
        resolved["resolution_projection_sha256"] = json!("2".repeat(64));
        for (seq, previous, left) in [(1, &none, None), (2, &resolved, Some(&resolved))] {
            publish_amendment_witness(&git, &temp, &root, "w1", &witness(seq, "OPEN", previous))
                .unwrap();
            let opened = std::fs::read(&path).unwrap();
            // the file is no longer what the request wrote: it stays
            withdraw_opened_witness(&git, &temp, &root, "w1", b"{}", None).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), opened);
            withdraw_opened_witness(&git, &temp, &root, "w1", &opened, None).unwrap();
            let now = std::fs::read(&path).ok();
            let now = now.map(|raw| serde_json::from_slice::<Value>(&raw).unwrap());
            assert_eq!(now.as_ref(), left, "{seq}");
        }
    }

    #[test]
    fn rollback_with_a_non_str_key_is_refused_by_the_schema_or_named_out_of_domain() {
        let dir = TestDir::new("5d-rollback-keys");
        init(&dir);
        let root = std::fs::canonicalize(&dir).unwrap();
        let git = SystemGit::default();
        let temp = FixedRootTemp::new(".");
        // The pairs `[[1, 2]]` give `{1: 2}`: Python's schema check refuses it.
        let e =
            rollback_witness(&git, &temp, &root, "w1", &json!({"previous": [[1, 2]]})).unwrap_err();
        assert_eq!(e.class_name(), "AmendmentWitnessUnavailableError");
        // A valid witness that also carries an integer key is outside the domain.
        let previous = json!([
            ["schema_version", 1],
            ["work_item_id", "w1"],
            ["status", "NONE"],
            ["amendment_seq", 0],
            [7, 1]
        ]);
        let e =
            rollback_witness(&git, &temp, &root, "w1", &json!({"previous": previous})).unwrap_err();
        assert_eq!(e.class_name(), "TypeError");
        assert!(
            e.message().contains("outside the parity domain"),
            "{}",
            e.message()
        );
    }

    #[test]
    fn plan_outcome_git_calls_are_log_trailers_first_parent_then_head_then_the_first_parent_of_the_commit(
    ) {
        // workflow_state.py:3430-3470 over `discover_plan_approval_commit` (2279-2300).
        let git = crate::git::FakeGit::new();
        let ok = |s: &str| Ok(GitOutput::ok(s.as_bytes()));
        git.push(ok("c2\n"))
            .push(ok(
                "s\n\nWorkflow-Plan-Approval: rc\nWorkflow-Work-Item: w1\n",
            ))
            .push(ok("Workflow-Plan-Approval: rc\nWorkflow-Work-Item: w1\n"))
            .push(ok("c2\nc1\n"))
            .push(ok("pre\n"))
            .push(ok("c1\n"));
        let journal = json!({
            "work_item_id": "w1", "expected_review_content_id": "rc", "base_commit": "base",
            "pre_procedure_head": "c1"
        });
        let got = classify_plan_approval_outcome(&git, Path::new("/repo"), &journal).unwrap();
        assert_eq!(got, "COMMITTED");
        let calls = git.calls();
        let argv = |i: usize| calls[i].args.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(argv(0), ["log", "--format=%H", "base..HEAD"]);
        assert_eq!(argv(3), ["log", "--first-parent", "--format=%H", "HEAD"]);
        assert_eq!(argv(4), ["rev-parse", "HEAD"]);
        assert_eq!(argv(5), ["rev-parse", "c2^"]);
        assert_eq!(calls.len(), 6);
    }

    #[test]
    fn functional_evidence_walks_the_first_parent_chain_a_second_time() {
        // workflow_state.py:16354-16396: `_discover_trailer_commits` already calls
        // `_first_parent_commits_ordered(head)`; the lookup calls it again.
        let git = crate::git::FakeGit::new();
        let ok = |s: &str| Ok(GitOutput::ok(s.as_bytes()));
        git.push(ok("c1\n"))
            .push(ok(
                "s\n\nWorkflow-Functional-Checklist: w1/2/blob\nWorkflow-Work-Item: w1\n",
            ))
            .push(ok(
                "Workflow-Functional-Checklist: w1/2/blob\nWorkflow-Work-Item: w1\n",
            ))
            .push(ok("c1\nc0\n"))
            .push(ok("c1\nc0\n"));
        let got = discover_current_functional_checklist_evidence(
            &git,
            Path::new("/repo"),
            &json!("w1"),
            "base",
            "HEAD",
            &json!(2),
        )
        .unwrap();
        assert_eq!(got, Some(("c1".to_owned(), "blob".to_owned())));
        let calls = git.calls();
        assert_eq!(calls.len(), 5);
        assert_eq!(calls[3].args, calls[4].args);
    }

    #[test]
    fn interval_walk_asks_for_the_parents_then_the_trailers_then_the_changed_paths() {
        // workflow_state.py:15814-15900.
        let git = crate::git::FakeGit::new();
        let ok = |s: &str| Ok(GitOutput::ok(s.as_bytes()));
        git.push(ok("p\n"))
            .push(ok("subject\n"))
            .push(ok(""))
            .push(ok("p\n")) // `_commit_own_changed_paths`: the parent
            .push(ok("docs/a.md\0"));
        let classes = PathClasses {
            protected_paths: &[],
            protected_prefixes: &[],
            excluded_paths: &[],
            excluded_prefixes: &["docs/"],
        };
        let last = classify_generation_record_interval(
            &git,
            Path::new("/repo"),
            &json!("w1"),
            &json!(2),
            &["c1".to_owned()],
            &classes,
        )
        .unwrap();
        assert_eq!(last, None);
        let calls = git.calls();
        let argv = |i: usize| calls[i].args.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(argv(0), ["rev-parse", "c1^@"]);
        assert_eq!(argv(1), ["log", "-1", "--format=%B", "c1"]);
        assert_eq!(argv(2), ["interpret-trailers", "--parse"]);
        assert_eq!(argv(3), ["rev-parse", "c1^"]);
    }

    #[test]
    fn helper_formats_follow_python_f_strings() {
        assert_eq!(pair_text(&json!("w1"), &json!(2)), "w1/2");
        assert_eq!(pair_text(&json!(null), &json!(true)), "None/True");
        assert_eq!(pair_text(&json!([1, "a"]), &json!(null)), "[1, 'a']/None");
    }

    #[test]
    fn work_item_lookup_follows_dict_get() {
        let state = json!({"work_items": {"w1": {"x": 1}}});
        assert_eq!(
            work_item_of(&state, &json!("w1")).unwrap(),
            Some(json!({"x": 1}))
        );
        assert_eq!(work_item_of(&state, &json!(5)).unwrap(), None);
        assert_eq!(
            work_item_of(&state, &json!([1])).unwrap_err().message(),
            "cannot use 'list' as a dict key (unhashable type: 'list')"
        );
        assert_eq!(
            work_item_of(&json!({"work_items": [1]}), &json!("w1"))
                .unwrap_err()
                .message(),
            "'list' object has no attribute 'get'"
        );
        assert_eq!(
            work_item_of(&json!({"work_items": 0}), &json!("w1")).unwrap(),
            None
        );
    }

    #[test]
    fn registry_with_unowned_ids_of_mixed_types_is_ordered_by_document_position() {
        // DIV-HASH-SEED-ORDER: `write_registry_and_mapping` reaches the `sorted()` of the unowned
        // ids of `validate_registry_mapping_coverage`; a set holding a str and an int is
        // iterated in document order (Python's own order follows the hash seed).
        let registry = json!({"checkpoints": [{"id": "a"}, {"id": 5}]});
        let mapping = json!({"requirements": {}});
        let e = write_registry_and_mapping(
            &crate::git::FakeGit::new(),
            Path::new("/repo"),
            Path::new("r.json"),
            Path::new("m.json"),
            &registry,
            &mapping,
        )
        .unwrap_err();
        assert_eq!(
            (e.class_name(), e.message().as_str()),
            (
                "TypeError",
                "'<' not supported between instances of 'int' and 'str'"
            )
        );
    }
}
