//! The gate-policy commits, the adoption preview, the pull-request evidence transitions, the
//! floor command and the two repository-aware review-gate wrappers of `workflow_state.py` (port
//! step 5f, second half). Each function names its Python original and line (Workflow 2.29.19).
//!
//! The gate-policy reads are GP-1/GP-2/GP-3's (`crate::gate_policy*`), run with the caller's
//! [`GpCache`] in a [`Gp`] context; where the Python calls `gate_policy.clear_caches()` the cache
//! is cleared. `gh` runs only through the forge slice's `query_forge_pr_facts`, with the
//! caller's [`GhRunner`] and resolver (the Python's `run=` and `resolve=`). The floor command
//! reads the clock through the [`Clock`] seam when no `now` is given.
//!
//! [`NativeReviewGateStatus`] is the production [`ReviewGateStatusSeam`] of GP-3's
//! `evaluate_gate`: `plan_approval_gate_status` and `technical_approval_gate_status`, native.
//!
//! Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5f".

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::clock::Clock;
use crate::constants::{
    DEFAULT_STATE_PATH, GATE_POLICY_ADOPTION_KEY, GATE_POLICY_ADOPTION_SCOPE,
    GATE_POLICY_ADOPTION_TRAILER, GATE_POLICY_FLOOR_KEY, GATE_POLICY_FLOOR_SCOPE,
    GATE_POLICY_FLOOR_TRAILER, TWO_STAGE_PLAN_REVIEW_VERSIONS,
};
use crate::errors::{is_a, Attr, WorkflowError};
use crate::feedback::parse_review_feedback_binding_fields;
use crate::fingerprint_constants::MANIFEST_FILENAME;
use crate::fingerprint_git::{
    assert_local_generation_matches, load_implementation_stage_classification,
};
use crate::fingerprint_io::resolve_bundle_dir;
use crate::fingerprint_manifest::compute_bundle_id;
use crate::fingerprint_worktree::compute_review_content_id_plan_stage_for_work_item;
use crate::forge::{query_forge_pr_facts, Forge, GhRunner, Resolve};
use crate::gate_policy::{
    adoption_merge_notice, base_resolved, effective_floor_of, floor_record_errors, floor_resolved,
    loosened_fields, resolve_policy, stricter, tightened_fields,
};
use crate::gate_policy_constants::{CONFIRMATION_DIGEST_CHARS, POLICY_PATH, REOPENABLE_PHASES};
use crate::gate_policy_evidence::{
    gate_evidence_of, is_retired_legacy_item, pr_query_trigger, requires_pr_approved,
};
use crate::gate_policy_evidence_git::{
    actionable_pr_keys, anchor_of, pr_approved_requirements, store_workflow_pr_fact,
    NativeGatePolicy, ReviewGateStatusSeam,
};
use crate::gate_policy_history::{
    assert_gate_policy_fields_unchanged_or_tightened, committed_gp, effective_policy, head_commit,
    history, read_policy_file, record_gate_policy_floor, verify_gate_policy_provenance,
    virtual_floor, working_file_differs_from_head, Gp, GpCache,
};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_state::{read_json_at_commit_or_empty, Scope};
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5c_claims::acceptance_cli_context;
use crate::git_transitions_5e_claims::Stash;
use crate::git_transitions_5e_lifecycle::{get_v, obj, sv};
use crate::git_transitions_5f::{
    artifacts_of, implementation_provenance_interval_reachable, naming, vid, with_classes,
};
use crate::pure_state::adoption::{gate_policy_adoption_lowering, open_bundles_staled_by_adoption};
use crate::pure_state::approval::approval_review_content_id;
use crate::pure_state::file_digests::state_file_digest;
use crate::pure_state::gate_reach::{
    approval_gate_reachable, gate_status, is_technical_review_block_pinned,
    technical_approval_gate_reachable, TechnicalGateInputs,
};
use crate::pure_state::reopen::reopen_work_item;
use crate::pure_state::review_bundles::{
    assert_plan_review_bundle_bound, read_review_feedback, ReviewIo, WorktreeContent,
};
use crate::pure_state::validate_leaf::normalize_plan_review_stages;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::dumps::{dumps_compact_sorted, dumps_indent2_sorted};
use crate::pyfmt::ops::{py_get, py_in, py_key, py_subscript, Hashing};
use crate::pyfmt::os::{path_text, py_join};
use crate::pyfmt::{py_eq, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_truthy};
use crate::state_io::{state_transaction, TxOptions};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

/// `_load_json(repo_root / DEFAULT_STATE_PATH) or {}`.
fn state_or_empty(repo_root: &Path) -> R<Value> {
    Ok(
        match load_json(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))? {
            Some(v) if py_truthy(&v) => v,
            _ => Value::Object(Map::new()),
        },
    )
}

/// `sorted(<set of str>)` as Python's list display.
fn sorted_repr<'a>(items: impl IntoIterator<Item = &'a str>) -> String {
    let mut v: Vec<String> = items.into_iter().map(str::to_owned).collect();
    v.sort();
    v.dedup();
    py_repr_list(&v)
}

/// A digest's first `n` characters (`digest[:n]`).
fn prefix(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// `dict.get(key)` of a decoded key: an unhashable key is the `TypeError`, a non-str key is
/// never in a decoded dict, a non-dict is the `AttributeError`.
fn get_by(container: &Value, key: &Value) -> R<Value> {
    py_get(container, "")?;
    py_key(key, Hashing::DictKey)?;
    Ok(match key {
        Value::String(k) => container.get(k.as_str()).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

// ---------------------------------------------------------------------------------------------
// the two commit validators
// ---------------------------------------------------------------------------------------------

/// `validate_gate_policy_adoption_commit(repo_root, commit)` (workflow_state.py:20904): the
/// commit changes only the state file, exactly the two adoption keys, keeps every gate-policy
/// field unchanged or tightened, resets the floor to the adopted policy, and carries the adoption
/// trailer.
pub fn validate_gate_policy_adoption_commit(cx: Gp<'_>, repo_root: &Path, commit: &str) -> R<()> {
    let malformed = |m: String| wf("MalformedGatePolicyAdoptionCommitError", m);
    let changed_paths = b::commit_own_changed_paths(cx.git, repo_root, commit)?;
    if changed_paths.len() != 1 || !changed_paths.contains(DEFAULT_STATE_PATH) {
        return Err(malformed(format!(
            "{commit} is a gate-policy adoption commit but touches {}, not exactly {{{}}}",
            sorted_repr(changed_paths.iter().map(String::as_str)),
            py_repr_str(DEFAULT_STATE_PATH)
        )));
    }
    let (changed, _before, after) = t::commit_top_level_diff(cx.git, repo_root, commit)?;
    if !same_key_set(&changed, GATE_POLICY_ADOPTION_SCOPE) {
        return Err(malformed(format!(
            "{commit}'s state diff changes {}, not exactly the two top-level keys {}",
            sorted_values_repr(&changed)?,
            sorted_repr(GATE_POLICY_ADOPTION_SCOPE.iter().copied())
        )));
    }
    let adoption = py_subscript(&after, GATE_POLICY_ADOPTION_KEY)?;
    if let Err(e) = assert_gate_policy_fields_unchanged_or_tightened(cx, repo_root, &sv(commit)) {
        if is_a(e.class_name(), "GatePolicyFieldsChangedError") {
            return Err(malformed(format!("{commit}: {}", e.message())));
        }
        return Err(e);
    }
    let resolved = resolve_policy(py_subscript(adoption, "policy")?)?;
    let floor = py_subscript(&after, GATE_POLICY_FLOOR_KEY)?;
    if !py_eq(&get_v(floor, "policy")?, &resolved) {
        return Err(malformed(format!(
            "{commit}'s gate_policy_floor is not the adopted policy's resolved form (the reset)"
        )));
    }
    let trailers = crate::trailers::commit_trailers(cx.git, repo_root, commit)?;
    let trailer = trailers
        .get(GATE_POLICY_ADOPTION_TRAILER)
        .map_or(Value::Null, sv);
    if !py_eq(&trailer, py_subscript(adoption, "sha256")?) {
        return Err(malformed(format!(
            "{commit} carries {GATE_POLICY_ADOPTION_TRAILER}: {}, not the adoption's sha256 {}",
            py_repr_value(&trailer),
            py_repr_value(py_subscript(adoption, "sha256")?)
        )));
    }
    Ok(())
}

/// `set(changed) == set(scope)` for the top-level keys a diff reports.
fn same_key_set(changed: &[Value], scope: &[&str]) -> bool {
    changed
        .iter()
        .all(|k| scope.iter().any(|s| py_eq(k, &sv(s))))
        && scope
            .iter()
            .all(|s| changed.iter().any(|k| py_eq(k, &sv(s))))
}

/// `sorted(changed)` of the diff's keys, as Python's list display.
fn sorted_values_repr(changed: &[Value]) -> R<String> {
    Ok(py_repr_value(&Value::Array(crate::pyfmt::ops::py_sorted(
        changed,
    )?)))
}

/// `validate_gate_policy_floor_commit(repo_root, commit)` (workflow_state.py:20942): the commit
/// changes only the state file and only `gate_policy_floor`, keeps every gate-policy field
/// unchanged or tightened, and carries the floor trailer with the floor's digest.
pub fn validate_gate_policy_floor_commit(cx: Gp<'_>, repo_root: &Path, commit: &str) -> R<()> {
    let malformed = |m: String| wf("MalformedGatePolicyFloorCommitError", m);
    let changed_paths = b::commit_own_changed_paths(cx.git, repo_root, commit)?;
    if changed_paths.len() != 1 || !changed_paths.contains(DEFAULT_STATE_PATH) {
        return Err(malformed(format!(
            "{commit} is a gate-policy floor commit but touches {}, not exactly {{{}}}",
            sorted_repr(changed_paths.iter().map(String::as_str)),
            py_repr_str(DEFAULT_STATE_PATH)
        )));
    }
    let (changed, _before, after) = t::commit_top_level_diff(cx.git, repo_root, commit)?;
    if !same_key_set(&changed, GATE_POLICY_FLOOR_SCOPE) {
        return Err(malformed(format!(
            "{commit}'s state diff changes {}, not exactly {}",
            sorted_values_repr(&changed)?,
            sorted_repr(GATE_POLICY_FLOOR_SCOPE.iter().copied())
        )));
    }
    if let Err(e) = assert_gate_policy_fields_unchanged_or_tightened(cx, repo_root, &sv(commit)) {
        if is_a(e.class_name(), "GatePolicyFieldsChangedError") {
            return Err(malformed(format!("{commit}: {}", e.message())));
        }
        return Err(e);
    }
    let trailers = crate::trailers::commit_trailers(cx.git, repo_root, commit)?;
    let trailer = trailers
        .get(GATE_POLICY_FLOOR_TRAILER)
        .map_or(Value::Null, sv);
    let digest = py_subscript(py_subscript(&after, GATE_POLICY_FLOOR_KEY)?, "digest")?;
    if !py_eq(&trailer, digest) {
        return Err(malformed(format!(
            "{commit} carries {GATE_POLICY_FLOOR_TRAILER}: {}, not the floor's digest {}",
            py_repr_value(&trailer),
            py_repr_value(digest)
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the floor commits
// ---------------------------------------------------------------------------------------------

/// `git diff --cached --name-only` is empty (`not _run(...).strip()`).
fn nothing_staged(git: &dyn GitRunner, repo_root: &Path) -> R<bool> {
    let out = run_text(
        git,
        &["git", "diff", "--cached", "--name-only"],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(crate::pyfmt::py_strip(&out).is_empty())
}

/// `str(value[:12])` as the f-string formats it: a `str` or a list is sliced, a dict is the
/// `KeyError` of the slice key, any other value is not subscriptable.
pub(crate) fn slice12(value: &Value) -> R<String> {
    match value {
        Value::String(s) => Ok(prefix(s, 12)),
        Value::Array(items) => Ok(py_str_value(&Value::Array(
            items.iter().take(12).cloned().collect(),
        ))),
        Value::Object(_) => Err(Error::builtin("KeyError", "slice(None, 12, None)")),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "'{}' object is not subscriptable",
                crate::pyfmt::py_type_name(other)
            ),
        )),
    }
}

/// The floor commit itself (its `git commit` run by `commit`, given the argv), its validation and
/// `clear_caches()`.
fn commit_floor_with(
    cx: Gp<'_>,
    repo_root: &Path,
    floor: &Value,
    commit: impl FnOnce(&[String]) -> R<String>,
) -> R<String> {
    let digest = py_subscript(floor, "digest")?;
    let subject = format!("chore: record gate policy floor {}", slice12(digest)?);
    let trailer = format!("{GATE_POLICY_FLOOR_TRAILER}: {}", py_str_value(digest));
    let argv: Vec<String> = ["git", "commit", "-q", "-m", &subject, "-m", &trailer]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let commit = commit(&argv)?;
    validate_gate_policy_floor_commit(cx, repo_root, &commit)?;
    cx.cache.clear();
    Ok(commit)
}

/// [`commit_floor_with`], running `git commit` directly.
fn commit_floor(cx: Gp<'_>, repo_root: &Path, floor: &Value) -> R<String> {
    commit_floor_with(cx, repo_root, floor, |argv| {
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        run_text(cx.git, &refs, repo_root, GitEnv::Inherit)?;
        t::head_sha(cx.git, repo_root)
    })
}

fn floor_scope() -> Scope {
    Scope::TopLevel(
        GATE_POLICY_FLOOR_SCOPE
            .iter()
            .map(|s| s.to_string())
            .collect(),
    )
}

/// `commit_gate_policy_floor(repo_root, now=...)` (workflow_state.py:21163): records the
/// virtual floor (when it differs) in one `state_transaction` and commits exactly that write;
/// `None` when nothing is new or a concurrent writer committed the same floor first.
pub fn commit_gate_policy_floor(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    repo_root: &Path,
    now: &Value,
) -> R<Option<String>> {
    commit_gate_policy_floor_with(
        cx,
        repo_root,
        now,
        |mutator| {
            let stash = Stash::default();
            state_transaction(
                repo_root,
                |state: &mut Value| mutator(state).map_err(|e| stash.lower(e)),
                TxOptions::default(),
                temp,
            )
            .map_err(|w| stash.raise(w))
        },
        |argv| {
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            run_text(cx.git, &refs, repo_root, GitEnv::Inherit)?;
            t::head_sha(cx.git, repo_root)
        },
    )
}

/// The body of [`commit_gate_policy_floor`], with its two side effects handed in: `publish` runs
/// the one `state_transaction` (the step runner's is `Txn::publish_for_commit`, which also arms
/// OQ2's restore) and `commit` runs the `git commit` argv and answers the new `HEAD`. The step
/// subcommand `policy floor-commit` and the ported function share this one body.
pub fn commit_gate_policy_floor_with(
    cx: Gp<'_>,
    repo_root: &Path,
    now: &Value,
    publish: impl FnOnce(&mut dyn FnMut(&mut Value) -> R<Value>) -> R<Value>,
    commit: impl FnOnce(&[String]) -> R<String>,
) -> R<Option<String>> {
    let current = state_or_empty(repo_root)?;
    if record_gate_policy_floor(cx, repo_root, &current, now)?.is_none() {
        return Ok(None);
    }
    t::assert_index_clean_apart_from_state(cx.git, repo_root)?;
    let new_state = publish(&mut |state: &mut Value| match record_gate_policy_floor(
        cx, repo_root, state, now,
    )? {
        Some(v) => Ok(v),
        None => Ok(state.clone()),
    })?;
    let floor = py_subscript(&new_state, GATE_POLICY_FLOOR_KEY)?.clone();
    t::stage_state_for_commit(cx.git, repo_root, &floor_scope())?;
    if nothing_staged(cx.git, repo_root)? {
        return Ok(None);
    }
    Ok(Some(commit_floor_with(cx, repo_root, &floor, commit)?))
}

fn recovery_refused(code: &str, detail: &str) -> Error {
    Error::Workflow(WorkflowError::floor_recovery_refused(code, detail))
}

/// `commit_pending_gate_policy_floor(repo_root)` (workflow_state.py:21201): commits a floor a
/// previous run recorded in the working state but did not commit, after proving it is the floor
/// the Workflow computes and not looser than `HEAD`'s; `FloorRecoveryRefusedError` otherwise.
pub fn commit_pending_gate_policy_floor(cx: Gp<'_>, repo_root: &Path) -> R<Option<String>> {
    let working = load_json(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))?;
    let floor = match &working {
        Some(w @ Value::Object(_)) => get_v(w, GATE_POLICY_FLOOR_KEY)?,
        _ => Value::Null,
    };
    if floor.is_null() {
        return Ok(None);
    }
    let provenance = verify_gate_policy_provenance(cx, repo_root, &Value::Null)?;
    if !py_truthy(py_subscript(&provenance, "ok")?) {
        return Err(recovery_refused(
            "floor_provenance_failed",
            "the gate-policy provenance fails at HEAD; a floor commit on a broken chain is not \
             repaired by another commit",
        ));
    }
    let errors = floor_record_errors(&floor)?;
    if !errors.is_empty() {
        return Err(recovery_refused("floor_record_invalid", &errors.join("; ")));
    }
    let h = history(cx, repo_root, &Value::Null)?;
    let (adoption, committed) = committed_gp(cx, h.as_deref())?;
    let working = working.unwrap_or(Value::Null);
    let (virtual_policy, _observed) = virtual_floor(
        cx,
        repo_root,
        &working,
        h.as_deref(),
        &base_resolved(&adoption)?,
        true,
    )?;
    let policy = py_subscript(&floor, "policy")?;
    if !py_eq(&virtual_policy.unwrap_or(Value::Null), policy) {
        return Err(recovery_refused(
            "floor_not_virtual",
            "the working gate_policy_floor is not the floor the Workflow computes",
        ));
    }
    if !py_eq(
        &stricter(&effective_floor_of(&adoption, &committed)?, policy)?,
        policy,
    ) {
        return Err(recovery_refused(
            "floor_looser_than_head",
            "the working gate_policy_floor is looser than HEAD's effective floor",
        ));
    }
    if py_eq(&floor_resolved(&committed).unwrap_or(Value::Null), policy) {
        return Ok(None);
    }
    t::assert_index_clean_apart_from_state(cx.git, repo_root)?;
    t::stage_state_for_commit(cx.git, repo_root, &floor_scope())?;
    if nothing_staged(cx.git, repo_root)? {
        return Ok(None);
    }
    Ok(Some(commit_floor(cx, repo_root, &floor)?))
}

// ---------------------------------------------------------------------------------------------
// the adoption preview
// ---------------------------------------------------------------------------------------------

fn file_refused(class: &str, message: String, errors: &Value) -> Error {
    let mut w = WorkflowError::new(class, message);
    let listed = match errors {
        Value::Array(items) => items.iter().map(py_str_value).collect(),
        _ => Vec::new(),
    };
    w.set_attr("errors", Attr::StrList(listed));
    Error::Workflow(w)
}

/// `gate_policy_adoption_preview(repo_root)` (workflow_state.py:21271): what adopting the
/// committed `GATE_POLICY.json` would change, without writing anything.
pub fn gate_policy_adoption_preview(cx: Gp<'_>, repo_root: &Path) -> R<Value> {
    let file_info = read_policy_file(repo_root)?;
    let none = Value::Array(Vec::new());
    if !py_truthy(py_subscript(&file_info, "present")?) {
        return Err(file_refused(
            "GatePolicyFileInvalidError",
            format!("{POLICY_PATH} does not exist; there is nothing to adopt"),
            &none,
        ));
    }
    if !py_truthy(py_subscript(&file_info, "valid")?) {
        return Err(file_refused(
            "GatePolicyFileInvalidError",
            format!("{POLICY_PATH} is invalid and cannot be adopted"),
            py_subscript(&file_info, "errors")?,
        ));
    }
    if working_file_differs_from_head(cx, repo_root)? {
        return Err(file_refused(
            "GatePolicyFileUncommittedError",
            format!(
                "{POLICY_PATH} differs from HEAD's copy; the adoption commit stages only \
                 {DEFAULT_STATE_PATH}, so an uncommitted file would be reported as adopted while \
                 the committed policy stayed in force. Commit the file, then run \
                 /adopt-gate-policy. Nothing was written"
            ),
            &none,
        ));
    }
    let state = state_or_empty(repo_root)?;
    let before = effective_policy(cx, repo_root, &state, true)?;
    let adopted = py_subscript(&file_info, "resolved")?.clone();
    let committed_adoption = if head_commit(cx, repo_root, &sv("HEAD"))?.is_some() {
        read_json_at_commit_or_empty(cx.git, repo_root, "HEAD", DEFAULT_STATE_PATH)?
    } else {
        Value::Object(Map::new())
    };
    let lowered = gate_policy_adoption_lowering(
        &get_v(&committed_adoption, GATE_POLICY_ADOPTION_KEY)?,
        &get_v(&committed_adoption, GATE_POLICY_FLOOR_KEY)?,
        py_subscript(&file_info, "policy")?,
    )?;
    let digest = py_subscript(&file_info, "sha256")?.clone();
    let digest_prefix = prefix(&py_str_value(&digest), CONFIRMATION_DIGEST_CHARS as usize);
    let before_policy = py_subscript(&before, "policy")?;
    let current = obj(vec![
        ("source", py_subscript(&before, "source")?.clone()),
        ("policy", before_policy.clone()),
        ("digest", py_subscript(&before, "digest")?.clone()),
    ]);
    let loosened = loosened_fields(before_policy, &adopted)?;
    let tightened = tightened_fields(before_policy, &adopted)?;
    let strs = |v: Vec<String>| Value::Array(v.into_iter().map(Value::String).collect());
    let floor_before = py_subscript(&before, "floor")?.clone();
    let stales = Value::Array(open_bundles_staled_by_adoption(&state)?);
    let provenance_ok = py_subscript(py_subscript(&before, "provenance")?, "ok")?.clone();
    let merge = py_subscript(&before, "adoption_merge")?.clone();
    let notice = if merge.is_null() {
        Value::Null
    } else {
        sv(&adoption_merge_notice(&merge)?)
    };
    Ok(obj(vec![
        ("digest", digest),
        ("digest_prefix", sv(&digest_prefix)),
        ("policy", py_subscript(&file_info, "policy")?.clone()),
        ("resolved", adopted.clone()),
        ("current", current),
        ("loosened", strs(loosened)),
        ("tightened", strs(tightened)),
        ("lowered", strs(lowered)),
        ("floor_reset_to", adopted),
        ("floor_before", floor_before),
        ("stales", stales),
        ("provenance_ok", provenance_ok),
        ("adoption_merge", merge),
        ("adoption_merge_notice", notice),
    ]))
}

// ---------------------------------------------------------------------------------------------
// the pull-request evidence transitions
// ---------------------------------------------------------------------------------------------

/// The forge access of the three pull-request transitions: the forge context, the `run` (the
/// Python's `run=` or `_default_run`) and the `resolve=` override.
#[derive(Clone, Copy)]
pub struct PrForge<'a> {
    pub forge: &'a Forge<'a>,
    pub run: &'a dyn GhRunner,
    pub resolve: Option<Resolve<'a>>,
}

fn undecidable(work_item_id: &Value) -> Error {
    wf(
        "ForgeUndecidableError",
        format!(
            "{}: no anchor commit (no technical approval and no reviewed implementation head)",
            py_str_value(work_item_id)
        ),
    )
}

/// `query_and_store_pr_fact(repo_root, work_item_id, now=..., run_ref=None, run=None,
/// resolve=None)` (workflow_state.py:21605): queries the forge at the item's anchor commit and
/// stores the derived fact, in one state transaction; returns the stored-fact result.
pub fn query_and_store_pr_fact(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    pr: PrForge<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    now: &Value,
    run_ref: &Value,
) -> R<Value> {
    let stash = Stash::default();
    let captured = crate::claims_io::record_gate_evidence(
        repo_root,
        |state: &mut Value| {
            let attempt = (|| -> R<(Value, Map<String, Value>)> {
                let work_item = py_getitem(py_subscript(state, "work_items")?, work_item_id)?;
                let Some(anchor) = anchor_of(cx, repo_root, work_item_id, &work_item)? else {
                    return Err(undecidable(work_item_id));
                };
                let query = query_forge_pr_facts(
                    pr.forge,
                    repo_root,
                    py_subscript(&anchor, "commit")?,
                    pr.run,
                    pr.resolve,
                )?;
                let (new_state, result) = store_workflow_pr_fact(
                    cx,
                    repo_root,
                    state,
                    work_item_id,
                    &query,
                    now,
                    run_ref,
                )?;
                let Value::Object(result) = result else {
                    unreachable!("store_workflow_pr_fact answers a dict")
                };
                Ok((new_state, result))
            })();
            attempt.map_err(|e| stash.lower(e))
        },
        temp,
    )
    .map_err(|w| stash.raise(w))?;
    Ok(Value::Object(captured))
}

/// `assert_human_acceptance_pr_approved(repo_root, work_item_id, now=..., run_ref=None, run=None,
/// resolve=None)` (workflow_state.py:21780): under `requires_pr_approved`, refreshes the fact and
/// requires an approved pull request; returns the requirements (`None` when not required).
pub fn assert_human_acceptance_pr_approved(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    pr: PrForge<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    now: &Value,
    run_ref: &Value,
) -> R<Option<Vec<Value>>> {
    let state = state_or_empty(repo_root)?;
    if !requires_pr_approved(&effective_policy(cx, repo_root, &state, false)?)? {
        return Ok(None);
    }
    query_and_store_pr_fact(cx, temp, pr, repo_root, work_item_id, now, run_ref)?;
    let state = state_or_empty(repo_root)?;
    let requirements = pr_approved_requirements(cx, repo_root, &state, work_item_id)?;
    let mut unmet = Vec::new();
    for r in &requirements {
        if !py_truthy(py_subscript(r, "met")?) {
            unmet.push(format!(
                "{}: {}",
                py_str_value(py_subscript(r, "id")?),
                py_str_value(py_subscript(r, "detail")?)
            ));
        }
    }
    if !unmet.is_empty() {
        return Err(wf(
            "PullRequestNotApprovedError",
            format!(
                "{}: requires_pr_approved is set and the pull request is not approved; unmet: {}",
                py_str_value(work_item_id),
                py_repr_list(&unmet)
            ),
        ));
    }
    Ok(Some(requirements))
}

/// `begin_pr_review(repo_root, work_item_id, now=..., run_ref=None, run=None, resolve=None)`
/// (workflow_state.py:21976): `/apply-pr-review`'s entry, in one state transaction: reopen for a
/// stored actionable fact, or query the forge and reopen for the fresh one; returns the outcome
/// `{result, phase, cause, key, reopened[, refused]}`.
pub fn begin_pr_review(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    pr: PrForge<'_>,
    repo_root: &Path,
    work_item_id: &Value,
    now: &Value,
    run_ref: &Value,
) -> R<Value> {
    let outcome: RefCell<Map<String, Value>> = RefCell::new(Map::new());
    let seam = NativeGatePolicy { cx };
    let result = |name: &Value, state: Value, extra: Vec<(&str, Value)>| -> R<Value> {
        let phase = py_subscript(
            &py_getitem(py_subscript(&state, "work_items")?, work_item_id)?,
            "phase",
        )?
        .clone();
        let mut o = outcome.borrow_mut();
        o.insert("result".into(), name.clone());
        o.insert("phase".into(), phase);
        for (k, v) in extra {
            o.insert(k.into(), v);
        }
        Ok(state)
    };
    let key_of = |c: &Value| -> R<Value> { Ok(py_subscript(c, "key")?.clone()) };
    let cause_of = |c: &Value| -> R<Value> { Ok(py_subscript(c, "cause")?.clone()) };
    let mutator = |state: &Value| -> R<Value> {
        let work_item = get_by(py_subscript(state, "work_items")?, work_item_id)?;
        if !work_item.is_object() {
            return Err(Error::Workflow(WorkflowError::evidence_refused(
                "reopen_unknown_work_item",
                format!("{} names no work item", py_repr_value(work_item_id)),
            )));
        }
        let phase = py_subscript(&work_item, "phase")?.clone();
        let phase_key = py_key(&phase, Hashing::SetElement)?;
        if !REOPENABLE_PHASES
            .iter()
            .any(|p| py_key(&sv(p), Hashing::SetElement).ok() == Some(phase_key.clone()))
        {
            return Err(Error::Workflow(WorkflowError::evidence_refused(
                "reopen_phase_illegal",
                format!(
                    "{}: /apply-pr-review runs only from {}, not {}",
                    py_str_value(work_item_id),
                    sorted_repr(REOPENABLE_PHASES.iter().copied()),
                    py_repr_value(&phase)
                ),
            )));
        }
        if is_retired_legacy_item(&work_item) {
            return Err(Error::Workflow(WorkflowError::evidence_refused(
                "reopen_retired_legacy_item",
                format!(
                    "{}: a retired legacy item is closed by design; start a new work item for \
                     further work",
                    py_str_value(work_item_id)
                ),
            )));
        }
        let policy =
            py_subscript(&effective_policy(cx, repo_root, state, false)?, "policy")?.clone();
        let trigger = pr_query_trigger(state, work_item_id, &policy)?;
        let stored = actionable_pr_keys(cx, repo_root, state, work_item_id, &policy)?;
        let awaiting_functional = py_eq(&phase, &sv("AWAITING_FUNCTIONAL_REVIEW"));
        let no = Value::Bool(false);
        if awaiting_functional && !trigger {
            let Some(candidate) = stored.first() else {
                return result(
                    &sv("nothing_to_apply"),
                    state.clone(),
                    vec![
                        ("cause", Value::Null),
                        ("key", Value::Null),
                        ("reopened", no),
                    ],
                );
            };
            let evidence = gate_evidence_of(&work_item)?;
            let reopened_for = py_subscript(py_subscript(&evidence, "pr_keys")?, "reopened_for")?;
            if py_in(&key_of(candidate)?, reopened_for)? {
                return result(
                    &sv("already_reopened"),
                    state.clone(),
                    vec![
                        ("cause", cause_of(candidate)?),
                        ("key", key_of(candidate)?),
                        ("reopened", no),
                    ],
                );
            }
            let new_state = reopen_work_item(
                cx,
                &seam,
                state,
                work_item_id,
                &cause_of(candidate)?,
                py_subscript(&evidence, "pr")?,
                now,
                repo_root,
            )?;
            return result(
                &sv("reopened"),
                new_state,
                vec![
                    ("cause", cause_of(candidate)?),
                    ("key", key_of(candidate)?),
                    ("reopened", Value::Bool(true)),
                ],
            );
        }
        let stored_key = stored.first().cloned();
        let Some(anchor) = anchor_of(cx, repo_root, work_item_id, &work_item)? else {
            return Err(undecidable(work_item_id));
        };
        let query = query_forge_pr_facts(
            pr.forge,
            repo_root,
            py_subscript(&anchor, "commit")?,
            pr.run,
            pr.resolve,
        )?;
        let (with_fact, stored_fact) =
            store_workflow_pr_fact(cx, repo_root, state, work_item_id, &query, now, run_ref)?;
        let fact = py_subscript(&stored_fact, "fact")?;
        let fresh = actionable_pr_keys(cx, repo_root, &with_fact, work_item_id, &policy)?;
        if py_eq(&get_v(fact, "state")?, &sv("merged")) {
            if let Some(stored_key) = &stored_key {
                return result(
                    &sv("pr_merged"),
                    with_fact,
                    vec![
                        ("cause", Value::Null),
                        ("key", key_of(stored_key)?),
                        ("reopened", no),
                    ],
                );
            }
        }
        let superseded = match (&stored_key, fresh.first()) {
            (_, None) => true,
            (Some(s), Some(f)) if !trigger => !py_eq(&key_of(f)?, &key_of(s)?),
            _ => false,
        };
        if superseded {
            let (name, key) = match &stored_key {
                Some(s) => ("pr_fact_superseded", key_of(s)?),
                None => ("pr_fact_refreshed", Value::Null),
            };
            return result(
                &sv(name),
                with_fact,
                vec![("cause", Value::Null), ("key", key), ("reopened", no)],
            );
        }
        // `next(c for c in fresh if c["key"] == stored_key["key"])` is `fresh[0]`: the branch
        // above returned unless `fresh[0]["key"] == stored_key["key"]`.
        let chosen = fresh.first().expect("not superseded").clone();
        let evidence = gate_evidence_of(&py_getitem(
            py_subscript(&with_fact, "work_items")?,
            work_item_id,
        )?)?;
        let reopened_for = py_subscript(py_subscript(&evidence, "pr_keys")?, "reopened_for")?;
        if awaiting_functional && py_in(&key_of(&chosen)?, reopened_for)? {
            return result(
                &sv("already_reopened"),
                with_fact,
                vec![
                    ("cause", cause_of(&chosen)?),
                    ("key", key_of(&chosen)?),
                    ("reopened", no),
                ],
            );
        }
        match reopen_work_item(
            cx,
            &seam,
            &with_fact,
            work_item_id,
            &cause_of(&chosen)?,
            py_subscript(&evidence, "pr")?,
            now,
            repo_root,
        ) {
            Ok(reopened) => result(
                &sv("reopened"),
                reopened,
                vec![
                    ("cause", cause_of(&chosen)?),
                    ("key", key_of(&chosen)?),
                    ("reopened", Value::Bool(true)),
                ],
            ),
            Err(Error::Workflow(w)) if is_a(w.class(), "EvidenceRefusedError") => {
                let code = match w.attr("code") {
                    Some(Attr::Str(c)) => sv(c),
                    _ => Value::Null,
                };
                result(
                    &code,
                    with_fact,
                    vec![
                        ("cause", cause_of(&chosen)?),
                        ("key", key_of(&chosen)?),
                        ("reopened", no),
                        ("refused", Value::Bool(true)),
                    ],
                )
            }
            Err(e) => Err(e),
        }
    };
    let stash = Stash::default();
    state_transaction(
        repo_root,
        |state: &mut Value| mutator(state).map_err(|e| stash.lower(e)),
        TxOptions::default(),
        temp,
    )
    .map_err(|w| stash.raise(w))?;
    Ok(Value::Object(outcome.into_inner()))
}

// ---------------------------------------------------------------------------------------------
// the floor command
// ---------------------------------------------------------------------------------------------

/// `_commit_gate_policy_floor_cli(work_item_id, now=None)` (workflow_state.py:20633): the
/// `--commit-gate-policy-floor` command run in `cwd`; `(exit code, stdout)`. `now` is the
/// Python's callable's answer, else the [`Clock`]'s stamp.
pub fn commit_gate_policy_floor_cli(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    clock: &dyn Clock,
    cwd: &Path,
    work_item_id: &Value,
    now: Option<&str>,
) -> R<(i32, String)> {
    let mut repo_root: Option<PathBuf> = None;
    let mut head_before: Option<String> = None;
    let mut state_before: Option<Option<String>> = None;
    let attempt = (|| -> R<(Option<String>, bool)> {
        let (root, state) = acceptance_cli_context(cx.git, cwd, work_item_id)?;
        repo_root = Some(root.clone());
        head_before = b::head_sha_or_none(cx.git, Some(&root));
        state_before = Some(state_file_digest(&root)?);
        let item = py_getitem(py_subscript(&state, "work_items")?, work_item_id)?;
        let phase = get_v(&item, "phase")?;
        if !py_eq(&phase, &sv("MILESTONE_COMPLETE")) {
            return Err(Error::Workflow(WorkflowError::floor_commit_preflight(
                "work_item_not_complete",
                format!(
                    "{} is at phase {}; the floor is committed after the completion commit \
                     (MILESTONE_COMPLETE)",
                    py_str_value(work_item_id),
                    py_repr_value(&phase)
                ),
            )));
        }
        let mut head_item = Value::Null;
        if head_before.is_some() {
            let at_head = read_json_at_commit_or_empty(cx.git, &root, "HEAD", DEFAULT_STATE_PATH)?;
            let items = match py_get(&at_head, "work_items")? {
                Some(v) => v.clone(),
                None => Value::Object(Map::new()),
            };
            head_item = get_by(&items, work_item_id)?;
        }
        if !py_eq(&head_item, &item) {
            return Err(Error::Workflow(WorkflowError::floor_commit_preflight(
                "completion_not_committed",
                format!(
                    "HEAD does not hold {}'s completed copy; commit the completion first (step 4)",
                    py_str_value(work_item_id)
                ),
            )));
        }
        let stamp = match now {
            Some(n) => n.to_owned(),
            None => clock.utc_now_stamp(),
        };
        let mut commit = commit_gate_policy_floor(cx, temp, &root, &sv(&stamp))?;
        let mut recovered = false;
        if commit.is_none() {
            commit = commit_pending_gate_policy_floor(cx, &root)?;
            recovered = commit.is_some();
        }
        Ok((commit, recovered))
    })();
    match attempt {
        Ok((commit, recovered)) => {
            let body = obj(vec![
                ("commit", commit.as_deref().map_or(Value::Null, sv)),
                ("recovered", Value::Bool(recovered)),
            ]);
            Ok((0, format!("{}\n", dumps_indent2_sorted(&body)?)))
        }
        Err(e) => {
            let (name, message, code) = match &e {
                Error::Workflow(w) if w.class() == "_AcceptanceCliRefusal" => {
                    let name = match w.attr("name") {
                        Some(Attr::Str(s)) => s.clone(),
                        _ => w.class().to_owned(),
                    };
                    (name, w.message().to_owned(), None)
                }
                Error::Workflow(w) => {
                    let code = match w.attr("code") {
                        Some(Attr::Str(s)) => Some(s.clone()),
                        _ => None,
                    };
                    (w.class().to_owned(), w.message().to_owned(), code)
                }
                other => (other.class_name().to_owned(), other.message(), None),
            };
            let head_after = b::head_sha_or_none(cx.git, repo_root.as_deref());
            let moved = repo_root.is_some() && head_after.is_some() && head_after != head_before;
            let changed = match &repo_root {
                Some(root) => Some(state_file_digest(root)?) != state_before,
                None => false,
            };
            let quote = |s: &str| -> R<String> { Ok(dumps_compact_sorted(&sv(s))?) };
            let mut body = String::from("{");
            if let Some(code) = &code {
                body.push_str(&format!("\"code\": {}, ", quote(code)?));
            }
            let commit = match (&head_after, moved) {
                (Some(h), true) => quote(h)?,
                _ => "null".to_owned(),
            };
            body.push_str(&format!(
                "\"commit\": {commit}, \"error\": {}, \"message\": {}, \"state_changed\": {}}}",
                quote(&name)?,
                quote(&message)?,
                if changed { "true" } else { "false" },
            ));
            Ok((1, format!("{body}\n")))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// the review-gate wrappers
// ---------------------------------------------------------------------------------------------

/// `gv in TWO_STAGE_PLAN_REVIEW_VERSIONS` (a frozenset: an unhashable value is the `TypeError`).
fn two_stage_version(gv: &Value) -> R<bool> {
    let key = py_key(gv, Hashing::SetElement)?;
    Ok(TWO_STAGE_PLAN_REVIEW_VERSIONS
        .iter()
        .any(|v| py_key(&sv(v), Hashing::SetElement).ok().as_ref() == Some(&key)))
}

/// `plan_approval_gate_reachable(latest_round_status=..., governing_workflow_version=...,
/// plan_review_stages=..., current_review_content_id=...)` (workflow_state.py:14111).
pub fn plan_approval_gate_reachable(
    latest_round_status: &Value,
    governing_workflow_version: &Value,
    plan_review_stages: &Value,
    current_review_content_id: &Value,
) -> R<bool> {
    if !approval_gate_reachable(latest_round_status) {
        return Ok(false);
    }
    if !two_stage_version(governing_workflow_version)? {
        return Ok(true);
    }
    if plan_review_stages.is_null() {
        return Ok(false);
    }
    let stages = normalize_plan_review_stages(plan_review_stages)?;
    if !py_eq(
        &get_v(&stages, "review_content_id")?,
        current_review_content_id,
    ) {
        return Ok(false);
    }
    let local = get_v(&stages, "LOCAL_MODEL_PLAN_REVIEW")?;
    let manual = get_v(&stages, "MANUAL_EXTERNAL_PLAN_REVIEW")?;
    let approved =
        |e: &Value| -> R<bool> { Ok(!e.is_null() && py_eq(&get_v(e, "verdict")?, &sv("APPROVE"))) };
    Ok(approved(&local)? && approved(&manual)?)
}

/// The inputs dict the wrappers fill, in insertion order.
struct Inputs(Map<String, Value>);

impl Inputs {
    fn set(&mut self, k: &str, v: Value) {
        self.0.insert(k.into(), v);
    }
    fn status(self, reachable: bool, cause: &str) -> Value {
        gate_status(&Value::Bool(reachable), &sv(cause), &Value::Object(self.0))
    }
}

/// `status` of `parse_review_feedback_binding_fields(feedback)` (`None` with no feedback).
fn feedback_status(feedback: &Option<String>) -> Value {
    match feedback {
        Some(text) => parse_review_feedback_binding_fields(text)
            .status
            .map_or(Value::Null, Value::String),
        None => Value::Null,
    }
}

/// `plan_approval_gate_status(repo_root, state, work_item_id)` (workflow_state.py:14185):
/// `AWAITING_PLAN_APPROVAL`'s gate, `{reachable, cause, inputs}`.
pub fn plan_approval_gate_status(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
) -> R<Value> {
    let work_item = py_getitem(py_subscript(state, "work_items")?, work_item_id)?;
    let gv = get_v(&work_item, "governing_workflow_version")?;
    let id = vid(work_item_id)?;
    let bundle_dir = resolve_bundle_dir(repo_root, id, Some("plan"))?;
    let mut inputs = Inputs(Map::new());
    inputs.set("governing_workflow_version", gv.clone());
    inputs.set("bundle_dir", sv(&path_text(&bundle_dir)));
    let manifest = py_join(
        &py_join(repo_root, &bundle_dir),
        Path::new(MANIFEST_FILENAME),
    );
    match assert_local_generation_matches(git, repo_root, &path_text(&manifest), false) {
        Ok(()) => {}
        Err(e) if is_a(e.class_name(), "WorktreeOrHeadMismatchError") => {
            inputs.set("generation_check", sv(&e.message()));
            return Ok(inputs.status(false, "bundle_generation_mismatch"));
        }
        Err(e) => return Err(e),
    }
    inputs.set("generation_check", sv("pass"));
    let two_stage = two_stage_version(&gv)?;
    if two_stage {
        let content = WorktreeContent { git };
        let io = ReviewIo {
            content: &content,
            temp,
        };
        match assert_plan_review_bundle_bound(repo_root, id, Some(state), &io) {
            Ok(advisory) => {
                inputs.set(
                    "bundle_bound_advisory",
                    advisory.map_or(Value::Null, Value::String),
                );
            }
            Err(e)
                if [
                    "ReviewedContentDriftError",
                    "PlanReviewBundleUnverifiedError",
                    "PlanReviewBindingInconsistentError",
                    "PlanReviewNotReadyError",
                ]
                .iter()
                .any(|c| is_a(e.class_name(), c)) =>
            {
                inputs.set(
                    "bundle_bound",
                    sv(&format!("{}: {}", e.class_name(), e.message())),
                );
                return Ok(inputs.status(false, "plan_review_bundle_unbound"));
            }
            Err(e) => return Err(e),
        }
        inputs.set("bundle_bound", sv("pass"));
    } else {
        match compute_bundle_id(&py_join(repo_root, &bundle_dir), None) {
            Ok((bundle_id, _)) => inputs.set("bundle_id", sv(&bundle_id)),
            Err(e) if is_a(e.class(), "MissingRequiredBundleFileError") => {
                inputs.set("bundle_id", Value::Null);
                inputs.set("bundle_error", sv(e.message()));
                return Ok(inputs.status(false, "bundle_unverified"));
            }
            Err(e) => return Err(e.into()),
        }
    }
    let feedback = read_review_feedback(repo_root, id)?;
    let status = feedback_status(&feedback);
    let current = if two_stage {
        sv(&compute_review_content_id_plan_stage_for_work_item(git, repo_root, id, None)?.0)
    } else {
        Value::Null
    };
    let stages = get_v(&work_item, "plan_review_stages")?;
    inputs.set("feedback_present", Value::Bool(feedback.is_some()));
    inputs.set("latest_round_status", status.clone());
    inputs.set("plan_review_stages", stages.clone());
    inputs.set("current_review_content_id", current.clone());
    let reachable = plan_approval_gate_reachable(&status, &gv, &stages, &current)?;
    let cause = if feedback.is_none() {
        "no_review_round"
    } else if !approval_gate_reachable(&status) {
        "review_blocked"
    } else {
        "review_ledger_stale"
    };
    Ok(inputs.status(reachable, cause))
}

/// `technical_approval_gate_status(repo_root, state, work_item_id)` (workflow_state.py:14257):
/// the technical (implementation-stage) approval gate, `{reachable, cause, inputs}`.
pub fn technical_approval_gate_status(
    git: &dyn GitRunner,
    repo_root: &Path,
    state: &Value,
    work_item_id: &Value,
) -> R<Value> {
    let work_item = py_getitem(py_subscript(state, "work_items")?, work_item_id)?;
    let gv = get_v(&work_item, "governing_workflow_version")?;
    let base_commit = py_subscript(&work_item, "base_commit")?.clone();
    let id = vid(work_item_id)?;
    let bundle_dir = resolve_bundle_dir(repo_root, id, None)?;
    let mut inputs = Inputs(Map::new());
    inputs.set("governing_workflow_version", gv.clone());
    inputs.set("bundle_dir", sv(&path_text(&bundle_dir)));
    let manifest = py_join(
        &py_join(repo_root, &bundle_dir),
        Path::new(MANIFEST_FILENAME),
    );
    match assert_local_generation_matches(git, repo_root, &path_text(&manifest), false) {
        Ok(()) => {}
        Err(e) if is_a(e.class_name(), "WorktreeOrHeadMismatchError") => {
            inputs.set("generation_check", sv(&e.message()));
            return Ok(inputs.status(false, "bundle_generation_mismatch"));
        }
        Err(e) => return Err(e),
    }
    inputs.set("generation_check", sv("pass"));
    let bundle_id = match compute_bundle_id(&py_join(repo_root, &bundle_dir), None) {
        Ok((bundle_id, _)) => sv(&bundle_id),
        Err(e) if is_a(e.class(), "MissingRequiredBundleFileError") => {
            inputs.set("bundle_id", Value::Null);
            inputs.set("bundle_error", sv(e.message()));
            return Ok(inputs.status(false, "bundle_unverified"));
        }
        Err(e) => return Err(e.into()),
    };
    inputs.set("bundle_id", bundle_id.clone());
    let feedback = read_review_feedback(repo_root, id)?;
    let status = feedback_status(&feedback);
    let pinned = is_technical_review_block_pinned(&work_item, &bundle_id)?;
    let artifacts = artifacts_of(work_item_id)?;
    let classification =
        load_implementation_stage_classification(git, repo_root, &artifacts, None)?;
    let dirty = naming(
        with_classes(&classification, |classes| {
            b::any_protected_path_dirty(git, repo_root, classes)
        }),
        id,
        None,
    )?;
    let head_matches = implementation_provenance_interval_reachable(
        git,
        repo_root,
        &work_item,
        &base_commit,
        "HEAD",
    )?;
    let work_item_type = py_subscript(&work_item, "work_item_type")?;
    let current = approval_review_content_id(
        git,
        repo_root,
        &sv("implementation"),
        &base_commit,
        work_item_type,
        work_item_id,
        "HEAD",
        &artifacts_of(work_item_id)?,
    )?;
    let stages = get_v(&work_item, "implementation_review_stages")?;
    let current = sv(&current);
    inputs.set("feedback_present", Value::Bool(feedback.is_some()));
    inputs.set("latest_round_status", status.clone());
    inputs.set("pinned_block", Value::Bool(pinned));
    inputs.set("protected_path_dirty", Value::Bool(dirty));
    inputs.set(
        "head_matches_reviewed_implementation_head",
        Value::Bool(head_matches),
    );
    inputs.set("implementation_review_stages", stages.clone());
    inputs.set("current_review_content_id", current.clone());
    let reachable = technical_approval_gate_reachable(&TechnicalGateInputs {
        latest_round_status: &status,
        protected_path_dirty: &Value::Bool(dirty),
        head_matches_reviewed_implementation_head: &Value::Bool(head_matches),
        pinned_block: &Value::Bool(pinned),
        governing_workflow_version: &gv,
        implementation_review_stages: &stages,
        current_review_content_id: &current,
    })?;
    let cause = if pinned {
        "review_block_pinned"
    } else if feedback.is_none() {
        "no_review_round"
    } else if !approval_gate_reachable(&status) {
        "review_blocked"
    } else if dirty {
        "protected_path_dirty"
    } else if !head_matches {
        "implementation_provenance_stale"
    } else {
        "review_ledger_stale"
    };
    Ok(inputs.status(reachable, cause))
}

/// The production [`ReviewGateStatusSeam`] of GP-3's `evaluate_gate`: both gate wrappers,
/// native, over the caller's git and temp root.
#[derive(Clone, Copy)]
pub struct NativeReviewGateStatus<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
}

impl ReviewGateStatusSeam for NativeReviewGateStatus<'_> {
    fn plan_approval_gate_status(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
    ) -> R<Value> {
        plan_approval_gate_status(self.git, self.temp, repo_root, state, work_item_id)
    }

    fn technical_approval_gate_status(
        &self,
        repo_root: &Path,
        state: &Value,
        work_item_id: &Value,
    ) -> R<Value> {
        technical_approval_gate_status(self.git, repo_root, state, work_item_id)
    }
}

/// A fresh [`GpCache`]-backed context for a caller that owns none.
pub fn with_gp<T>(git: &dyn GitRunner, f: impl FnOnce(Gp<'_>) -> T) -> T {
    let cache = GpCache::new();
    f(Gp::new(git, &cache))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::clock::SystemClock;
    use crate::gate_policy::policy_digest;
    use crate::gate_policy_history::VIRTUAL_FLOOR;
    use crate::git::SystemGit;
    use crate::temp::SystemTempRoot;
    use crate::testdir::TestDir;

    fn git(root: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// `test_f9_a_floor_looser_than_heads_is_refused` of `TestCommitFloorCommand`: the working
    /// floor and the virtual floor are the same loose policy, `HEAD`'s committed floor is
    /// stricter. No input reaches this, so the virtual floor is replaced, as in the Python.
    #[test]
    fn a_waiting_floor_looser_than_heads_is_refused_before_anything_is_staged() {
        for staged in [false, true] {
            let root = TestDir::new("loose-floor");
            let state_path = root.join(DEFAULT_STATE_PATH);
            std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
            let write = |state: &Value| {
                std::fs::write(&state_path, serde_json::to_string_pretty(state).unwrap()).unwrap()
            };
            write(&json!({"schema_version": 1, "work_items":
                {"wi": {"work_item_id": "wi", "phase": "MILESTONE_COMPLETE"}}}));
            git(&root, &["init", "-q", "-b", "main"]);
            git(&root, &["config", "user.name", "t"]);
            git(&root, &["config", "user.email", "t@example.invalid"]);
            git(&root, &["add", DEFAULT_STATE_PATH]);
            git(&root, &["commit", "-q", "-m", "state"]);
            let strict = r#"{"schema_version": 1, "gates": {"acceptance": {"human": true}}}"#;
            std::fs::write(root.join(POLICY_PATH), strict).unwrap();

            let call = || {
                let (code, out) = commit_gate_policy_floor_cli(
                    Gp::new(&SystemGit::default(), &GpCache::default()),
                    &SystemTempRoot,
                    &SystemClock,
                    &root,
                    &json!("wi"),
                    Some("2026-11-06T10:00:00Z"),
                )
                .unwrap();
                (code, serde_json::from_str::<Value>(&out).unwrap())
            };
            let (code, recorded) = call();
            assert_eq!(code, 0, "{recorded}");
            assert!(recorded["commit"].is_string(), "{recorded}");

            let loose = resolve_policy(&json!({"schema_version": 1})).unwrap();
            let mut state: Value =
                serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
            assert_ne!(state[GATE_POLICY_FLOOR_KEY]["policy"], loose);
            state[GATE_POLICY_FLOOR_KEY]["policy"] = loose.clone();
            state[GATE_POLICY_FLOOR_KEY]["digest"] = json!(policy_digest(&loose).unwrap());
            write(&state);
            if staged {
                std::fs::write(root.join("x.md"), "x").unwrap();
                git(&root, &["add", "x.md"]);
            }
            let snap = || {
                let shown = [
                    git(&root, &["for-each-ref"]),
                    git(&root, &["ls-files", "--stage"]),
                    git(&root, &["status", "--porcelain"]),
                ];
                (shown, std::fs::read(&state_path).unwrap())
            };
            let before = snap();

            struct Clear;
            impl Drop for Clear {
                fn drop(&mut self) {
                    VIRTUAL_FLOOR.with(|v| v.replace(None));
                }
            }
            let _clear = Clear;
            VIRTUAL_FLOOR.with(|v| v.replace(Some(loose)));
            assert_eq!(
                call(),
                (
                    1,
                    json!({
                        "code": "floor_looser_than_head",
                        "commit": null,
                        "error": "FloorRecoveryRefusedError",
                        "message": "the working gate_policy_floor is looser than HEAD's effective floor",
                        "state_changed": false,
                    })
                ),
                "staged: {staged}"
            );
            assert_eq!(snap(), before, "staged: {staged}");
        }
    }

    #[test]
    fn the_subject_digest_is_python_s_slice() {
        assert_eq!(slice12(&json!("0123456789abcdef")).unwrap(), "0123456789ab");
        assert_eq!(slice12(&json!("é")).unwrap(), "é");
        assert_eq!(
            slice12(&json!([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13])).unwrap(),
            "[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]"
        );
        for (v, class, text) in [
            (json!(5), "TypeError", "'int' object is not subscriptable"),
            (
                json!(null),
                "TypeError",
                "'NoneType' object is not subscriptable",
            ),
            (
                json!(true),
                "TypeError",
                "'bool' object is not subscriptable",
            ),
            (json!({"a": 1}), "KeyError", "slice(None, 12, None)"),
        ] {
            let e = slice12(&v).unwrap_err();
            assert_eq!((e.class_name(), e.message().as_str()), (class, text));
        }
    }
}
