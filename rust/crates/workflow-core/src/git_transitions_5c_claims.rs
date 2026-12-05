//! The claim, lock, identity and configuration functions of `workflow_state.py` that reach git
//! or the claims directory (port step 5c, second part; the history and verifier functions are in
//! [`crate::git_transitions_5c`]). Each function names its Python original and line (Workflow
//! 2.29.17). Locks are closures (`with lock: body()`), the temp names of the one writer that
//! stages a file come from the [`TempRoot`] seam, and nothing here re-implements a 3d primitive
//! or a 5a/5b function.
//!
//! Typed parameters: a document that Python reads off a file (`existing` identity document, the
//! witness, the probe's worktree rows, the evidence mapping) stays a `serde_json` [`Value`] so a
//! wrong type raises Python's own exception (D-011). Identifiers that every call site takes from
//! a command line or a state key (`work_item_id`, `gap_oid`, `now`) are `&str`; the shim raises
//! the `.encode()` `AttributeError` for another type (`work_item_id` of the path-building
//! functions) and refuses the rest as outside the domain. The evidence of a gap authorization is
//! produced by the library itself (`IdentityReferenceUndecidableError.evidence`), so its
//! `state_rel_path` is a `str`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::claims_io::{
    assert_not_symlink, describe_unreadable_record, local_identity_observation, observation_id,
    publish_identity_gap_authorization_exclusive, publish_worktree_identity, read_claim_bytes,
    read_identity_gap_authorization, unreadable_observation_id, validate_worktree_identity,
};
use crate::constants::{DEFAULT_STATE_PATH, WORKTREE_IDENTITY_LOCK_PATH, WORKTREE_IDENTITY_PATH};
use crate::errors::{Attr, WorkflowError};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::plan_guard::assert_plan_approval_journal_owner;
use crate::pure_state::config::{default_config, validate_config};
use crate::pure_state::literals::{
    gap_observation_id, identity_reference_gap_authorization_literal,
};
use crate::pure_state::paths::{close_plan_approval_journal, close_plan_approval_owner_progress};
use crate::pure_state::views::{journal_holds_token, plain_command_state, validate_claim};
use crate::pyfmt::dumps::dumps_indent2_sorted;
use crate::pyfmt::ops::{py_get, py_iter, py_subscript};
use crate::pyfmt::os::{mkdir_parents_exist_ok, oserror, path_text, py_join, py_parent};
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_strip, py_truthy,
    py_type_name,
};
use crate::state_io::{
    flock_blocking, held_primitives, loads_raw, make_temp, open_lock_file, replace,
    write_flush_fsync, LoadFail, PrimitiveHeld,
};
use crate::state_reader::{load_json, py_path_str};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn str_value(s: &str) -> Value {
    Value::String(s.to_owned())
}

fn takeover_refused(m: String) -> Error {
    Error::workflow("CheckpointClaimTakeoverRefusedError", m)
}

/// `x[name] = value` on a value that must be a mutable dict: the `TypeError` of any other type.
fn setitem(target: &mut Value, key: &str, value: Value) -> R<()> {
    match target {
        Value::Object(m) => {
            m.insert(key.to_owned(), value);
            Ok(())
        }
        Value::Array(_) => Err(Error::builtin(
            "TypeError",
            "list indices must be integers or slices, not str",
        )),
        Value::String(_) => Err(Error::builtin(
            "TypeError",
            "'str' object does not support item assignment",
        )),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "'{}' object does not support item assignment",
                py_type_name(other)
            ),
        )),
    }
}

// ---------------------------------------------------------------------------
// The lock-order primitives (6), (9) and (4).
// ---------------------------------------------------------------------------

/// `with <flock file>: body()`: the file is opened (mode 0600, `O_NOFOLLOW` unless told
/// otherwise), locked exclusively and blocking, recorded as `primitive`, and closed on every
/// exit after the primitive is forgotten.
fn with_flock<T>(
    path: &Path,
    nofollow: bool,
    primitive: &str,
    body: impl FnOnce() -> R<T>,
) -> R<T> {
    let file = open_lock_file(path, nofollow)?;
    flock_blocking(&file, false).map_err(|e| oserror(&e, None, None))?;
    let held = PrimitiveHeld::new(primitive, &path_text(path));
    let result = body();
    drop(held);
    drop(file);
    result
}

/// `guard_mutation_lock(repo_root, work_item_id)` (workflow_state.py:5926): primitive `"6"`, the
/// per-work-item guard mutation `flock` beside the claim, held across `body`.
pub fn guard_mutation_lock<T>(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    body: impl FnOnce() -> R<T>,
) -> R<T> {
    let path = b::guard_mutation_lock_path(git, repo_root, work_item_id)?;
    mkdir_parents_exist_ok(&py_parent(&path))?;
    assert_not_symlink(&py_parent(&path), "claims directory")?;
    assert_not_symlink(&path, "guard mutation lock")?;
    with_flock(&path, true, "6", body)
}

/// `lifecycle_lock(repo_root, work_item_id)` (workflow_state.py:7865): primitive `"9"`, a pure
/// source: refused (`LifecycleLockOrderError`) while this process holds any primitive.
pub fn lifecycle_lock<T>(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    body: impl FnOnce() -> R<T>,
) -> R<T> {
    let held = held_primitives();
    if !held.is_empty() {
        let mut names: Vec<String> = held.iter().map(|(p, _)| p.clone()).collect();
        names.sort();
        names.dedup();
        return Err(Error::workflow(
            "LifecycleLockOrderError",
            format!(
                "the lifecycle lock for {} is a pure source and may only be acquired while this \
                 process holds no other lock-order primitive; it holds {}",
                py_repr_str(work_item_id),
                py_repr_list(&names)
            ),
        ));
    }
    let path = b::lifecycle_lock_path(git, repo_root, work_item_id)?;
    mkdir_parents_exist_ok(&py_parent(&path))?;
    assert_not_symlink(&py_parent(&path), "claims directory")?;
    assert_not_symlink(&path, "lifecycle lock")?;
    with_flock(&path, true, "9", body)
}

/// `identity_gap_lock(repo_root)` (workflow_state.py:9830): primitive `"4"`, the repository-level
/// identity-gap `flock` (opened without `O_NOFOLLOW`, as in Python).
pub fn identity_gap_lock<T>(
    git: &dyn GitRunner,
    repo_root: &Path,
    body: impl FnOnce() -> R<T>,
) -> R<T> {
    let path = b::identity_gap_lock_path(git, repo_root)?;
    mkdir_parents_exist_ok(&py_parent(&path))?;
    with_flock(&path, false, "4", body)
}

// ---------------------------------------------------------------------------
// Claims.
// ---------------------------------------------------------------------------

/// `resolve_claim(repo_root, work_item_id)` (workflow_state.py:6021): the claim, `None` when
/// unclaimed; every other failure raises.
pub fn resolve_claim(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<Option<Value>> {
    let path = b::claim_path(git, repo_root, work_item_id)?;
    let Some(raw) = read_claim_bytes(&path)? else {
        return Ok(None);
    };
    let data = match loads_raw(&raw) {
        Ok(d) => d,
        Err(LoadFail::Other(e)) => return Err(e.into()),
        Err(LoadFail::Decode(text)) | Err(LoadFail::Unicode(text)) => {
            return Err(Error::workflow(
                "CheckpointOwnershipUnavailableError",
                format!(
                    "{} exists but could not be read as JSON ({text}) -- refusing to start or \
                     resume any checkpoint against an unreadable claim record; clear it with \
                     the explicit takeover operation, never by guessing",
                    path_text(&path)
                ),
            ));
        }
    };
    validate_claim(&path, &data, &str_value(work_item_id))?;
    Ok(Some(data))
}

/// What `observe_claim` answers: `(observation_id, claim, error, unreadable_descriptor)`.
pub type ClaimObservation = (String, Option<Value>, Option<String>, Option<Value>);

/// `observe_claim(repo_root, work_item_id)` (workflow_state.py:6093): the claim and its
/// observation id in one pass, reporting an undecidable record rather than raising.
pub fn observe_claim(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<ClaimObservation> {
    let path = b::claim_path(git, repo_root, work_item_id)?;
    let raw = match read_claim_bytes(&path) {
        Ok(raw) => raw,
        Err(exc) if exc.class() == "CheckpointOwnershipUnavailableError" => {
            let Some(descriptor) = describe_unreadable_record(&path) else {
                return Err(exc.into());
            };
            return Ok((
                unreadable_observation_id(&descriptor)?,
                None,
                Some(exc.message().to_owned()),
                Some(descriptor),
            ));
        }
        Err(other) => return Err(other.into()),
    };
    let oid = observation_id(raw.as_deref());
    let Some(raw) = raw else {
        return Ok((oid, None, None, None));
    };
    let data = match loads_raw(&raw) {
        Ok(d) => d,
        Err(LoadFail::Other(e)) => return Err(e.into()),
        Err(LoadFail::Decode(text)) | Err(LoadFail::Unicode(text)) => {
            return Ok((
                oid,
                None,
                Some(format!("unparseable claim record ({text})")),
                None,
            ));
        }
    };
    match validate_claim(&path, &data, &str_value(work_item_id)) {
        Ok(_) => Ok((oid, Some(data), None, None)),
        Err(e) if e.class() == "CheckpointOwnershipUnavailableError" => {
            Ok((oid, None, Some(e.message().to_owned()), None))
        }
        Err(e) => Err(e.into()),
    }
}

// ---------------------------------------------------------------------------
// The worktree identity document.
// ---------------------------------------------------------------------------

/// `_hash_dirty_paths` as the list of `{path, sha256}` dicts the document stores.
fn dirty_entries(git: &dyn GitRunner, repo_root: &Path) -> R<Value> {
    Ok(Value::Array(
        b::hash_dirty_paths(git, repo_root)?
            .into_iter()
            .map(|(path, sha)| {
                let mut m = Map::new();
                m.insert("path".into(), Value::String(path));
                m.insert("sha256".into(), Value::String(sha));
                Value::Object(m)
            })
            .collect(),
    ))
}

fn identity_lock<T>(repo_root: &Path, body: impl FnOnce() -> R<T>) -> R<T> {
    let full = py_join(repo_root, Path::new(WORKTREE_IDENTITY_LOCK_PATH));
    mkdir_parents_exist_ok(&py_parent(&full))?;
    with_flock(&full, true, "3", body)
}

/// `write_worktree_identity(repo_root, work_item_id, *, now, path=WORKTREE_IDENTITY_PATH)`
/// (workflow_state.py:5522): creates or refreshes this work item's entry of the identity
/// document under the identity lock and publishes it with one `os.replace`.
pub fn write_worktree_identity(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    now: &str,
    path: &Path,
) -> R<Value> {
    let full_path = py_join(repo_root, path);
    identity_lock(repo_root, || {
        let loaded = load_json(&full_path)?;
        let mut existing = match loaded {
            Some(v) if py_truthy(&v) => v,
            _ => Value::Object(Map::new()),
        };
        let (repo_root_id, git_common_dir, worktree_root) = t::git_identity(git, repo_root)?;
        setitem(&mut existing, "repo_root", Value::String(repo_root_id))?;
        setitem(
            &mut existing,
            "git_common_dir",
            Value::String(git_common_dir),
        )?;
        setitem(&mut existing, "worktree_root", Value::String(worktree_root))?;
        // `existing.setdefault("expected_dirty_paths_by_work_item", {})`
        let key = "expected_dirty_paths_by_work_item";
        let Value::Object(doc) = &mut existing else {
            unreachable!("the three assignments above refused a non-dict")
        };
        if !doc.contains_key(key) {
            doc.insert(key.to_owned(), Value::Object(Map::new()));
        }
        let entries = dirty_entries(git, repo_root)?;
        setitem(doc.get_mut(key).expect("just set"), work_item_id, entries)?;
        doc.insert("generated_at".to_owned(), str_value(now));
        validate_worktree_identity(&existing)?;
        publish_worktree_identity(&full_path, &existing, temp)?;
        Ok(existing)
    })
}

/// `repair_worktree_identity(repo_root, work_item_id, *, now, path=WORKTREE_IDENTITY_PATH)`
/// (workflow_state.py:7229): discards an undecidable document and writes a fresh one.
pub fn repair_worktree_identity(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    now: &str,
    path: &Path,
) -> R<Value> {
    let full_path = py_join(repo_root, path);
    identity_lock(repo_root, || {
        let (repo_root_id, git_common_dir, worktree_root) = t::git_identity(git, repo_root)?;
        let mut by_item = Map::new();
        by_item.insert(work_item_id.to_owned(), dirty_entries(git, repo_root)?);
        let mut doc = Map::new();
        doc.insert("repo_root".into(), Value::String(repo_root_id));
        doc.insert("git_common_dir".into(), Value::String(git_common_dir));
        doc.insert("worktree_root".into(), Value::String(worktree_root));
        doc.insert(
            "expected_dirty_paths_by_work_item".into(),
            Value::Object(by_item),
        );
        doc.insert("generated_at".into(), str_value(now));
        let document = Value::Object(doc);
        validate_worktree_identity(&document)?;
        publish_worktree_identity(&full_path, &document, temp)?;
        Ok(document)
    })
}

/// `_establish_or_repair_identity(repo_root, work_item_id, *, now, evidence, operation)`
/// (workflow_state.py:7256): the identity half of both rotating operations, run before the
/// rotation publishes.
pub fn establish_or_repair_identity(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    now: &str,
    evidence: &Value,
    operation: &str,
) -> R<()> {
    let identity_path = Path::new(WORKTREE_IDENTITY_PATH);
    let recorded = py_get(evidence, "local_identity")?;
    let observed = match recorded {
        Some(v) if py_truthy(v) => v.clone(),
        _ => local_identity_observation(repo_root, identity_path)?,
    };
    let state = py_get(&observed, "state")?;
    if !state.is_some_and(|s| py_eq(s, &str_value("undecidable"))) {
        write_worktree_identity(git, temp, repo_root, work_item_id, now, identity_path)?;
        return Ok(());
    }
    let fresh = local_identity_observation(repo_root, identity_path)?;
    let fresh_id = py_get(&fresh, "identity_observation_id")?;
    let observed_id = py_get(&observed, "identity_observation_id")?;
    let same = py_eq(
        fresh_id.unwrap_or(&Value::Null),
        observed_id.unwrap_or(&Value::Null),
    );
    if !same {
        let shown = |v: Option<&Value>| v.map_or("None".to_owned(), py_str_value);
        return Err(takeover_refused(format!(
            "this worktree's own identity document changed between the evidence the user \
             authorized ({}) and this {operation} ({}) -- refusing, having mutated nothing; \
             present fresh evidence and obtain a fresh authorization",
            shown(observed_id),
            shown(fresh_id)
        )));
    }
    repair_worktree_identity(git, temp, repo_root, work_item_id, now, identity_path)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The identity-reference gap.
// ---------------------------------------------------------------------------

fn evidence_of(exc: &WorkflowError) -> Value {
    match exc.attr("evidence") {
        Some(Attr::Json(v)) => v.clone(),
        _ => Value::Null,
    }
}

/// `authorize_identity_reference_gap(repo_root, work_item_id, checkpoint_id=None, *, now,
/// user_authorization, evidence)` (workflow_state.py:9917): WFR-66's one explicit,
/// evidence-bound, non-replayable escape from `IdentityReferenceUndecidableError`.
#[allow(clippy::too_many_arguments)]
pub fn authorize_identity_reference_gap(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: Option<&str>,
    now: &str,
    user_authorization: &Value,
    evidence: &Value,
) -> R<Value> {
    let wid = str_value(work_item_id);
    let cid = checkpoint_id.map_or(Value::Null, str_value);
    let get =
        |key: &str| -> R<Value> { Ok(py_get(evidence, key)?.cloned().unwrap_or(Value::Null)) };
    if !py_eq(&get("route")?, &str_value("undecidable")) {
        return Err(takeover_refused(
            "authorize_identity_reference_gap requires evidence of an undecidable identity \
             reference read -- there is nothing to authorize"
                .to_owned(),
        ));
    }
    if !py_eq(&get("work_item_id")?, &wid) || !py_eq(&get("checkpoint_id")?, &cid) {
        return Err(takeover_refused(format!(
            "the supplied evidence was taken for ({}, {}), not ({}, {}) -- refusing to \
             authorize a gap against an identity the evidence never observed",
            py_repr_value(&get("work_item_id")?),
            py_repr_value(&get("checkpoint_id")?),
            py_repr_str(work_item_id),
            py_repr_value(&cid)
        )));
    }
    let oid = gap_observation_id(evidence)?;
    let expected =
        identity_reference_gap_authorization_literal(&wid, checkpoint_id.map(|_| &cid), evidence)?;
    if !py_eq(user_authorization, &Value::String(expected.clone())) {
        return Err(takeover_refused(format!(
            "authorizing an identity-reference gap requires the literal authorization {}, \
             derived from the evidence just presented -- refusing to admit an unprovable \
             identity on an inference or on a remembered literal",
            py_repr_str(&expected)
        )));
    }
    let state_rel = match py_get(evidence, "state_rel_path")? {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(v) if py_truthy(v) => {
            return Err(Error::builtin(
                "TypeError",
                "a state_rel_path of the evidence is a str (outside the parity domain, D-007)",
            ))
        }
        _ => DEFAULT_STATE_PATH.to_owned(),
    };

    identity_gap_lock(git, repo_root, || {
        let path = b::identity_gap_authorization_path(git, repo_root, &oid)?;
        if let Some(existing) = read_identity_gap_authorization(&path)? {
            let item = py_get(&existing, "work_item_id")?
                .cloned()
                .unwrap_or(Value::Null);
            let check = py_get(&existing, "checkpoint_id")?
                .cloned()
                .unwrap_or(Value::Null);
            if !py_eq(&item, &wid) || !py_eq(&check, &cid) {
                return Err(takeover_refused(format!(
                    "a gap authorization already exists at {} bound to a different identity -- \
                     this should be unreachable, since the digest binds the identity",
                    path_text(&path)
                )));
            }
            return Ok(existing);
        }
        match b::scan_identity_reference(
            git,
            repo_root,
            work_item_id,
            checkpoint_id,
            Some(&state_rel),
        ) {
            Err(Error::Workflow(exc)) if exc.class() == "IdentityReferenceUndecidableError" => {
                let fresh_oid = gap_observation_id(&evidence_of(&exc))?;
                if fresh_oid != oid {
                    return Err(takeover_refused(format!(
                        "the identity reference changed between the evidence the user \
                         authorized ({oid}) and this authorization ({fresh_oid}) -- refusing, \
                         having recorded nothing; present fresh evidence and obtain a fresh \
                         authorization"
                    )));
                }
            }
            Err(other) => return Err(other),
            Ok(fresh) => {
                let identity = format!(
                    "{}{}",
                    py_repr_str(work_item_id),
                    checkpoint_id.map_or(String::new(), |c| format!("/{}", py_repr_str(c)))
                );
                let decision = py_get(&fresh, "decision")?.cloned().unwrap_or(Value::Null);
                if py_eq(&decision, &str_value("observed")) {
                    return Err(takeover_refused(format!(
                        "{identity} is now decidably observed at commit {} -- refusing to \
                         authorize a gap against a binding that now exists",
                        py_str_value(py_subscript(&fresh, "commit")?)
                    )));
                }
                return Err(takeover_refused(format!(
                    "{identity} is now decidably absent from the identity reference -- no gap \
                     remains to authorize; the query now admits on its own"
                )));
            }
        }
        let empty = Value::Array(Vec::new());
        let commits = py_iter(py_get(evidence, "undecidable_commits")?.unwrap_or(&empty))?;
        let mut record = Map::new();
        record.insert("schema_version".into(), Value::from(1));
        record.insert("gap_observation_id".into(), Value::String(oid.clone()));
        record.insert("work_item_id".into(), wid.clone());
        record.insert("checkpoint_id".into(), cid.clone());
        record.insert("undecidable_commits".into(), Value::Array(commits));
        record.insert("authorized_at".into(), str_value(now));
        record.insert(
            "authorizing_worktree_git_dir".into(),
            Value::String(t::worktree_git_dir(git, repo_root)?),
        );
        record.insert("consumed".into(), Value::Bool(false));
        let record = Value::Object(record);
        publish_identity_gap_authorization_exclusive(&path, &record, temp)?;
        Ok(record)
    })
}

/// `mark_identity_reference_gap_consumed(repo_root, gap_oid)` (workflow_state.py:10007):
/// diagnostic bookkeeping, rewrites the record with `consumed: true` through a same-directory
/// temp file.
pub fn mark_identity_reference_gap_consumed(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    gap_oid: &Value,
) -> R<()> {
    identity_gap_lock(git, repo_root, || {
        // `gap_oid.encode()` inside `identity_gap_authorization_path`: a hand-given id of
        // another type is the `AttributeError` of `.encode`, raised under the lock.
        let gap_oid = b::encode_arg(gap_oid)?;
        let path = b::identity_gap_authorization_path(git, repo_root, gap_oid)?;
        let Some(mut record) = read_identity_gap_authorization(&path)? else {
            return Ok(());
        };
        if py_get(&record, "consumed")?.is_some_and(py_truthy) {
            return Ok(());
        }
        setitem(&mut record, "consumed", Value::Bool(true))?;
        let payload = format!("{}\n", dumps_indent2_sorted(&record)?);
        let parent = py_parent(&path);
        let (tmp, mut file) = make_temp(temp, &parent, ".gap-", ".tmp")?;
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        replace(&tmp, &path)?;
        Ok(())
    })
}

/// `identity_reference_admits(repo_root, work_item_id, checkpoint_id=None, *,
/// state_rel_path=None)` (workflow_state.py:10028): admits an identity never observed, refuses
/// a decidable observation, and admits an undecidable reference only when a matching gap
/// authorization exists.
pub fn identity_reference_admits(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: Option<&str>,
    state_rel_path: Option<&str>,
) -> R<Value> {
    let result = match b::scan_identity_reference(
        git,
        repo_root,
        work_item_id,
        checkpoint_id,
        state_rel_path,
    ) {
        Ok(r) => r,
        Err(Error::Workflow(exc)) if exc.class() == "IdentityReferenceUndecidableError" => {
            let oid = gap_observation_id(&evidence_of(&exc))?;
            let path = b::identity_gap_authorization_path(git, repo_root, &oid)?;
            let reraise = || Error::Workflow(exc.clone());
            let Some(record) = read_identity_gap_authorization(&path)? else {
                return Err(reraise());
            };
            let cid = checkpoint_id.map_or(Value::Null, str_value);
            let item = py_get(&record, "work_item_id")?
                .cloned()
                .unwrap_or(Value::Null);
            let check = py_get(&record, "checkpoint_id")?
                .cloned()
                .unwrap_or(Value::Null);
            if !py_eq(&item, &str_value(work_item_id)) || !py_eq(&check, &cid) {
                return Err(reraise());
            }
            let mut m = Map::new();
            m.insert("decision".into(), str_value("admit"));
            m.insert("route".into(), str_value("authorized_gap"));
            m.insert("gap_observation_id".into(), Value::String(oid));
            m.insert("work_item_id".into(), str_value(work_item_id));
            m.insert("checkpoint_id".into(), cid);
            return Ok(Value::Object(m));
        }
        Err(other) => return Err(other),
    };
    let decision = py_subscript(&result, "decision")?;
    if py_eq(decision, &str_value("observed")) {
        let commit = py_str_value(py_subscript(&result, "commit")?);
        return Err(match checkpoint_id {
            None => Error::workflow(
                "WorkItemIdReusedError",
                format!(
                    "work_item_id {} has already appeared in D-Checkpoint-Ownership's \
                     origination reference (commit {commit}) -- work-item ids are permanently \
                     non-reusable (D1, OPUS-R88-004)",
                    py_repr_str(work_item_id)
                ),
            ),
            Some(cid) => Error::workflow(
                "CheckpointIdReusedError",
                format!(
                    "checkpoint id {} has already been observed for work item {} in \
                     D-Checkpoint-Ownership's origination reference (commit {commit}) -- \
                     checkpoint ids this work item has ever had observed are permanently \
                     non-reusable, even after removal or renaming (D-Registry, \
                     OPUS-R88-004/OPUS-R89-005)",
                    py_repr_str(cid),
                    py_repr_str(work_item_id)
                ),
            ),
        });
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// The lifecycle probes: item views, the reservation test, the acceptance CLI context.
// ---------------------------------------------------------------------------

/// `_scan_views(probe, work_item_id)` (workflow_state.py:8312): the item's `HEAD`-committed and
/// working-tree view of every probed worktree. A worktree's `path` is a `str` (built by
/// `_probe_worktrees`).
pub fn scan_views(git: &dyn GitRunner, probe: &Value, work_item_id: &Value) -> R<Vec<Value>> {
    let mut scanned = Vec::new();
    for worktree in py_iter(py_subscript(probe, "worktrees")?)? {
        let path = match py_subscript(&worktree, "path")? {
            Value::String(p) => p.clone(),
            other => {
                return Err(Error::builtin(
                    "TypeError",
                    format!(
                        "a probed worktree's path is a str, not {} (outside the parity domain, \
                         D-007)",
                        py_type_name(other)
                    ),
                ))
            }
        };
        let cwd = Path::new(&path);
        let head = crate::git_transitions_5c::committed_item_view(git, cwd, "HEAD", work_item_id)?;
        let head_sha = t::rev_sha(git, cwd, "HEAD")?;
        let working = crate::pure_state::views::worktree_item_view(&path, work_item_id)?;
        let mut m = Map::new();
        m.insert("worktree".into(), worktree.clone());
        m.insert("head".into(), head.unwrap_or(Value::Null));
        m.insert(
            "head_sha".into(),
            head_sha.map_or(Value::Null, Value::String),
        );
        m.insert(
            "working".into(),
            working.map_or(Value::Null, |v| v.to_value()),
        );
        scanned.push(Value::Object(m));
    }
    Ok(scanned)
}

/// `_reservation_liveness(repo_root, work_item_id, witness, probe)` (workflow_state.py:8574):
/// `("live" | "undecidable" | "orphan", detail)` for a `RESOLVING` witness.
pub fn reservation_liveness(
    git: &dyn GitRunner,
    witness: &Value,
    probe: &Value,
) -> R<(String, String)> {
    let reservation = py_subscript(witness, "resolution_reservation")?;
    let token = py_subscript(reservation, "journal_owner_token")?;
    let get =
        |key: &str| -> R<Value> { Ok(py_get(reservation, key)?.cloned().unwrap_or(Value::Null)) };
    let branch = get("resolver_branch")?;
    let resolver = t::find_probed_worktree(
        git,
        probe,
        &get("resolver_worktree_root")?,
        &get("resolver_worktree_git_dir")?,
    )?;
    let resolver_path = |r: &Value| -> R<String> {
        match py_subscript(r, "path")? {
            Value::String(p) => Ok(p.clone()),
            other => Err(Error::builtin(
                "TypeError",
                format!(
                    "a probed worktree's path is a str, not {} (outside the parity domain, D-007)",
                    py_type_name(other)
                ),
            )),
        }
    };
    if let Some(resolver) = &resolver {
        let path = resolver_path(resolver)?;
        match journal_holds_token(&path, token) {
            Ok(true) => {
                return Ok((
                    "live".to_owned(),
                    format!(
                        "the resolver worktree {path} still has the open plan-approval \
                         transaction that reserved it"
                    ),
                ))
            }
            Ok(false) => {}
            Err(e) if e.is_a("LifecycleStateUnreadableError") => {
                return Ok(("undecidable".to_owned(), e.message().to_owned()))
            }
            Err(e) => return Err(e.into()),
        }
    }
    if branch.is_null() {
        return Ok((
            "undecidable".to_owned(),
            "the resolver's HEAD was detached, so its branch cannot be checked".to_owned(),
        ));
    }
    let Some(resolver) = resolver else {
        return Ok((
            "undecidable".to_owned(),
            format!(
                "the resolver worktree {} is no longer registered, or cannot be read",
                py_repr_value(&get("resolver_worktree_root")?)
            ),
        ));
    };
    let path = resolver_path(&resolver)?;
    let current = t::symbolic_head_branch(git, Path::new(&path))?;
    let same = matches!((&current, &branch), (Some(c), Value::String(b)) if c == b);
    if !same {
        return Ok((
            "undecidable".to_owned(),
            format!(
                "the resolver worktree {path} is no longer on refs/heads/{}",
                py_str_value(&branch)
            ),
        ));
    }
    Ok(("orphan".to_owned(), String::new()))
}

/// `_acceptance_cli_context(work_item_id)` (workflow_state.py:20465): the repository root
/// (`git rev-parse --show-toplevel` from the working directory) and the validated plain state.
pub fn acceptance_cli_context(
    git: &dyn GitRunner,
    cwd: &Path,
    work_item_id: &Value,
) -> R<(PathBuf, Value)> {
    let out = run_text(
        git,
        &["git", "rev-parse", "--show-toplevel"],
        cwd,
        GitEnv::Inherit,
    )?;
    let repo_root = PathBuf::from(py_strip(&out));
    let state = plain_command_state(&repo_root, work_item_id)?;
    Ok((repo_root, state))
}

// ---------------------------------------------------------------------------
// The plan-approval rollback and the configuration.
// ---------------------------------------------------------------------------

/// `rollback_plan_approval_transaction(repo_root, *, owner_token, state_path, path)`
/// (workflow_state.py:3476): the failure-atomicity rollback of a `NOT_COMMITTED` approval.
pub fn rollback_plan_approval_transaction(
    git: &dyn GitRunner,
    repo_root: &Path,
    owner_token: &str,
    state_path: &Path,
    path: &Path,
) -> R<()> {
    let journal = assert_plan_approval_journal_owner(repo_root, owner_token, path)?;
    let text = |key: &str| -> R<String> { Ok(py_str_value(py_subscript(&journal, key)?)) };
    let work_item_id = text("work_item_id")?;
    let expected_id = text("expected_review_content_id")?;
    let pre_head = text("pre_procedure_head")?;
    let state = match load_json(&py_join(repo_root, state_path))? {
        Some(v) if py_truthy(&v) => v,
        _ => Value::Object(Map::new()),
    };
    let or_empty = |v: Option<&Value>| match v {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Object(Map::new()),
    };
    let items = or_empty(py_get(&state, "work_items")?);
    let work_item = or_empty(py_get(&items, &work_item_id)?);
    let plan_approval = or_empty(py_get(&work_item, "plan_approval")?);
    let implementing =
        py_get(&work_item, "phase")?.is_some_and(|p| py_eq(p, &str_value("IMPLEMENTING")));
    if implementing
        && py_get(&plan_approval, "approved_review_content_id")?
            .is_some_and(|v| py_eq(v, &str_value(&expected_id)))
    {
        return Err(Error::workflow(
            "PlanApprovalRollbackInvariantViolationError",
            format!(
                "{work_item_id}'s live state already carries phase IMPLEMENTING with \
                 approved_review_content_id {} -- this transaction's own post-approval identity \
                 is already live despite classification finding NOT_COMMITTED; refusing to roll \
                 back an approval that may have already taken effect",
                py_repr_str(&expected_id)
            ),
        ));
    }
    run_text(
        git,
        &["git", "reset", "--mixed", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let staged = run_text(
        git,
        &["git", "diff", "--name-only", "--cached", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?;
    let staged = py_strip(&staged).to_owned();
    let live_head = py_strip(&run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?)
    .to_owned();
    if !staged.is_empty() || live_head != pre_head {
        return Err(Error::workflow(
            "PlanApprovalRollbackVerificationError",
            format!(
                "post-reset verification failed: staged={}, HEAD={}, expected HEAD {} -- the \
                 journal is left in place, nothing is reported as rolled back",
                py_repr_str(&staged),
                py_repr_str(&live_head),
                py_repr_str(&pre_head)
            ),
        ));
    }
    close_plan_approval_journal(repo_root, path)?;
    close_plan_approval_owner_progress(repo_root, &text("owner_token")?)?;
    Ok(())
}

/// `load_config(repo_root, config_path=DEFAULT_CONFIG_PATH)` (workflow_state.py:10347): the
/// validated config; a missing or corrupt one is the default before activation and
/// `ConfigMissingAfterActivationError` after it.
pub fn load_config(git: &dyn GitRunner, repo_root: &Path, config_path: &Path) -> R<Value> {
    let config = match load_json(&py_join(repo_root, config_path)) {
        Ok(c) => c,
        Err(e) if e.class() == "CorruptJsonError" => None,
        Err(e) => return Err(e.into()),
    };
    if let Some(config) = config {
        validate_config(&config)?;
        return Ok(config);
    }
    if let Some((kind, destination, commit)) =
        b::find_latest_activation_event(git, repo_root, "HEAD")?
    {
        let (activated, description) = t::activation_event_description(
            git,
            repo_root,
            &kind,
            destination.as_deref(),
            &commit,
        )?;
        if activated {
            return Err(Error::workflow(
                "ConfigMissingAfterActivationError",
                format!(
                    "{} is missing or corrupt, and {description} is activated -- restore or \
                     recreate it from the activation commit's own tree, per D-Self-Governance's \
                     missing-config recovery rule",
                    py_path_str(config_path)
                ),
            ));
        }
    }
    Ok(default_config())
}
