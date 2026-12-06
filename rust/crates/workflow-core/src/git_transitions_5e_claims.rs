//! The claim, takeover, release and ownership-resolution transitions of `workflow_state.py` that
//! reach git or the claims directory (port step 5e, second half: 9 functions). Each function
//! names its Python original and line (Workflow 2.29.18). The lifecycle probes are those of
//! [`crate::git_transitions_5e_lifecycle`], the claim and guard code that of 5b, 5c and 5d.
//!
//! `with state_lock(...)` and `state_transaction(...)` bodies run inside the 3d primitives, whose
//! bodies return a [`WorkflowError`]; an error of the git seam raised in such a body is set aside
//! while the primitive unwinds and returned unchanged afterwards ([`Stash`]).
//!
//! Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5e".

use std::cell::RefCell;
use std::path::Path;

use serde_json::{Map, Value};

use crate::claims_io::{assert_not_symlink, publish_claim_replacing};
use crate::constants::{
    ABSENT_OBSERVATION, CHECKPOINT_START_LEGAL_PHASES, CONTINUE_CLAIM, DEFAULT_STATE_PATH,
    DESTRUCTIVE, FRESH, NO_CHECKPOINT, ORDINARY, RESUME, STATE_LOCK_PATH, WORKTREE_IDENTITY_PATH,
};
use crate::errors::{Attr, WorkflowError};
use crate::git::GitRunner;
use crate::git_state::assert_no_commit_past_start;
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5b::ClaimFields;
use crate::git_transitions_5c_claims as c;
use crate::git_transitions_5d as d;
use crate::git_transitions_5e_lifecycle::{enforce_claim_lifecycle, get_v, obj, repr_get, sv};
use crate::ids::IdSource;
use crate::pure_state::authorization::{
    abandoned_guard_recovery_authorization_literal, takeover_authorization_literal,
    validate_checkpoint_start_release_confirmation,
};
use crate::pure_state::literals::{claim_reference, guard_release_authorization_literal};
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_subscript, Hashing};
use crate::pyfmt::os::{path_text, py_join, unlink_missing_ok};
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_truthy, py_type_name,
};
use crate::state_io::{guard_lock_is_ours, is_oserror, state_lock, state_transaction, TxOptions};
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn stale_phase(msg: String) -> Error {
    Error::workflow("IllegalCheckpointStartPhaseError", msg)
}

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

/// An error of the git seam, set aside while a 3d primitive (whose bodies return a
/// [`WorkflowError`]) unwinds.
#[derive(Default)]
pub struct Stash(RefCell<Option<Error>>);

impl Stash {
    pub(crate) fn lower(&self, e: Error) -> WorkflowError {
        match e {
            Error::Workflow(w) => w,
            git => {
                *self.0.borrow_mut() = Some(git);
                WorkflowError::builtin("RuntimeError", "a git error set aside")
            }
        }
    }

    pub(crate) fn raise(&self, w: WorkflowError) -> Error {
        self.0.borrow_mut().take().unwrap_or(Error::Workflow(w))
    }
}

/// `with state_lock(repo_root): body()`.
pub(crate) fn with_state_lock<T>(repo_root: &Path, body: impl FnOnce() -> R<T>) -> R<T> {
    let stash = Stash::default();
    state_lock(repo_root, Path::new(STATE_LOCK_PATH), || {
        body().map_err(|e| stash.lower(e))
    })
    .map_err(|w| stash.raise(w))
}

/// `_load_json(repo_root / path) or {}`.
fn load_state_or_empty(path: &Path) -> R<Value> {
    Ok(match load_json(path)? {
        Some(v) if py_truthy(&v) => v,
        _ => Value::Object(Map::new()),
    })
}

/// `owner_token` of a validated claim, as the `str` `validate_claim` guarantees.
fn token_of(claim: &Value) -> R<String> {
    match py_subscript(claim, "owner_token")? {
        Value::String(s) => Ok(s.clone()),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "a claim's owner_token is a str, not {} (outside the parity domain, D-007)",
                py_type_name(other)
            ),
        )),
    }
}

/// A `str` or `null` of the evidence that feeds a typed guard request.
fn opt_str(v: &Value, what: &str) -> R<Option<String>> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "{what} is a str or None, not {} (outside the parity domain, D-007)",
                py_type_name(other)
            ),
        )),
    }
}

/// `x + 1` of a decoded JSON value: an `int` (a `bool` counts), else the `TypeError` of CPython.
pub(crate) fn plus_one(v: &Value) -> R<Value> {
    match v {
        Value::Bool(b) => Ok(Value::from(i64::from(*b) + 1)),
        Value::Number(_) => match PyInt::from_value(v) {
            Some(n) => Ok(n.plus_one().to_value()),
            None => Err(Error::builtin(
                "TypeError",
                "a float counter (outside the parity domain, D-007)",
            )),
        },
        Value::String(_) => Err(Error::builtin(
            "TypeError",
            "can only concatenate str (not \"int\") to str",
        )),
        Value::Array(_) => Err(Error::builtin(
            "TypeError",
            "can only concatenate list (not \"int\") to list",
        )),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "unsupported operand type(s) for +: '{}' and 'int'",
                py_type_name(other)
            ),
        )),
    }
}

/// `x.get(key, default)` of a dict whose key is any JSON value: a non-dict is the
/// `AttributeError`, an unhashable key the `TypeError`; only a `str` can be found.
fn dict_get<'a>(x: &'a Value, key: &Value) -> R<Option<&'a Value>> {
    py_get(x, "")?;
    py_key(key, Hashing::DictKey)?;
    match key {
        Value::String(s) => Ok(py_get(x, s)?),
        _ => Ok(None),
    }
}

fn build_record(
    git: &dyn GitRunner,
    ids: &dyn IdSource,
    repo_root: &Path,
    fields: &ClaimFields<'_>,
) -> R<Value> {
    b::build_claim_record(git, ids, repo_root, fields)
}

fn plain_fields<'a>(
    work_item_id: &'a Value,
    checkpoint_id: &'a Value,
    now: &'a Value,
    adopted: &'a Value,
    zero: &'a Value,
    empty: &'a Value,
) -> ClaimFields<'a> {
    ClaimFields {
        work_item_id,
        checkpoint_id,
        now,
        adopted,
        taken_over_from: None,
        takeover_count: zero,
        previous_owner_tokens: empty,
    }
}

// ---------------------------------------------------------------------------
// claim_checkpoint, adopt_claim.
// ---------------------------------------------------------------------------

/// `claim_checkpoint(repo_root, work_item_id, checkpoint_id, *, now)` (workflow_state.py:6287):
/// acquire a fresh-start claim under the lifecycle lock (9) and the state lock (2), after the
/// lag probe and the amendment-witness predicate list and the local phase check.
pub fn claim_checkpoint(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    now: &str,
) -> R<Value> {
    let (wid, cid, now_v) = (sv(work_item_id), sv(checkpoint_id), sv(now));
    let (no, zero, empty) = (Value::Bool(false), Value::from(0), Value::Array(Vec::new()));
    let record = build_record(
        git,
        ids,
        repo_root,
        &plain_fields(&wid, &cid, &now_v, &no, &zero, &empty),
    )?;
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        with_state_lock(repo_root, || {
            enforce_claim_lifecycle(git, temp, repo_root, work_item_id)?;
            let state = load_state_or_empty(&py_join(repo_root, Path::new(DEFAULT_STATE_PATH)))?;
            let empty = Value::Object(Map::new());
            let items = py_get(&state, "work_items")?.unwrap_or(&empty);
            let work_item = py_get(items, work_item_id)?;
            if let Some(item) = work_item.filter(|v| !v.is_null()) {
                let phase = get_v(item, "phase")?;
                py_key(&phase, Hashing::SetElement)?;
                let legal = matches!(&phase, Value::String(p) if CHECKPOINT_START_LEGAL_PHASES.contains(&p.as_str()));
                if !legal {
                    let mut sorted: Vec<String> = CHECKPOINT_START_LEGAL_PHASES
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect();
                    sorted.sort();
                    return Err(stale_phase(format!(
                        "{} is at phase {} -- a checkpoint claim can only be published while \
                         phase is in {} (checked under the repository-global lifecycle lock and \
                         WORKFLOW_STATE.lock immediately before publication, after the amendment \
                         witness check -- D-Repo-Global-Lifecycle, workflow-2.6.0)",
                        py_repr_str(work_item_id),
                        py_repr_value(&phase),
                        py_repr_list(&sorted)
                    )));
                }
            }
            d::claim_or_refuse(git, temp, repo_root, work_item_id, &record)
        })
    })
}

/// `adopt_claim(repo_root, work_item_id, checkpoint_id, *, now, state_rel_path=None)`
/// (workflow_state.py:6673): publish a claim for a checkpoint this worktree already holds
/// `IN_PROGRESS` but never claimed.
#[allow(clippy::too_many_arguments)]
pub fn adopt_claim(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &Value,
    checkpoint_id: &str,
    now: &str,
    state_rel_path: Option<&str>,
) -> R<Value> {
    let state_rel_path = match state_rel_path {
        Some(p) if !p.is_empty() => p,
        _ => DEFAULT_STATE_PATH,
    };
    let state = load_state_or_empty(&py_join(repo_root, Path::new(state_rel_path)))?;
    let work_items = py_get(&state, "work_items")?;
    let mut status = Value::Null;
    if let Some(items @ Value::Object(_)) = work_items {
        if let Some(item @ Value::Object(_)) = dict_get(items, work_item_id)? {
            if let Some(checkpoints @ Value::Object(_)) = py_get(item, "checkpoints")? {
                if let Some(entry @ Value::Object(_)) = py_get(checkpoints, checkpoint_id)? {
                    status = get_v(entry, "status")?;
                }
            }
        }
    }
    if !matches!(&status, Value::String(s) if s == "IN_PROGRESS") {
        return Err(Error::workflow(
            "CheckpointNotInProgressLocallyError",
            format!(
                "{} checkpoint {} is not IN_PROGRESS in this worktree's own {state_rel_path} \
                 (status: {}) -- there is nothing to adopt; adoption never invents an ownership \
                 fact where none exists",
                py_repr_value(work_item_id),
                py_repr_str(checkpoint_id),
                py_repr_value(&status)
            ),
        ));
    }
    // a found entry means the id is a `str` (a decoded dict has only `str` keys)
    let work_item_id = str_of(work_item_id)?;
    let work_item_id = work_item_id.as_str();

    b::verify_dirty_resume_safety(
        git,
        repo_root,
        &sv(work_item_id),
        Path::new(WORKTREE_IDENTITY_PATH),
    )?;
    b::checkpoint_origination_provable(
        git,
        repo_root,
        work_item_id,
        checkpoint_id,
        Some(state_rel_path),
    )?;

    let (wid, cid, now_v) = (sv(work_item_id), sv(checkpoint_id), sv(now));
    let (yes, zero, empty) = (Value::Bool(true), Value::from(0), Value::Array(Vec::new()));
    let record = build_record(
        git,
        ids,
        repo_root,
        &plain_fields(&wid, &cid, &now_v, &yes, &zero, &empty),
    )?;
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        enforce_claim_lifecycle(git, temp, repo_root, work_item_id)?;
        c::guard_mutation_lock(git, repo_root, work_item_id, || {
            b::checkpoint_origination_provable(
                git,
                repo_root,
                work_item_id,
                checkpoint_id,
                Some(state_rel_path),
            )?;
            d::claim_or_refuse(git, temp, repo_root, work_item_id, &record)
        })
    })
}

// ---------------------------------------------------------------------------
// release_checkpoint_start, release_checkpoint_start_confirmed.
// ---------------------------------------------------------------------------

/// `release_checkpoint_start(repo_root, work_item_id, checkpoint_id, *, now,
/// confirmed_claim_ref=None)` (workflow_state.py:6492): release an uncommitted checkpoint start,
/// the `IN_PROGRESS` state entry first and the claim second, as one continuous window.
#[allow(clippy::too_many_arguments)]
pub fn release_checkpoint_start(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    now: &str,
    confirmed_claim_ref: Option<&str>,
) -> R<()> {
    let wid = sv(work_item_id);
    c::lifecycle_lock(git, repo_root, work_item_id, || {
        let (_, _, _, claim) =
            d::classify_checkpoint_start(git, repo_root, &wid, checkpoint_id, None)?;
        if let Some(confirmed) = confirmed_claim_ref {
            if claim_reference(&claim)? != confirmed {
                return Err(mismatch(format!(
                    "{}'s claim for {} changed since you confirmed {} (it is now {}) -- refusing \
                     to release a start you were not shown: run the command again",
                    py_repr_str(work_item_id),
                    py_repr_str(checkpoint_id),
                    py_repr_str(confirmed),
                    py_repr_str(&claim_reference(&claim)?)
                )));
            }
        }
        if d::guard_holder_is_running(git, repo_root, work_item_id)? {
            return Err(unavailable(format!(
                "a guarded window of {} is still running in another process -- refusing to \
                 release {}'s start beside it; let it end, then call again",
                py_repr_str(work_item_id),
                py_repr_str(checkpoint_id)
            )));
        }
        let owner_token = py_subscript(&claim, "owner_token")?.clone();
        let owner_str = token_of(&claim)?;
        let window = d::OwnerWindow {
            checkpoint_id: Some(checkpoint_id),
            step: "release-start",
            step_class: DESTRUCTIVE,
            now,
        };
        d::owner_mutation(
            git,
            temp,
            ids,
            repo_root,
            work_item_id,
            &owner_str,
            &window,
            |_claim| {
                let kind =
                    d::classify_checkpoint_start(git, repo_root, &wid, checkpoint_id, None)?.0;
                if kind == "entry" {
                    let stash = Stash::default();
                    let restored = state_transaction(
                        repo_root,
                        |state: &mut Value| {
                            restore(git, repo_root, work_item_id, checkpoint_id, now, state)
                                .map_err(|e| stash.lower(e))
                        },
                        TxOptions::default(),
                        temp,
                    );
                    restored.map_err(|w| stash.raise(w))?;
                }
                let current = c::resolve_claim(git, repo_root, work_item_id)?;
                let held = b::read_guard(git, repo_root, work_item_id)?;
                let changed = match (&current, &held) {
                    (Some(cur), Some(h)) => {
                        !py_eq(&get_v(cur, "owner_token")?, &owner_token) || {
                            match get_v(h, "lease_id")? {
                                Value::String(s) => !guard_lock_is_ours(&s),
                                other => {
                                    py_key(&other, Hashing::DictKey)?;
                                    true
                                }
                            }
                        }
                    }
                    _ => true,
                };
                if changed {
                    return Err(unavailable(format!(
                        "{}'s claim or guard changed after {}'s entry was restored -- this call \
                         unlinked nothing, and the entry now equals HEAD's: call again to finish \
                         or be refused",
                        py_repr_str(work_item_id),
                        py_repr_str(checkpoint_id)
                    )));
                }
                match unlink_missing_ok(&b::claim_path(git, repo_root, work_item_id)?) {
                    Ok(()) => Ok(()),
                    Err(e) if is_oserror(&e) => Err(unavailable(format!(
                        "cannot remove {}'s claim ({}) -- the entry now equals HEAD's and the \
                         claim was not unlinked: calling again finishes the release",
                        py_repr_str(work_item_id),
                        e.message()
                    ))),
                    Err(e) => Err(e.into()),
                }
            },
        )
    })
}

/// The `restore(state)` mutator of `release_checkpoint_start`.
fn restore(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    now: &str,
    state: &Value,
) -> R<Value> {
    let (kind_now, entry, base, _) = d::classify_checkpoint_start(
        git,
        repo_root,
        &sv(work_item_id),
        checkpoint_id,
        Some(state),
    )?;
    if kind_now != "entry" {
        return Err(Error::workflow(
            "CheckpointNotInProgressLocallyError",
            format!(
                "{} checkpoint {} is no longer IN_PROGRESS",
                py_repr_str(work_item_id),
                py_repr_str(checkpoint_id)
            ),
        ));
    }
    let entry = entry.unwrap_or(Value::Null);
    assert_no_commit_past_start(
        git,
        repo_root,
        work_item_id,
        checkpoint_id,
        &get_v(&entry, "start_commit")?,
        base.as_ref(),
    )?;
    let mut new_state = state.clone();
    let item = match new_state
        .get_mut("work_items")
        .and_then(|w| w.get_mut(work_item_id))
    {
        Some(i) => i,
        None => return Err(Error::builtin("KeyError", py_repr_str(work_item_id))),
    };
    let checkpoints = item
        .get_mut("checkpoints")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::builtin("KeyError", py_repr_str("checkpoints")))?;
    match &base {
        None => {
            checkpoints.shift_remove(checkpoint_id);
        }
        Some(b) => {
            checkpoints.insert(checkpoint_id.to_owned(), b.clone());
        }
    }
    let item_ro = item.clone();
    if py_eq(
        &get_v(&item_ro, "current_checkpoint_id")?,
        &sv(checkpoint_id),
    ) {
        item["current_checkpoint_id"] = Value::Null;
    }
    let revision = match py_get(&item_ro, "state_revision")? {
        Some(v) => v.clone(),
        None => Value::from(1),
    };
    item["state_revision"] = plus_one(&revision)?;
    item["last_transition"] = sv(now);
    Ok(new_state)
}

/// `release_checkpoint_start_confirmed(repo_root, work_item_id, checkpoint_id, *,
/// user_confirmation, now)` (workflow_state.py:6639): `/release-checkpoint-start`'s writer:
/// observe, validate the literal against the observed claim reference, then release with that
/// reference as `confirmed_claim_ref`. Returns the observation it acted on.
#[allow(clippy::too_many_arguments)]
pub fn release_checkpoint_start_confirmed(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &Value,
    checkpoint_id: &str,
    user_confirmation: &Value,
    now: &str,
) -> R<Value> {
    let observed =
        d::observe_checkpoint_start_release(git, repo_root, work_item_id, checkpoint_id)?;
    if py_eq(py_subscript(&observed, "kind")?, &sv("released")) {
        return Ok(observed);
    }
    let claim_ref = py_subscript(&observed, "claim_ref")?.clone();
    validate_checkpoint_start_release_confirmation(
        user_confirmation,
        work_item_id,
        &sv(checkpoint_id),
        &claim_ref,
    )?;
    let confirmed = match &claim_ref {
        Value::String(s) => s.clone(),
        other => {
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "a claim reference is a str, not {} (outside the parity domain, D-007)",
                    py_type_name(other)
                ),
            ))
        }
    };
    release_checkpoint_start(
        git,
        temp,
        ids,
        repo_root,
        b::encode_arg(work_item_id)?,
        checkpoint_id,
        now,
        Some(&confirmed),
    )?;
    Ok(observed)
}

// ---------------------------------------------------------------------------
// take_over_claim, _take_over_claim_window, recover_abandoned_destructive_guard.
// ---------------------------------------------------------------------------

/// The `taken_over_from` of a rotation of `previous`.
fn displaced_record(previous: &Value, oid: &str, evidence: &Value, now: &str) -> R<Value> {
    Ok(obj(vec![
        ("worktree_root", get_v(previous, "worktree_root")?),
        ("worktree_git_dir", get_v(previous, "worktree_git_dir")?),
        ("checkpoint_id", get_v(previous, "checkpoint_id")?),
        ("claimed_at", get_v(previous, "claimed_at")?),
        ("owner_token", get_v(previous, "owner_token")?),
        ("claim_observation_id", sv(oid)),
        ("holder_registered", get_v(evidence, "holder_registered")?),
        ("authorized_at", sv(now)),
    ]))
}

/// `take_over_claim(repo_root, work_item_id, checkpoint_id, *, now, user_authorization,
/// evidence=None, guard_release_authorization=None)` (workflow_state.py:7372): the ordinary way
/// a claim this worktree does not own is removed. `evidence` is the dict
/// [`d::takeover_evidence`] answers (any JSON value is read as Python would).
#[allow(clippy::too_many_arguments)]
pub fn take_over_claim(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    wid_value: &Value,
    checkpoint_id: &str,
    now: &str,
    user_authorization: &Value,
    evidence: Option<&Value>,
    guard_release_authorization: &Value,
) -> R<Value> {
    let gathered;
    let evidence = match evidence {
        Some(e) => e,
        None => {
            gathered = d::takeover_evidence(git, repo_root, b::encode_arg(wid_value)?)?;
            &gathered
        }
    };
    let expected = takeover_authorization_literal(wid_value, evidence, &sv(checkpoint_id))?;
    if !py_eq(user_authorization, &sv(&expected)) {
        return Err(takeover_refused(format!(
            "explicit takeover requires the literal authorization {} derived from the evidence \
             just presented -- refusing to remove a claim on an inference, on a remembered \
             literal, or on evidence the user did not review",
            py_repr_str(&expected)
        )));
    }
    let observed_oid = get_v(evidence, "claim_observation_id")?;
    let guard = get_v(evidence, "guard")?;
    if !guard.is_null() {
        if py_eq(&get_v(&guard, "step_class")?, &sv(DESTRUCTIVE)) {
            return Err(takeover_refused(format!(
                "the holder is inside destructive step {} -- no takeover authorization breaks \
                 that window; resume in the owning session, or, if that worktree is gone, use \
                 the abandoned-guard recovery",
                repr_get(&guard, "step")?
            )));
        }
        let literal = guard_release_authorization_literal(&guard)?;
        if !py_eq(guard_release_authorization, &sv(&literal)) {
            return Err(takeover_refused(format!(
                "a mutation guard was observed; takeover additionally requires the literal {}",
                py_repr_str(&literal)
            )));
        }
    }

    // `.encode()` of the path builders: the first use of the id that is not a `str`
    let work_item_id = b::encode_arg(wid_value)?;
    let path = b::claim_path(git, repo_root, work_item_id)?;
    let replaceable = match py_get(evidence, "claim_replaceable")? {
        Some(v) => py_truthy(v),
        None => true,
    };
    if !replaceable {
        let unreadable = get_v(evidence, "claim_unreadable")?;
        let descriptor = if py_truthy(&unreadable) {
            unreadable
        } else {
            Value::Object(Map::new())
        };
        return Err(takeover_refused(format!(
            "{}'s claim path is a {}, which no documented operation replaces: a rotation \
             publishes by `os.rename` onto that name, and this design never removes a directory \
             it did not create. Remove {} yourself once you have confirmed it holds nothing of \
             yours, then re-run the takeover",
            py_repr_str(work_item_id),
            repr_get(&descriptor, "kind")?,
            py_repr_str(&path_text(&path))
        )));
    }
    if get_v(evidence, "claim_unreadable")?.is_null() {
        assert_not_symlink(&path, "claim record")?;
    }

    if py_eq(&observed_oid, &sv(ABSENT_OBSERVATION)) {
        return c::lifecycle_lock(git, repo_root, work_item_id, || {
            enforce_claim_lifecycle(git, temp, repo_root, work_item_id)?;
            take_over_claim_window(
                git,
                temp,
                ids,
                repo_root,
                work_item_id,
                checkpoint_id,
                now,
                evidence,
                &observed_oid,
                &guard,
            )
        });
    }
    take_over_claim_window(
        git,
        temp,
        ids,
        repo_root,
        work_item_id,
        checkpoint_id,
        now,
        evidence,
        &observed_oid,
        &guard,
    )
}

/// `_take_over_claim_window(repo_root, work_item_id, checkpoint_id, *, now, evidence,
/// observed_oid, guard)` (workflow_state.py:7451): `take_over_claim` steps 3-5, the guarded
/// re-verify-and-rotate window. `guard` is the observed guard or `null`.
#[allow(clippy::too_many_arguments)]
pub fn take_over_claim_window(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    now: &str,
    evidence: &Value,
    observed_oid: &Value,
    guard: &Value,
) -> R<Value> {
    let path = b::claim_path(git, repo_root, work_item_id)?;
    let holder = opt_str(
        &get_v(evidence, "observed_owner_token")?,
        "observed_owner_token",
    )?;
    let authorized = if py_truthy(guard) {
        opt_str(&get_v(guard, "lease_id")?, "the guard's lease_id")?
    } else {
        None
    };
    let lease = d::acquire_guard(
        git,
        temp,
        ids,
        repo_root,
        work_item_id,
        &d::GuardRequest {
            holder_owner_token: holder.as_deref(),
            checkpoint_id: Some(checkpoint_id),
            step: "takeover",
            step_class: ORDINARY,
            now,
            role: "takeover",
            authorized_lease_id: authorized.as_deref(),
        },
    )?;
    let body = (|| -> R<Value> {
        let (current_oid, previous, _error, _unreadable) =
            c::observe_claim(git, repo_root, work_item_id)?;
        if !py_eq(&sv(&current_oid), observed_oid) {
            return Err(takeover_refused(format!(
                "{}'s claim changed between the evidence the user authorized ({}) and this \
                 takeover ({current_oid}) -- refusing, having mutated nothing; present fresh \
                 evidence and obtain a fresh authorization",
                py_repr_str(work_item_id),
                py_str_value(observed_oid)
            )));
        }
        let taken_over_from = match &previous {
            Some(p) => Some(displaced_record(p, &current_oid, evidence, now)?),
            None if current_oid != ABSENT_OBSERVATION => Some(obj(vec![
                ("unreadable_record", Value::Bool(true)),
                ("claim_observation_id", sv(&current_oid)),
                ("authorized_at", sv(now)),
            ])),
            None => None,
        };
        let empty = Value::Object(Map::new());
        let prev = previous.as_ref().unwrap_or(&empty);
        let count = plus_one(&match py_get(prev, "takeover_count")? {
            Some(v) => v.clone(),
            None => Value::from(0),
        })?;
        let mut tokens = match py_get(prev, "previous_owner_tokens")? {
            Some(v) => py_iter(v)?,
            None => Vec::new(),
        };
        if let Some(p) = &previous {
            tokens.push(py_subscript(p, "owner_token")?.clone());
        }
        let (wid, cid, now_v) = (sv(work_item_id), sv(checkpoint_id), sv(now));
        let no = Value::Bool(false);
        let tokens = Value::Array(tokens);
        let record = build_record(
            git,
            ids,
            repo_root,
            &ClaimFields {
                work_item_id: &wid,
                checkpoint_id: &cid,
                now: &now_v,
                adopted: &no,
                taken_over_from: taken_over_from.as_ref(),
                takeover_count: &count,
                previous_owner_tokens: &tokens,
            },
        )?;
        c::establish_or_repair_identity(
            git,
            temp,
            repo_root,
            work_item_id,
            now,
            evidence,
            "takeover",
        )?;
        let unreadable = !get_v(evidence, "claim_unreadable")?.is_null();
        publish_claim_replacing(&path, &record, unreadable, temp)?;
        Ok(record)
    })();
    d::release_guard(git, repo_root, work_item_id, &lease)?;
    body
}

/// `recover_abandoned_destructive_guard(repo_root, work_item_id, checkpoint_id, *, now,
/// user_authorization, evidence=None)` (workflow_state.py:7510): the one escape from a
/// `"destructive"` guard left behind by a holder worktree that no longer exists. Mechanically a
/// takeover whose guard reclamation is `role="recovery"`.
#[allow(clippy::too_many_arguments)]
pub fn recover_abandoned_destructive_guard(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    wid_value: &Value,
    checkpoint_id: &str,
    now: &str,
    user_authorization: &Value,
    evidence: Option<&Value>,
) -> R<Value> {
    let gathered;
    let evidence = match evidence {
        Some(e) => e,
        None => {
            gathered = d::takeover_evidence(git, repo_root, b::encode_arg(wid_value)?)?;
            &gathered
        }
    };
    let wid_repr = py_repr_value(wid_value);
    let guard = get_v(evidence, "guard")?;
    if !get_v(evidence, "guard_error")?.is_null() || guard.is_null() {
        let shown = {
            let e = get_v(evidence, "guard_error")?;
            if py_truthy(&e) {
                py_str_value(&e)
            } else {
                "no guard is held".to_owned()
            }
        };
        return Err(takeover_refused(format!(
            "{wid_repr} has no well-formed mutation guard to recover ({shown}) -- an undecidable \
             guard is cleared by `clear_malformed_guard`, and a work item with no guard needs the \
             ordinary takeover, not this operation"
        )));
    }
    if !py_eq(&get_v(&guard, "step_class")?, &sv(DESTRUCTIVE)) {
        return Err(takeover_refused(format!(
            "{wid_repr}'s guard is {}, not {} -- an ordinary guard is released by the takeover's \
             own guard-release authorization; this operation exists only for the window that \
             authorization can never break",
            repr_get(&guard, "step_class")?,
            py_repr_str(DESTRUCTIVE)
        )));
    }
    let claim = get_v(evidence, "claim")?;
    let claim_undecidable = !get_v(evidence, "error")?.is_null();
    if claim.is_null() && !claim_undecidable {
        return Err(takeover_refused(format!(
            "{wid_repr} has a guard but no claim at all -- a guard with no claim is superseded by \
             construction and is already reclaimable with no authorization; this operation is \
             only for an abandoned window of the current epoch"
        )));
    }
    let replaceable = match py_get(evidence, "claim_replaceable")? {
        Some(v) => py_truthy(v),
        None => true,
    };
    if claim_undecidable && !replaceable {
        let unreadable = get_v(evidence, "claim_unreadable")?;
        let descriptor = if py_truthy(&unreadable) {
            unreadable
        } else {
            Value::Object(Map::new())
        };
        return Err(takeover_refused(format!(
            "{wid_repr}'s claim path is a {}, which no documented operation replaces: a rotation \
             publishes by `os.rename` onto that name, and this design never removes a directory \
             it did not create. Remove {} yourself once you have confirmed it holds nothing of \
             yours, then re-run this recovery",
            repr_get(&descriptor, "kind")?,
            repr_get(evidence, "claim_path")?
        )));
    }
    if claim_undecidable {
        if !py_eq(&get_v(&guard, "checkpoint_id")?, &sv(checkpoint_id)) {
            return Err(takeover_refused(format!(
                "{wid_repr}'s claim is undecidable, so the abandoned guard's own checkpoint {} is \
                 the only durable one -- refusing to recover it as {}",
                repr_get(&guard, "checkpoint_id")?,
                py_repr_str(checkpoint_id)
            )));
        }
        if !matches!(
            get_v(evidence, "guard_holder_registered")?,
            Value::Bool(false)
        ) {
            return Err(takeover_refused(format!(
                "{wid_repr}'s guard is held by worktree {}, which is still registered (currently \
                 {}) -- a registered holder's destructive window is never broken from outside, \
                 and the claim being undecidable does not change that. Resume in that worktree, \
                 move it back to its recorded path if it was relocated, or `git worktree remove` \
                 it if you know it is dead and re-run this recovery",
                repr_get(&guard, "holder_worktree_git_dir")?,
                repr_get(evidence, "guard_holder_current_path")?
            )));
        }
    }
    if !claim.is_null()
        && !py_eq(
            &get_v(&guard, "holder_owner_token")?,
            &get_v(&claim, "owner_token")?,
        )
    {
        return Err(takeover_refused(format!(
            "{wid_repr}'s guard belongs to a superseded epoch (guard token {}, claim token {}) -- \
             it is already reclaimable with no authorization; this operation is only for a guard \
             of the **current** epoch",
            repr_get(&guard, "holder_owner_token")?,
            repr_get(&claim, "owner_token")?
        )));
    }
    if !claim.is_null() && b::claim_is_this_worktree(git, repo_root, &claim)? {
        return Err(takeover_refused(format!(
            "{wid_repr}'s claim is held by this worktree -- an interrupted step of this \
             worktree's own epoch is reclaimed by simply re-entering it; nothing is abandoned \
             from here"
        )));
    }
    if !claim.is_null() && !matches!(get_v(evidence, "holder_registered")?, Value::Bool(false)) {
        return Err(takeover_refused(format!(
            "{wid_repr}'s holder is still a registered worktree of this repository (recorded {}, \
             currently {}) -- a registered holder's destructive window is never broken from \
             outside. Resume in that worktree (a session there reclaims its own interrupted \
             guard), move it back to its recorded path if it was relocated, or `git worktree \
             remove` it if you know it is dead and re-run this recovery",
            repr_get(&claim, "worktree_root")?,
            repr_get(evidence, "holder_current_path")?
        )));
    }
    let expected = abandoned_guard_recovery_authorization_literal(wid_value, evidence)?;
    if !py_eq(user_authorization, &sv(&expected)) {
        return Err(takeover_refused(format!(
            "recovering an abandoned destructive guard requires the literal authorization {}, \
             derived from the evidence just presented -- refusing to break a destructive window \
             on an inference or on a remembered literal",
            py_repr_str(&expected)
        )));
    }

    let observed_oid = get_v(evidence, "claim_observation_id")?;
    let work_item_id = b::encode_arg(wid_value)?;
    let path = b::claim_path(git, repo_root, work_item_id)?;
    if !claim_undecidable {
        assert_not_symlink(&path, "claim record")?;
    }

    let fresh = d::takeover_evidence(git, repo_root, work_item_id)?;
    let fresh_registered = if claim_undecidable {
        get_v(&fresh, "guard_holder_registered")?
    } else {
        get_v(&fresh, "holder_registered")?
    };
    if !matches!(fresh_registered, Value::Bool(false)) {
        let a = get_v(&fresh, "guard_holder_current_path")?;
        let shown = if py_truthy(&a) {
            a
        } else {
            get_v(&fresh, "holder_current_path")?
        };
        return Err(takeover_refused(format!(
            "{wid_repr}'s holder worktree was re-registered at {} after the evidence was taken \
             -- refusing, having mutated nothing",
            py_repr_value(&shown)
        )));
    }
    if !py_eq(
        &get_v(&fresh, "guard_observation_id")?,
        &get_v(evidence, "guard_observation_id")?,
    ) {
        return Err(takeover_refused(format!(
            "{wid_repr}'s mutation guard changed between the evidence the user authorized ({}) \
             and this recovery ({}) -- refusing, having mutated nothing",
            py_str_value(&get_v(evidence, "guard_observation_id")?),
            py_str_value(&get_v(&fresh, "guard_observation_id")?)
        )));
    }
    if !py_eq(&get_v(&fresh, "claim_observation_id")?, &observed_oid) {
        return Err(takeover_refused(format!(
            "{wid_repr}'s claim changed between the evidence the user authorized ({}) and this \
             recovery ({}) -- refusing, having mutated nothing; present fresh evidence and \
             obtain a fresh authorization",
            py_str_value(&observed_oid),
            py_str_value(&get_v(&fresh, "claim_observation_id")?)
        )));
    }

    let holder = opt_str(
        &get_v(evidence, "observed_owner_token")?,
        "observed_owner_token",
    )?;
    let authorized = opt_str(&get_v(&guard, "lease_id")?, "the guard's lease_id")?;
    let lease = d::acquire_guard(
        git,
        temp,
        ids,
        repo_root,
        work_item_id,
        &d::GuardRequest {
            holder_owner_token: holder.as_deref(),
            checkpoint_id: Some(checkpoint_id),
            step: "recover-abandoned-guard",
            step_class: ORDINARY,
            now,
            role: "recovery",
            authorized_lease_id: authorized.as_deref(),
        },
    )?;
    let body = (|| -> R<Value> {
        let (current_oid, previous, _error, current_unreadable) =
            c::observe_claim(git, repo_root, work_item_id)?;
        if !py_eq(&sv(&current_oid), &observed_oid) {
            return Err(takeover_refused(format!(
                "{wid_repr}'s claim changed between the evidence the user authorized ({}) and \
                 this recovery ({current_oid}) -- refusing; the claim was modified outside this \
                 contract, since no sanctioned rotation is possible without the guard this \
                 operation holds",
                py_str_value(&observed_oid)
            )));
        }
        let previous = match previous {
            Some(p) if py_truthy(&p) => p,
            _ => Value::Object(Map::new()),
        };
        let taken_over_from = obj(vec![
            ("worktree_root", get_v(&previous, "worktree_root")?),
            ("worktree_git_dir", get_v(&previous, "worktree_git_dir")?),
            ("checkpoint_id", get_v(&previous, "checkpoint_id")?),
            ("claimed_at", get_v(&previous, "claimed_at")?),
            ("owner_token", get_v(&previous, "owner_token")?),
            ("claim_observation_id", sv(&current_oid)),
            ("holder_registered", Value::Bool(false)),
            ("authorized_at", sv(now)),
            ("claim_was_undecidable", Value::Bool(claim_undecidable)),
            (
                "claim_unreadable",
                current_unreadable.unwrap_or(Value::Null),
            ),
            ("epoch_chain_lost", Value::Bool(claim_undecidable)),
            (
                "recovered_from_abandoned_guard",
                obj(vec![
                    ("lease_id", get_v(&guard, "lease_id")?),
                    ("step", get_v(&guard, "step")?),
                    ("step_class", get_v(&guard, "step_class")?),
                    (
                        "guard_observation_id",
                        get_v(evidence, "guard_observation_id")?,
                    ),
                    (
                        "holder_worktree_git_dir",
                        get_v(&guard, "holder_worktree_git_dir")?,
                    ),
                ]),
            ),
        ]);
        let mut displaced = match py_get(&previous, "previous_owner_tokens")? {
            Some(v) => py_iter(v)?,
            None => Vec::new(),
        };
        let owner = get_v(&previous, "owner_token")?;
        if py_truthy(&owner) {
            displaced.push(py_subscript(&previous, "owner_token")?.clone());
        } else {
            let holder_token = get_v(&guard, "holder_owner_token")?;
            if py_truthy(&holder_token) {
                displaced.push(py_subscript(&guard, "holder_owner_token")?.clone());
            }
        }
        let count = plus_one(&match py_get(&previous, "takeover_count")? {
            Some(v) => v.clone(),
            None => Value::from(0),
        })?;
        let (wid, cid, now_v) = (sv(work_item_id), sv(checkpoint_id), sv(now));
        let no = Value::Bool(false);
        let tokens = Value::Array(displaced);
        let record = build_record(
            git,
            ids,
            repo_root,
            &ClaimFields {
                work_item_id: &wid,
                checkpoint_id: &cid,
                now: &now_v,
                adopted: &no,
                taken_over_from: Some(&taken_over_from),
                takeover_count: &count,
                previous_owner_tokens: &tokens,
            },
        )?;
        c::establish_or_repair_identity(
            git,
            temp,
            repo_root,
            work_item_id,
            now,
            evidence,
            "recovery",
        )?;
        publish_claim_replacing(&path, &record, claim_undecidable, temp)?;
        Ok(record)
    })();
    d::release_guard(git, repo_root, work_item_id, &lease)?;
    body
}

// ---------------------------------------------------------------------------
// resolve_checkpoint_ownership.
// ---------------------------------------------------------------------------

/// What step 1c answers: `(outcome, checkpoint_id, owner_token)`; `None` is `null`.
pub type Ownership = (&'static str, Value, Value);

/// `resolve_checkpoint_ownership(repo_root, work_item, work_item_id, selected_id, *, now)`
/// (workflow_state.py:9419): `/milestone-implement`'s step 1c. Every refusal raised from the
/// dirty-resume check on carries the ownership evidence (`_attach_ownership_evidence`).
/// `work_item` is the state's item (decoded JSON of any shape), `selected_id` the id
/// `select_next_checkpoint` answered or `null`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_checkpoint_ownership(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    ids: &dyn IdSource,
    repo_root: &Path,
    work_item: &Value,
    work_item_id: &str,
    selected_id: &Value,
    now: &str,
) -> R<Ownership> {
    let empty = Value::Object(Map::new());
    let checkpoints = py_get(work_item, "checkpoints")?.unwrap_or(&empty);
    let current_id = get_v(work_item, "current_checkpoint_id")?;
    let status_of_current = {
        let found = dict_get(checkpoints, &current_id)?.unwrap_or(&empty);
        get_v(found, "status")?
    };
    let local_in_progress = if matches!(&status_of_current, Value::String(s) if s == "IN_PROGRESS")
    {
        current_id.clone()
    } else {
        Value::Null
    };
    let claim = c::resolve_claim(git, repo_root, work_item_id)?;

    if claim.is_none() && local_in_progress.is_null() {
        if selected_id.is_null() {
            return Ok((NO_CHECKPOINT, Value::Null, Value::Null));
        }
        return Ok((FRESH, selected_id.clone(), Value::Null));
    }

    let outcome = (|| -> R<Ownership> {
        b::verify_dirty_resume_safety(
            git,
            repo_root,
            &sv(work_item_id),
            Path::new(WORKTREE_IDENTITY_PATH),
        )?;
        if let Some(claim) = &claim {
            if !b::claim_is_this_worktree(git, repo_root, claim)? {
                return Err(other_worktree(format!(
                    "{} checkpoint {} is claimed by worktree {}",
                    py_repr_str(work_item_id),
                    repr_get(claim, "checkpoint_id")?,
                    repr_get(claim, "worktree_root")?
                )));
            }
        }
        if !local_in_progress.is_null() {
            let Some(claim) = &claim else {
                if !selected_id.is_null() && !py_eq(selected_id, &local_in_progress) {
                    return Err(mismatch(format!(
                        "{}'s WORKFLOW_STATE.json records {} IN_PROGRESS but selection resolved \
                         {} -- reporting rather than guessing which is right",
                        py_repr_str(work_item_id),
                        py_repr_value(&local_in_progress),
                        py_repr_value(selected_id)
                    )));
                }
                let local = str_of(&local_in_progress)?;
                let adopted = adopt_claim(
                    git,
                    temp,
                    ids,
                    repo_root,
                    &sv(work_item_id),
                    &local,
                    now,
                    None,
                )?;
                return Ok((
                    RESUME,
                    local_in_progress.clone(),
                    get_v(&adopted, "owner_token")?,
                ));
            };
            let claimed_id = get_v(claim, "checkpoint_id")?;
            if !py_eq(&local_in_progress, &claimed_id)
                || (!selected_id.is_null() && !py_eq(selected_id, &claimed_id))
            {
                return Err(mismatch(format!(
                    "this worktree claims {} checkpoint {}, its WORKFLOW_STATE.json records {} \
                     IN_PROGRESS, and selection resolved {} -- reporting rather than guessing \
                     which is right",
                    py_repr_str(work_item_id),
                    py_repr_value(&claimed_id),
                    py_repr_value(&local_in_progress),
                    py_repr_value(selected_id)
                )));
            }
            return Ok((RESUME, claimed_id, get_v(claim, "owner_token")?));
        }

        let claim = claim
            .as_ref()
            .expect("a claim exists when nothing is IN_PROGRESS");
        let claimed_id = get_v(claim, "checkpoint_id")?;
        let local_status = {
            let found = dict_get(checkpoints, &claimed_id)?.unwrap_or(&empty);
            get_v(found, "status")?
        };
        if local_status.is_null() {
            if !selected_id.is_null() && !py_eq(selected_id, &claimed_id) {
                return Err(mismatch(format!(
                    "this worktree claims {} checkpoint {} with no local state entry, but \
                     selection resolved {} -- reporting rather than guessing",
                    py_repr_str(work_item_id),
                    py_repr_value(&claimed_id),
                    py_repr_value(selected_id)
                )));
            }
            return Ok((CONTINUE_CLAIM, claimed_id, get_v(claim, "owner_token")?));
        }
        if matches!(&local_status, Value::String(s) if s == "COMPLETE") {
            let cid = str_of(&claimed_id)?;
            let durable = t::committed_checkpoint_status(git, repo_root, work_item_id, &cid, None)?;
            if matches!(&durable, Some(Value::String(s)) if s == "COMPLETE") {
                d::release_checkpoint(
                    git,
                    temp,
                    ids,
                    repo_root,
                    work_item_id,
                    &cid,
                    &token_of(claim)?,
                    now,
                )?;
                if selected_id.is_null() {
                    return Ok((NO_CHECKPOINT, Value::Null, Value::Null));
                }
                return Ok((FRESH, selected_id.clone(), Value::Null));
            }
            return Err(mismatch(format!(
                "this worktree's claim on {} checkpoint {} shows COMPLETE in the working tree \
                 but {} in the committed state at HEAD -- refusing to release a claim whose \
                 completion is not durable",
                py_repr_str(work_item_id),
                py_repr_value(&claimed_id),
                py_repr_value(&durable.unwrap_or(Value::Null))
            )));
        }
        Err(mismatch(format!(
            "this worktree holds a claim on {} checkpoint {}, but its WORKFLOW_STATE.json records \
             status {} with nothing IN_PROGRESS -- reporting rather than guessing whether to \
             resume or discard",
            py_repr_str(work_item_id),
            py_repr_value(&claimed_id),
            py_repr_value(&local_status)
        )))
    })();
    match outcome {
        Ok(o) => Ok(o),
        Err(Error::Workflow(mut exc)) => {
            b::attach_ownership_evidence(
                git,
                repo_root,
                &mut exc,
                &sv(work_item_id),
                claim.as_ref(),
            )?;
            Err(Error::Workflow(exc))
        }
        Err(other) => {
            // `except Exception` takes the git seam's errors too: the evidence is attached to a
            // scratch exception that travels with the error (its calls can still fail and replace it).
            let mut scratch = WorkflowError::builtin("Exception", other.message());
            b::attach_ownership_evidence(
                git,
                repo_root,
                &mut scratch,
                &sv(work_item_id),
                claim.as_ref(),
            )?;
            Err(Error::Carried(Box::new(other), Box::new(scratch)))
        }
    }
}

/// The `str` of an id the state or a claim holds (`validate_claim` and the state's keys are
/// `str`; any other type is outside the domain, D-007).
fn str_of(v: &Value) -> R<String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "a checkpoint id is a str, not {} (outside the parity domain, D-007)",
                py_type_name(other)
            ),
        )),
    }
}

/// The `ownership_evidence` attribute of an error, `None` when absent.
pub fn ownership_evidence_of(e: &Error) -> Option<Value> {
    match e {
        Error::Workflow(w) => match w.attr("ownership_evidence") {
            Some(Attr::Json(v)) => Some(v.clone()),
            _ => None,
        },
        Error::Carried(_, w) => match w.attr("ownership_evidence") {
            Some(Attr::Json(v)) => Some(v.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plus_one_is_python_addition_of_one() {
        assert_eq!(plus_one(&json!(1)).unwrap(), json!(2));
        assert_eq!(plus_one(&json!(-1)).unwrap(), json!(0));
        assert_eq!(plus_one(&json!(true)).unwrap(), json!(2));
        assert_eq!(plus_one(&json!(false)).unwrap(), json!(1));
        assert_eq!(
            plus_one(&json!(10u64.pow(19))).unwrap().to_string(),
            "10000000000000000001"
        );
        let text = |v: Value| plus_one(&v).unwrap_err().message();
        assert_eq!(
            text(json!("1")),
            "can only concatenate str (not \"int\") to str"
        );
        assert_eq!(
            text(json!([1])),
            "can only concatenate list (not \"int\") to list"
        );
        assert_eq!(
            text(json!(null)),
            "unsupported operand type(s) for +: 'NoneType' and 'int'"
        );
        assert_eq!(
            text(json!({})),
            "unsupported operand type(s) for +: 'dict' and 'int'"
        );
    }

    #[test]
    fn dict_get_checks_the_container_before_the_key() {
        let d = json!({"a": 1});
        assert_eq!(dict_get(&d, &json!("a")).unwrap(), Some(&json!(1)));
        assert_eq!(dict_get(&d, &json!(5)).unwrap(), None);
        assert_eq!(dict_get(&d, &json!(null)).unwrap(), None);
        // a list is no dict: the attribute is looked up first, whatever the key
        let e = dict_get(&json!([1]), &json!([2])).unwrap_err();
        assert_eq!(e.message(), "'list' object has no attribute 'get'");
        let e = dict_get(&d, &json!(["x"])).unwrap_err();
        assert_eq!(
            e.message(),
            "cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    #[test]
    fn a_git_error_set_aside_by_a_primitive_comes_back_unchanged() {
        let stash = Stash::default();
        let git_error = Error::Git(crate::git::GitError::CalledProcess {
            returncode: 128,
            cmd: vec!["git".into(), "x".into()],
            stdout: crate::git::Captured::Bytes(Vec::new()),
            stderr: crate::git::Captured::Bytes(Vec::new()),
            positional_output: false,
        });
        let lowered = stash.lower(git_error.clone());
        assert_eq!(lowered.class(), "RuntimeError");
        assert_eq!(stash.raise(lowered), git_error);
        // a named error passes through untouched and leaves nothing behind
        let named = Error::workflow("CheckpointOwnershipUnavailableError", "m");
        let lowered = stash.lower(named.clone());
        assert_eq!(stash.raise(lowered), named);
    }

    #[test]
    fn token_and_optional_strings_follow_the_claim_validation() {
        assert_eq!(token_of(&json!({"owner_token": "t"})).unwrap(), "t");
        assert!(token_of(&json!({"owner_token": 5})).is_err());
        assert!(token_of(&json!({})).is_err());
        assert_eq!(opt_str(&json!(null), "x").unwrap(), None);
        assert_eq!(opt_str(&json!("a"), "x").unwrap(), Some("a".to_owned()));
        assert!(opt_str(&json!(5), "x").is_err());
    }

    #[test]
    fn the_displaced_record_keeps_the_evidence_fields_in_order() {
        let previous = json!({"worktree_root": "/r", "owner_token": "t"});
        let evidence = json!({"holder_registered": false});
        let shown = displaced_record(&previous, "oid", &evidence, "now").unwrap();
        let keys: Vec<&String> = shown.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "worktree_root",
                "worktree_git_dir",
                "checkpoint_id",
                "claimed_at",
                "owner_token",
                "claim_observation_id",
                "holder_registered",
                "authorized_at"
            ]
        );
        assert_eq!(shown["worktree_git_dir"], json!(null));
        assert_eq!(shown["holder_registered"], json!(false));
    }

    #[test]
    fn a_carried_git_error_keeps_its_class_text_and_evidence() {
        let mut scratch = WorkflowError::builtin("Exception", "x");
        scratch.set_attr("ownership_evidence", Attr::Json(json!({"escape": "e"})));
        let inner = Error::builtin("UnicodeDecodeError", "boom");
        let carried = Error::Carried(Box::new(inner.clone()), Box::new(scratch));
        assert_eq!(carried.class_name(), "UnicodeDecodeError");
        assert_eq!(carried.message(), "boom");
        assert_eq!(
            ownership_evidence_of(&carried),
            Some(json!({"escape": "e"}))
        );
        assert_eq!(ownership_evidence_of(&inner), None);
    }
}
