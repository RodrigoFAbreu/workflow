//! Step 5h of the port: the plan-approval takeover evidence and the takeover itself, the two
//! takeover literals, the materialisation and freshness checks of `/approve-review plan` step 8b
//! and the post-commit failure classification (`workflow_state.py` of Workflow 2.29.22, line
//! numbers per function). The guard pieces they build on (`_acquire_plan_approval_guard_locked`,
//! `_release_plan_approval_guard_locked`, `plan_approval_guard_path`, the release literal, the
//! readers) live in [`crate::plan_guard`] (slice 3d), and `_forget_inherited_guard_locks` in
//! [`crate::state_io`], beside the holder-lock table it clears.
//!
//! Every value read from a journal, an evidence dict, a guard or a state is a decoded `Value`
//! and is converted at the Python's point (D-011): `x.get(k)` of a non-dict is the
//! `AttributeError`, `x[k]` the `KeyError`/`TypeError`, `==` and `!=` are Python's (`1 == True`),
//! `dict.get(work_item_id)` hashes the id first, f-strings show `str()`. `work_item_id` and `now`
//! of the takeover are the invoking command's values (`&str`).

use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{
    DESTRUCTIVE, PLAN_APPROVAL_MATERIALIZE_NOOP, PLAN_APPROVAL_MATERIALIZE_WRITE,
    POST_COMMIT_FAILURE_RECORD_OR_INPUT, POST_COMMIT_FAILURE_TREE_CONTENT,
};
use crate::errors::{is_a, WorkflowError};
use crate::git::GitRunner;
use crate::git_transitions_5d::classify_plan_approval_outcome;
use crate::git_transitions_5e_claims::plus_one;
use crate::git_transitions_5f::lexists;
use crate::git_transitions_5g2::get_by;
use crate::ids::IdSource;
use crate::json::compact_sorted_bytes;
use crate::plan_guard::{
    acquire_plan_approval_guard_values, plan_approval_guard_path,
    plan_approval_guard_release_authorization_literal, read_plan_approval_guard,
    read_plan_approval_journal, read_plan_approval_owner_progress,
    read_plan_approval_owner_progress_value, refuse_unless_takeover_may_break_plan_approval_guard,
    release_plan_approval_guard, replace_plan_approval_journal, require_plan_approval_owner_token,
    AcquireValues,
};
use crate::pure_state::paths::plan_approval_journal_path;
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::{py_get, py_iter, py_subscript};
use crate::pyfmt::os::{path_text, py_join, py_parent, read_bytes, unlink_missing_ok};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_str_value, py_truthy};
use crate::state_io::link;
use crate::state_reader::load_json;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

const NULL: Value = Value::Null;

fn sv(s: &str) -> Value {
    Value::String(s.to_owned())
}

fn refused(message: String) -> Error {
    Error::workflow("PlanApprovalTakeoverRefusedError", message)
}

fn in_progress(message: &str) -> Error {
    Error::workflow("PlanApprovalTakeoverInProgressError", message)
}

/// `x or {}` of a value.
fn or_empty(v: Value) -> Value {
    if py_truthy(&v) {
        v
    } else {
        Value::Object(Map::new())
    }
}

/// `x.get(key)` of a value that must be a dict, `None` (JSON `null`) when absent.
fn get_or_null(x: &Value, key: &str) -> Result<Value, WorkflowError> {
    Ok(py_get(x, key)?.cloned().unwrap_or(Value::Null))
}

// ---------------------------------------------------------------------------
// The pure helpers.
// ---------------------------------------------------------------------------

/// `plan_approval_takeover_authorization_literal(evidence)` (line 4070): names the journal's
/// `work_item_id`, the observed `owner_token` and the observed `step_seq` (`none` without a
/// truthy progress record), each formatted with `str()`.
pub fn plan_approval_takeover_authorization_literal(
    evidence: &Value,
) -> Result<String, WorkflowError> {
    let progress = get_or_null(evidence, "progress")?;
    let step_seq = if py_truthy(&progress) {
        py_str_value(py_subscript(&progress, "step_seq")?)
    } else {
        "none".to_owned()
    };
    let work_item_id = py_subscript(py_subscript(evidence, "journal")?, "work_item_id")?;
    let owner_token = get_or_null(evidence, "owner_token")?;
    Ok(format!(
        "take over {} plan-approval transaction owner {} step_seq {step_seq}",
        py_str_value(work_item_id),
        py_str_value(&owner_token)
    ))
}

/// `classify_post_commit_verification_failure(exc)` (line 3066): `TREE_CONTENT` for an instance
/// of one of the five tree-content classes (`isinstance`, so a subclass counts),
/// `RECORD_OR_INPUT` for anything else. Pure.
pub fn classify_post_commit_verification_failure(exc: &Error) -> &'static str {
    const TREE_CONTENT: [&str; 5] = [
        "CommittedStateBlobMismatchError",
        "CommittedBlobMismatchError",
        "CommittedProtectedContentMismatchError",
        "PostApprovalManifestMismatchError",
        "AbsentProtectedPathError",
    ];
    let class = exc.class_name();
    if TREE_CONTENT.iter().any(|c| is_a(class, c)) {
        POST_COMMIT_FAILURE_TREE_CONTENT
    } else {
        POST_COMMIT_FAILURE_RECORD_OR_INPUT
    }
}

/// `(state.get("work_items") or {}).get(work_item_id)`.
fn entry_of(state: &Value, work_item_id: &Value) -> R<Value> {
    let items = or_empty(get_or_null(state, "work_items")?);
    get_by(&items, work_item_id)
}

/// `classify_plan_approval_materialize_target(repo_root, work_item_id, pre_state, post_state, *,
/// state_path)` (line 4632): compares only `work_items[work_item_id]` of the current working
/// state (`_load_json(repo_root / state_path) or {}`), of `pre_state` and of `post_state`, read in
/// that order: `NOOP` when the current entry equals the post entry, `WRITE` when it equals the pre
/// entry, else `PlanApprovalMaterializeDivergentEntryError`.
pub fn classify_plan_approval_materialize_target(
    repo_root: &Path,
    work_item_id: &Value,
    pre_state: &Value,
    post_state: &Value,
    state_path: &Path,
) -> R<&'static str> {
    let current_state = match load_json(&py_join(repo_root, state_path))? {
        Some(v) => or_empty(v),
        None => Value::Object(Map::new()),
    };
    let current_entry = entry_of(&current_state, work_item_id)?;
    let pre_entry = entry_of(pre_state, work_item_id)?;
    let post_entry = entry_of(post_state, work_item_id)?;
    if py_eq(&current_entry, &post_entry) {
        return Ok(PLAN_APPROVAL_MATERIALIZE_NOOP);
    }
    if py_eq(&current_entry, &pre_entry) {
        return Ok(PLAN_APPROVAL_MATERIALIZE_WRITE);
    }
    Err(Error::workflow(
        "PlanApprovalMaterializeDivergentEntryError",
        format!(
            "{}'s own work_items entry in the current working tree matches neither the \
             journal's pre-transaction entry nor its post-transaction entry -- something else \
             wrote to this work item's own state between journal-open and materialization; \
             refusing to guess which value is correct",
            py_str_value(work_item_id)
        ),
    ))
}

/// `plan_approval_state_matches_pre_transaction(repo_root, expected_pre_procedure_state_sha256,
/// *, state_path)` (line 4681): the sha256 hex digest of `(repo_root / state_path).read_bytes()`
/// `==` the expected value (only an equal `str` matches); a failed read raises its `OSError`.
pub fn plan_approval_state_matches_pre_transaction(
    repo_root: &Path,
    expected_pre_procedure_state_sha256: &Value,
    state_path: &Path,
) -> R<bool> {
    let path = py_join(repo_root, state_path);
    let bytes = read_bytes(&path).map_err(|f| f.exception(&path))?;
    let digest = sha256_hex(&bytes);
    Ok(matches!(expected_pre_procedure_state_sha256, Value::String(s) if *s == digest))
}

// ---------------------------------------------------------------------------
// The evidence and the takeover.
// ---------------------------------------------------------------------------

/// `plan_approval_takeover_evidence(repo_root, journal_path, guard_path)` (line 4052): the
/// journal, its owner token, that owner's progress record, the guard and the transaction's
/// outcome, gathered without mutating anything; every value `None` when no journal is open.
/// Key order: `journal`, `owner_token`, `progress`, `guard`, `outcome`.
pub fn plan_approval_takeover_evidence(
    git: &dyn GitRunner,
    repo_root: &Path,
    journal_path: &Path,
    guard_path: &Path,
) -> R<Value> {
    let mut out = Map::new();
    let Some(journal) = read_plan_approval_journal(repo_root, journal_path)? else {
        for key in ["journal", "owner_token", "progress", "guard", "outcome"] {
            out.insert(key.into(), Value::Null);
        }
        return Ok(Value::Object(out));
    };
    // `journal["owner_token"]`: the reader has validated it as a `str`
    let owner_token = py_subscript(&journal, "owner_token")?.clone();
    let progress = read_plan_approval_owner_progress(repo_root, &py_str_value(&owner_token))?;
    let guard = read_plan_approval_guard(repo_root, guard_path)?;
    let outcome = classify_plan_approval_outcome(git, repo_root, &journal)?;
    out.insert("journal".into(), journal);
    out.insert("owner_token".into(), owner_token);
    out.insert("progress".into(), progress.unwrap_or(Value::Null));
    out.insert("guard".into(), guard.unwrap_or(Value::Null));
    out.insert("outcome".into(), sv(outcome));
    Ok(Value::Object(out))
}

/// The keyword arguments of `take_over_plan_approval_transaction`.
pub struct TakeoverArgs<'a> {
    /// The target the invoking command resolved.
    pub work_item_id: &'a str,
    pub now: &'a str,
    /// `None` is `Value::Null`.
    pub user_authorization: &'a Value,
    /// `None` (or a JSON `null`): gathered by `plan_approval_takeover_evidence`.
    pub evidence: Option<&'a Value>,
    /// `None` is `Value::Null`.
    pub guard_release_authorization: &'a Value,
    pub journal_path: &'a Path,
    pub guard_path: &'a Path,
}

/// `take_over_plan_approval_transaction(repo_root, *, work_item_id, now, user_authorization,
/// evidence, guard_release_authorization, journal_path, guard_path)` (line 4093): the explicit
/// ownership transfer. Returns the fresh owner token.
///
/// 1. gather the evidence when none is given; no journal is `NoPlanApprovalTransactionError`
/// 2. the journal's `work_item_id` must equal the resolved one
///    (`PlanApprovalTakeoverWorkItemMismatchError`)
/// 3. the authorization must be the takeover literal; an observed guard must not be destructive
///    and needs the guard-release literal too (`PlanApprovalTakeoverRefusedError`); then, whatever
///    owner token the evidence carries, the evidence is checked against a fresh read of the live
///    journal, progress record and guard before anything is touched
///    (`refuse_unless_takeover_evidence_is_current`, Workflow 2.29.22)
/// 4. `os.link` the journal onto `PLAN_APPROVAL_JOURNAL.claim.<T>` (`T = evidence["owner_token"]`);
///    a claim left by a dead attempt of the same epoch is cleared once and the link retried;
///    otherwise `PlanApprovalTakeoverInProgressError`
/// 5. acquire the guard (`step="takeover"`, `role="takeover"`, the observed guard's lease as the
///    authorized one)
/// 6. under the guard, the authoritative checks: re-read the journal and, for a journal of the
///    observed epoch, `T`'s progress; an owner token or a `step_seq`/`updated_at` that moved
///    refuses; a live journal of another work item (`PlanApprovalTakeoverWorkItemMismatchError`)
///    or one whose canonical serialization is not the presented evidence's journal's
///    (`PlanApprovalTakeoverRefusedError`) refuses; each refusal here ends with what it leaves
///    (`TAKEOVER_REFUSED_UNDER_GUARD`); else rotate the journal (fresh token,
///    `takeover_count + 1`, `T` appended to `previous_owner_tokens`)
/// 7. release the guard on every exit (a failing release replaces the outcome)
pub fn take_over_plan_approval_transaction(
    git: &dyn GitRunner,
    ids: &dyn IdSource,
    temp: &dyn TempRoot,
    repo_root: &Path,
    a: &TakeoverArgs<'_>,
) -> R<String> {
    let gathered;
    let evidence = match a.evidence.filter(|e| !e.is_null()) {
        Some(e) => e,
        None => {
            gathered =
                plan_approval_takeover_evidence(git, repo_root, a.journal_path, a.guard_path)?;
            &gathered
        }
    };
    if get_or_null(evidence, "journal")?.is_null() {
        return Err(Error::workflow(
            "NoPlanApprovalTransactionError",
            "no plan-approval transaction is open -- nothing to take over",
        ));
    }
    // Workflow 2.29.20: the observed token names the claim file and the progress record read
    // below, so only the minted shape is accepted, before any file is touched.
    require_plan_approval_owner_token(
        &get_or_null(evidence, "owner_token")?,
        "the takeover evidence",
    )?;
    let journal_work_item_id = py_subscript(py_subscript(evidence, "journal")?, "work_item_id")?;
    if !py_eq(journal_work_item_id, &sv(a.work_item_id)) {
        let shown = py_repr_value(journal_work_item_id);
        return Err(Error::workflow(
            "PlanApprovalTakeoverWorkItemMismatchError",
            format!(
                "the open plan-approval transaction belongs to work item {shown}, but this \
                 invocation resolved {} as its target -- refusing to take over, and complete, \
                 another work item's approval under this one's invocation; re-run the command \
                 targeting {shown} if that transaction is the one that should be resumed",
                py_repr_str(a.work_item_id)
            ),
        ));
    }
    let expected = plan_approval_takeover_authorization_literal(evidence)?;
    if !py_eq(a.user_authorization, &sv(&expected)) {
        return Err(refused(format!(
            "explicit takeover requires the literal authorization {} derived from the evidence \
             just presented -- refusing to take over a transaction on an inference or a \
             remembered literal",
            py_repr_str(&expected)
        )));
    }
    let guard = get_or_null(evidence, "guard")?;
    if !guard.is_null() {
        if py_eq(&get_or_null(&guard, "step_class")?, &sv(DESTRUCTIVE)) {
            return Err(refused(format!(
                "the owner is inside destructive step {} -- no takeover authorization breaks \
                 that window; resume in the owning session, or, if it is genuinely gone, remove \
                 {} by hand once that is independently established",
                py_repr_value(&get_or_null(&guard, "step")?),
                path_text(&plan_approval_guard_path(repo_root, a.guard_path))
            )));
        }
        let expected_guard_release = plan_approval_guard_release_authorization_literal(&guard)?;
        if !py_eq(a.guard_release_authorization, &sv(&expected_guard_release)) {
            return Err(refused(format!(
                "a mutation guard was observed; takeover additionally requires the literal {}",
                py_repr_str(&expected_guard_release)
            )));
        }
    }

    let observed_token = py_subscript(evidence, "owner_token")?.clone();
    let full_journal_path = plan_approval_journal_path(repo_root, a.journal_path);
    let claim_path = py_join(
        &py_parent(&full_journal_path),
        Path::new(&format!(
            "PLAN_APPROVAL_JOURNAL.claim.{}",
            py_str_value(&observed_token)
        )),
    );
    // `guard.get("lease_id") if guard else None`: by now a non-`None` guard is a dict, so this
    // cannot raise and may be read before the claim
    let authorized = if py_truthy(&guard) {
        Some(get_or_null(&guard, "lease_id")?)
    } else {
        None
    };
    // Workflow 2.29.22, step 2a: the presented evidence against a fresh read of the live state,
    // whatever owner token it carries, before the claim and the guard.
    refuse_unless_takeover_evidence_is_current(
        repo_root,
        a,
        evidence,
        &observed_token,
        &claim_path,
    )?;
    match link(&full_journal_path, &claim_path) {
        Ok(()) => {}
        Err(e) if e.class() == "FileExistsError" => {
            let current = read_plan_approval_journal(repo_root, a.journal_path)?;
            let same_epoch = match &current {
                Some(c) => py_eq(&get_or_null(c, "owner_token")?, &observed_token),
                None => false,
            };
            if !same_epoch {
                return Err(in_progress(
                    "another session is already taking over this same plan-approval \
                     transaction epoch, or the transaction has already moved on",
                ));
            }
            // A prior attempt of this epoch died before rotating: it mutated nothing, so the
            // dead claim is cleared and the link retried exactly once.
            unlink_missing_ok(&claim_path)?;
            match link(&full_journal_path, &claim_path) {
                Ok(()) => {}
                Err(e) if e.class() == "FileExistsError" => {
                    return Err(in_progress(
                        "another session is already taking over this same plan-approval \
                         transaction epoch",
                    ))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(e) => return Err(e.into()),
    }

    let lease = acquire_plan_approval_guard_values(
        repo_root,
        &AcquireValues {
            holder_owner_token: &observed_token,
            step: "takeover",
            now: a.now,
            role: "takeover",
            authorized_lease_id: authorized.as_ref(),
            guard_path: a.guard_path,
            journal_path: a.journal_path,
        },
        ids,
        temp,
    )?;
    let outcome = rotate_under_guard(ids, temp, repo_root, a, evidence, &observed_token);
    release_plan_approval_guard(repo_root, &lease, a.guard_path)?;
    outcome
}

/// `_plan_approval_journal_canonical(journal)`: `_canonical_json_bytes`, `None` when the value has
/// no serialization (Python's `TypeError`/`ValueError`).
fn plan_approval_journal_canonical(journal: &Value) -> Option<Vec<u8>> {
    compact_sorted_bytes(journal).ok()
}

/// `_refuse_unless_takeover_evidence_is_live(live_journal, evidence, work_item_id, refusal)`
/// (Workflow 2.29.21): the live journal must belong to the invoking work item
/// (`PlanApprovalTakeoverWorkItemMismatchError`) and the presented evidence's journal must equal
/// it by canonical serialization, so types count and key order does not
/// (`PlanApprovalTakeoverRefusedError`). `refusal` states what the refusal leaves.
fn refuse_unless_takeover_evidence_is_live(
    live_journal: &Value,
    evidence: &Value,
    work_item_id: &str,
    refusal: &str,
) -> R<()> {
    let live_work_item_id = py_subscript(live_journal, "work_item_id")?;
    if !py_eq(live_work_item_id, &sv(work_item_id)) {
        let shown = py_repr_value(live_work_item_id);
        return Err(Error::workflow(
            "PlanApprovalTakeoverWorkItemMismatchError",
            format!(
                "the live plan-approval journal belongs to work item {shown}, but this invocation \
                 resolved {} as its target -- the takeover requires the presented evidence to \
                 match the live journal, including its work item; {refusal}; re-run the command \
                 targeting {shown} with fresh evidence if that transaction is the one that should \
                 be resumed",
                py_repr_str(work_item_id)
            ),
        ));
    }
    let live_bytes = plan_approval_journal_canonical(live_journal);
    let presented = plan_approval_journal_canonical(py_subscript(evidence, "journal")?);
    if live_bytes.is_none() || live_bytes != presented {
        return Err(refused(format!(
            "the presented evidence's journal does not match the live journal -- {refusal}; \
             present fresh evidence and obtain a fresh authorization"
        )));
    }
    Ok(())
}

/// `_TAKEOVER_REFUSED_UNDER_GUARD` (line 4273): what a takeover refusal under the guard leaves.
const TAKEOVER_REFUSED_UNDER_GUARD: &str = "refusing; the journal is unchanged, this attempt's \
     claim on the epoch stays until the next takeover of it, and an observed guard whose release \
     was authorized stays released";

/// The refusal of a presentation whose epoch or progress record is not the live one, before the
/// claim.
const TAKEOVER_CHANGED_BEFORE_CLAIM: &str = "the transaction changed between the evidence the \
     user authorized and this takeover -- refusing, having mutated nothing; present fresh \
     evidence and obtain a fresh authorization";

/// `_plan_approval_takeover_progress_unchanged(current, observed)` (line 4279): the owner
/// progress record still has the `step_seq` and `updated_at` the evidence observed
/// (`(x or {}).get(...)` of each, compared with `==`, `and` short-circuiting).
fn plan_approval_takeover_progress_unchanged(current: Option<Value>, observed: Value) -> R<bool> {
    let current = or_empty(current.unwrap_or(NULL));
    let observed = or_empty(observed);
    Ok(py_eq(
        &get_or_null(&current, "step_seq")?,
        &get_or_null(&observed, "step_seq")?,
    ) && py_eq(
        &get_or_null(&current, "updated_at")?,
        &get_or_null(&observed, "updated_at")?,
    ))
}

/// `_refuse_unless_takeover_evidence_is_current(repo_root, evidence, work_item_id, claim_path,
/// journal_path, guard_path)` (line 4286, Workflow 2.29.22): the takeover's step 2a, the presented
/// evidence against a fresh read of the live journal, progress record and guard, before the claim
/// and the guard, whatever owner token the evidence carries. Every refusal here mutates nothing:
///
/// 1. no live journal, or one of another owner token: `PlanApprovalTakeoverRefusedError`, or
///    `PlanApprovalTakeoverInProgressError` when a live journal exists and the claim of the
///    observed epoch is already on disk (`os.path.lexists`)
/// 2. the two binding checks (`refuse_unless_takeover_evidence_is_live`)
/// 3. the progress record's `step_seq`/`updated_at` must be the observed ones
/// 4. a guard on disk held under the observed owner token must be one the authorization may break
///    (`refuse_unless_takeover_may_break_plan_approval_guard`, the guard acquisition's rule)
fn refuse_unless_takeover_evidence_is_current(
    repo_root: &Path,
    a: &TakeoverArgs<'_>,
    evidence: &Value,
    observed_token: &Value,
    claim_path: &Path,
) -> R<()> {
    let live_journal = read_plan_approval_journal(repo_root, a.journal_path)?;
    let live_journal = match live_journal {
        Some(journal) if py_eq(&get_or_null(&journal, "owner_token")?, observed_token) => journal,
        other => {
            if other.is_some() && lexists(claim_path) {
                return Err(in_progress(
                    "another session is already taking over this same plan-approval \
                     transaction epoch, or the transaction has already moved on",
                ));
            }
            return Err(refused(TAKEOVER_CHANGED_BEFORE_CLAIM.to_owned()));
        }
    };
    refuse_unless_takeover_evidence_is_live(
        &live_journal,
        evidence,
        a.work_item_id,
        "refusing, having mutated nothing",
    )?;
    if !plan_approval_takeover_progress_unchanged(
        read_plan_approval_owner_progress_value(repo_root, observed_token)?,
        get_or_null(evidence, "progress")?,
    )? {
        return Err(refused(TAKEOVER_CHANGED_BEFORE_CLAIM.to_owned()));
    }
    if let Some(held) = read_plan_approval_guard(repo_root, a.guard_path)? {
        if py_eq(&get_or_null(&held, "holder_owner_token")?, observed_token) {
            let observed_guard = get_or_null(evidence, "guard")?;
            let authorized = if py_truthy(&observed_guard) {
                Some(get_or_null(&observed_guard, "lease_id")?)
            } else {
                None
            };
            refuse_unless_takeover_may_break_plan_approval_guard(
                repo_root,
                &held,
                authorized.as_ref(),
                a.guard_path,
            )?;
        }
    }
    Ok(())
}

/// The `try` body of the takeover, run while its guard is held.
fn rotate_under_guard(
    ids: &dyn IdSource,
    temp: &dyn TempRoot,
    repo_root: &Path,
    a: &TakeoverArgs<'_>,
    evidence: &Value,
    observed_token: &Value,
) -> R<String> {
    let current_journal = read_plan_approval_journal(repo_root, a.journal_path)?;
    // `current_journal is None or current_journal.get("owner_token") != T or not
    // _plan_approval_takeover_progress_unchanged(...)`: the progress record is read only for a
    // journal of the observed epoch
    let current_journal = match current_journal {
        Some(journal)
            if py_eq(&get_or_null(&journal, "owner_token")?, observed_token)
                && plan_approval_takeover_progress_unchanged(
                    read_plan_approval_owner_progress_value(repo_root, observed_token)?,
                    get_or_null(evidence, "progress")?,
                )? =>
        {
            journal
        }
        _ => {
            return Err(refused(format!(
                "the transaction changed between the evidence the user authorized and this \
                 takeover -- {TAKEOVER_REFUSED_UNDER_GUARD}; present fresh evidence and obtain a \
                 fresh authorization"
            )))
        }
    };
    // the authoritative checks, under the guard
    refuse_unless_takeover_evidence_is_live(
        &current_journal,
        evidence,
        a.work_item_id,
        TAKEOVER_REFUSED_UNDER_GUARD,
    )?;
    let new_token = ids.next_hex()?;
    let mut rotated = current_journal.clone();
    let takeover_count = plus_one(py_subscript(&current_journal, "takeover_count")?)?;
    let mut previous = py_iter(py_subscript(&current_journal, "previous_owner_tokens")?)?;
    previous.push(observed_token.clone());
    if let Value::Object(m) = &mut rotated {
        m.insert("owner_token".into(), sv(&new_token));
        m.insert("takeover_count".into(), takeover_count);
        m.insert("previous_owner_tokens".into(), Value::Array(previous));
    }
    replace_plan_approval_journal(repo_root, &rotated, a.journal_path, temp)?;
    Ok(new_token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{GitError, SpawnError};

    #[test]
    fn a_git_seam_error_is_record_or_input_and_the_five_classes_are_tree_content() {
        let spawn = Error::Git(GitError::Spawn(SpawnError {
            errno: 2,
            filename_repr: "'git'".into(),
        }));
        assert_eq!(
            classify_post_commit_verification_failure(&spawn),
            POST_COMMIT_FAILURE_RECORD_OR_INPUT
        );
        for class in [
            "CommittedStateBlobMismatchError",
            "CommittedBlobMismatchError",
            "CommittedProtectedContentMismatchError",
            "PostApprovalManifestMismatchError",
            "AbsentProtectedPathError",
        ] {
            assert_eq!(
                classify_post_commit_verification_failure(&Error::workflow(class, "x")),
                POST_COMMIT_FAILURE_TREE_CONTENT
            );
        }
        assert_eq!(
            classify_post_commit_verification_failure(&Error::workflow(
                "CommittedPathSetMismatchError",
                "x"
            )),
            POST_COMMIT_FAILURE_RECORD_OR_INPUT
        );
    }

    /// `os.link("a\0", "b\0")`: the source is converted first (CPython 3.14's texts).
    #[test]
    fn link_names_the_argument_holding_a_nul() {
        let e = link(Path::new("a\0b"), Path::new("c\0d")).unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert_eq!(e.message(), "link: embedded null character in src");
        let e = link(Path::new("a"), Path::new("c\0d")).unwrap_err();
        assert_eq!(e.message(), "link: embedded null character in dst");
    }

    // ---- The seams the takeover calls while it holds its guard (S1). Each test follows the
    // Python of Workflow 2.29.22 with the same hook (`secrets.token_hex` or `tempfile.mkstemp`),
    // checked against CPython 3.14.

    use std::fs::File;
    use std::io;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use serde_json::json;

    use crate::git::FakeGit;
    use crate::ids::SequenceIds;
    use crate::temp::FixedRootTemp;
    use crate::testdir::TestDir;

    const GUARD_LEASE: &str = "g1";
    /// The observed owner token: the minted shape, 32 lowercase hexadecimal characters.
    const TOK: &str = "00000000000000000000000000005a00";

    fn journal() -> Value {
        json!({"applicable_paths": [], "approval_now": "t", "base_commit": "c0",
               "created_at": "t", "expected_bundle_id": "b1", "expected_post_state_b64": "",
               "expected_post_state_sha256": "1".repeat(64), "expected_review_content_id": "rc1",
               "fifth_member_applies": false, "git_common_dir": ".git", "owner_token": TOK,
               "pre_procedure_head": "c0", "pre_procedure_state_b64": "",
               "pre_procedure_state_sha256": "0".repeat(64), "previous_owner_tokens": [],
               "quiescence_authorization": "q", "repo_root": ".", "schema_version": 3,
               "stage": "plan", "takeover_count": 0, "user_confirmation": "u",
               "work_item_id": "wi", "worktree_root": "."})
    }

    fn guard_body(lease: &str) -> Value {
        json!({"acquired_at": "t", "holder_owner_token": TOK, "lease_id": lease,
               "stage": "plan", "step": "step-5-declaration-pin", "step_class": "ordinary"})
    }

    /// The journal at its default path and a guard (another session's, lease `lease`) at
    /// `guard_path`; answers the evidence a user was shown for them.
    fn open_transaction(root: &Path, guard_path: &Path, lease: &str) -> Value {
        let write = |rel: &Path, v: &Value| {
            let full = root.join(rel);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            let text = crate::pyfmt::dumps::dumps_indent2_sorted(v).unwrap();
            std::fs::write(full, format!("{text}\n")).unwrap();
        };
        write(
            Path::new(crate::constants::PLAN_APPROVAL_JOURNAL_PATH),
            &journal(),
        );
        write(guard_path, &guard_body(lease));
        json!({"journal": journal(), "owner_token": TOK, "progress": null,
               "guard": guard_body(lease), "outcome": "x"})
    }

    fn take_over(
        ids: &dyn IdSource,
        temp: &dyn TempRoot,
        root: &Path,
        evidence: &Value,
        guard_path: &Path,
    ) -> R<String> {
        let user = sv(&plan_approval_takeover_authorization_literal(evidence).unwrap());
        let release =
            sv(&plan_approval_guard_release_authorization_literal(&evidence["guard"]).unwrap());
        take_over_plan_approval_transaction(
            &FakeGit::new(),
            ids,
            temp,
            root,
            &TakeoverArgs {
                work_item_id: "wi",
                now: "n",
                user_authorization: &user,
                evidence: Some(evidence),
                guard_release_authorization: &release,
                journal_path: Path::new(crate::constants::PLAN_APPROVAL_JOURNAL_PATH),
                guard_path,
            },
        )
    }

    /// Counter ids that run `hook(n)` before answering the n-th one (1: the lease, 2: the
    /// rotated owner token).
    struct HookedIds<F: Fn(u32)> {
        ids: SequenceIds,
        calls: Mutex<u32>,
        hook: F,
    }

    impl<F: Fn(u32)> IdSource for HookedIds<F> {
        fn next_hex(&self) -> Result<String, WorkflowError> {
            let n = {
                let mut c = self.calls.lock().unwrap();
                *c += 1;
                *c
            };
            (self.hook)(n);
            self.ids.next_hex()
        }
    }

    /// `FixedRootTemp` that runs `hook(n)` before the n-th guard staging file.
    struct HookedTemp<F: Fn(u32)> {
        temp: FixedRootTemp,
        guard_stagings: Mutex<u32>,
        hook: F,
    }

    impl<F: Fn(u32)> TempRoot for HookedTemp<F> {
        fn root(&self) -> io::Result<PathBuf> {
            self.temp.root()
        }
        fn make_dir(&self, prefix: &str) -> io::Result<PathBuf> {
            self.temp.make_dir(prefix)
        }
        fn make_file(
            &self,
            dir: Option<&Path>,
            prefix: &str,
            suffix: &str,
        ) -> io::Result<(PathBuf, File)> {
            if prefix == ".plan-approval-guard-" {
                let n = {
                    let mut c = self.guard_stagings.lock().unwrap();
                    *c += 1;
                    *c
                };
                (self.hook)(n);
            }
            self.temp.make_file(dir, prefix, suffix)
        }
    }

    /// While the takeover rotates the journal, its own guard is published with
    /// `step == "takeover"` and the observed owner token as the holder (Python: the guard read
    /// when `secrets.token_hex` mints the new token).
    #[test]
    fn the_takeover_guard_names_the_takeover_step_and_the_observed_token() {
        let dir = TestDir::new("5h-tk-step");
        let guard_path = Path::new(crate::constants::PLAN_APPROVAL_GUARD_PATH);
        let evidence = open_transaction(&dir, guard_path, "5h-tk-step-g1");
        let seen = Mutex::new(Value::Null);
        let ids = HookedIds {
            ids: SequenceIds::starting_after(0x5a01_0000),
            calls: Mutex::new(0),
            hook: |n| {
                if n == 2 {
                    let text = std::fs::read_to_string(dir.join(guard_path)).unwrap();
                    *seen.lock().unwrap() = serde_json::from_str(&text).unwrap();
                }
            },
        };
        let token = take_over(
            &ids,
            &FixedRootTemp::new(&*dir),
            &dir,
            &evidence,
            guard_path,
        )
        .unwrap();
        assert_eq!(token, format!("{:032x}", 0x5a01_0002u128));
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen["step"], json!("takeover"));
        assert_eq!(seen["holder_owner_token"], json!(TOK));
        assert_eq!(seen["step_class"], json!("ordinary"));
        assert_eq!(seen["lease_id"], json!(format!("{:032x}", 0x5a01_0001u128)));
        // the takeover released its own guard
        assert!(!dir.join(guard_path).exists());
    }

    /// Workflow 2.29.20: evidence whose owner token has another shape (a slash, a parent-directory
    /// part, a NUL, a non-hexadecimal character, upper case, the wrong length, not a string) is
    /// refused with `PlanApprovalJournalUnavailableError` before any file changes.
    #[test]
    fn evidence_with_an_owner_token_of_another_shape_is_refused_before_any_file_changes() {
        let dir = TestDir::new("5h-tk-shape");
        let guard_path = Path::new(crate::constants::PLAN_APPROVAL_GUARD_PATH);
        let evidence = open_transaction(&dir, guard_path, "5h-tk-shape-g1");
        let runtime = dir.join(".ai-review/runtime");
        let listing = || {
            let mut names: Vec<(String, Vec<u8>)> = std::fs::read_dir(&runtime)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        std::fs::read(e.path()).unwrap(),
                    )
                })
                .collect();
            names.sort();
            names
        };
        let before = listing();
        let shapes = [
            json!(format!("ab/{}", "0".repeat(29))),
            json!(".."),
            json!(format!("../{}", "0".repeat(29))),
            json!(format!("{}\u{0}", "0".repeat(31))),
            json!("g".repeat(32)),
            json!("A".repeat(32)),
            json!("0".repeat(31)),
            json!("0".repeat(33)),
            json!(7),
            Value::Null,
        ];
        for token in shapes {
            let mut shown = evidence.clone();
            shown["owner_token"] = token.clone();
            let ids = SequenceIds::starting_after(0x5a04_0000);
            let e =
                take_over(&ids, &FixedRootTemp::new(&*dir), &dir, &shown, guard_path).unwrap_err();
            assert_eq!(
                e.class_name(),
                "PlanApprovalJournalUnavailableError",
                "{token}"
            );
            assert_eq!(
                e.message(),
                format!(
                    "the takeover evidence carries an owner_token {} that is not 32 lowercase \
                     hexadecimal characters, the only shape the Workflow mints -- refusing to \
                     use it",
                    py_repr_value(&token)
                )
            );
            assert_eq!(listing(), before, "{token}");
        }
    }

    /// Another session publishes a guard between the reclamation's release and the second
    /// publication: `os.link` meets `FileExistsError` and the acquisition refuses with
    /// `PlanApprovalGuardHeldError` (line 3884).
    #[test]
    fn a_guard_published_during_reclamation_refuses_the_takeover() {
        let dir = TestDir::new("5h-acq-reacquired");
        let guard_path = Path::new(crate::constants::PLAN_APPROVAL_GUARD_PATH);
        let evidence = open_transaction(&dir, guard_path, GUARD_LEASE);
        let temp = HookedTemp {
            temp: FixedRootTemp::new(&*dir),
            guard_stagings: Mutex::new(0),
            hook: |n| {
                if n == 2 {
                    std::fs::write(dir.join(guard_path), "{}").unwrap();
                }
            },
        };
        let ids = SequenceIds::starting_after(0x5a02_0000);
        let e = take_over(&ids, &temp, &dir, &evidence, guard_path).unwrap_err();
        assert_eq!(e.class_name(), "PlanApprovalGuardHeldError");
        assert_eq!(
            e.message(),
            "the plan-approval mutation guard was re-acquired by another session during \
             reclamation -- refusing, having mutated nothing"
        );
        // the claim was linked, the journal was not rotated
        let on_disk =
            std::fs::read_to_string(dir.join(crate::constants::PLAN_APPROVAL_JOURNAL_PATH))
                .unwrap();
        assert!(on_disk.contains(&format!("\"owner_token\": \"{TOK}\"")));
    }

    /// The takeover's release runs in its `finally`: a release that fails replaces the
    /// takeover's answer (`PermissionError` from the guard's `unlink` once its directory is
    /// read-only).
    #[test]
    fn a_failing_release_replaces_the_takeover_answer() {
        let uid_zero = std::fs::read_to_string("/proc/self/status")
            .unwrap_or_default()
            .lines()
            .any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"));
        if uid_zero {
            return; // root ignores the directory's mode
        }
        let dir = TestDir::new("5h-tk-release");
        let guard_path = Path::new("g/g.lease");
        let evidence = open_transaction(&dir, guard_path, "5h-tk-release-g1");
        let ids = HookedIds {
            ids: SequenceIds::starting_after(0x5a03_0000),
            calls: Mutex::new(0),
            hook: |n| {
                if n == 2 {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(dir.join("g"), std::fs::Permissions::from_mode(0o555))
                        .unwrap();
                }
            },
        };
        let e = take_over(
            &ids,
            &FixedRootTemp::new(&*dir),
            &dir,
            &evidence,
            guard_path,
        )
        .unwrap_err();
        // TestDir restores the modes before it removes the directory
        assert_eq!(e.class_name(), "PermissionError");
        assert_eq!(
            e.message(),
            format!(
                "[Errno 13] Permission denied: {}",
                py_repr_str(&dir.join(guard_path).to_string_lossy())
            )
        );
    }

    /// Workflow 2.29.22, step 6: the checks under the takeover's guard are the authoritative ones.
    /// A journal or progress record changed after the check before the claim (here when the lease
    /// id is minted, before the guard is published, the owner token kept) is refused there, with
    /// the text that says what that refusal leaves: the journal not rotated, the claim on the epoch
    /// kept, and the guard (the observed one, whose release was authorized) gone. Checked against
    /// the Python of Workflow 2.29.22 with the same hook on `secrets.token_hex`.
    #[test]
    fn the_checks_under_the_guard_refuse_a_change_made_after_the_first_check() {
        const FOREIGN_TOKEN: &str = "cccccccccccccccccccccccccccccccc";
        const LEAVES: &str = "refusing; the journal is unchanged, this attempt's claim on the \
             epoch stays until the next takeover of it, and an observed guard whose release was \
             authorized stays released";
        let progress = || {
            json!({"owner_token": TOK, "step": "step-5-declaration-pin", "step_seq": 1,
                   "updated_at": "t8"})
        };
        let with = |key: &str, value: Value| {
            let mut j = journal();
            j[key] = value;
            j
        };
        let cases = [
            (
                "work item",
                with("work_item_id", json!("wOther")),
                "PlanApprovalTakeoverWorkItemMismatchError",
                format!(
                    "the live plan-approval journal belongs to work item 'wOther', but this \
                     invocation resolved 'wi' as its target -- the takeover requires the \
                     presented evidence to match the live journal, including its work item; \
                     {LEAVES}; re-run the command targeting 'wOther' with fresh evidence if that \
                     transaction is the one that should be resumed"
                ),
            ),
            (
                "journal field",
                with("expected_bundle_id", json!("b2")),
                "PlanApprovalTakeoverRefusedError",
                format!(
                    "the presented evidence's journal does not match the live journal -- \
                     {LEAVES}; present fresh evidence and obtain a fresh authorization"
                ),
            ),
            (
                "progress",
                Value::Null,
                "PlanApprovalTakeoverRefusedError",
                format!(
                    "the transaction changed between the evidence the user authorized and this \
                     takeover -- {LEAVES}; present fresh evidence and obtain a fresh authorization"
                ),
            ),
            (
                "owner token",
                with("owner_token", json!(FOREIGN_TOKEN)),
                "PlanApprovalTakeoverRefusedError",
                format!(
                    "the transaction changed between the evidence the user authorized and this \
                     takeover -- {LEAVES}; present fresh evidence and obtain a fresh authorization"
                ),
            ),
            (
                "owner token, torn progress record",
                with("owner_token", json!(FOREIGN_TOKEN)),
                "PlanApprovalTakeoverRefusedError",
                format!(
                    "the transaction changed between the evidence the user authorized and this \
                     takeover -- {LEAVES}; present fresh evidence and obtain a fresh authorization"
                ),
            ),
        ];
        for (name, rewritten, class, text) in cases {
            let torn_progress = name.ends_with("torn progress record");
            let dir = TestDir::new("5h-tk-under-guard");
            let guard_path = Path::new(crate::constants::PLAN_APPROVAL_GUARD_PATH);
            let evidence = open_transaction(&dir, guard_path, GUARD_LEASE);
            let runtime = dir.join(".ai-review/runtime");
            let replace = |file: &str, v: &Value| {
                let staged = runtime.join("rewrite.tmp");
                let body = crate::pyfmt::dumps::dumps_indent2_sorted(v).unwrap();
                std::fs::write(&staged, format!("{body}\n")).unwrap();
                std::fs::rename(&staged, runtime.join(file)).unwrap();
            };
            let ids = HookedIds {
                ids: SequenceIds::starting_after(0x5a05_0000),
                calls: Mutex::new(0),
                hook: |n| {
                    if n == 1 {
                        if rewritten.is_null() {
                            replace(&format!("PLAN_APPROVAL_OWNER.{TOK}.json"), &progress());
                        } else {
                            replace("PLAN_APPROVAL_JOURNAL.json", &rewritten);
                        }
                        if torn_progress {
                            std::fs::write(
                                runtime.join(format!("PLAN_APPROVAL_OWNER.{TOK}.json")),
                                "{",
                            )
                            .unwrap();
                        }
                    }
                },
            };
            let e = take_over(
                &ids,
                &FixedRootTemp::new(&*dir),
                &dir,
                &evidence,
                guard_path,
            )
            .unwrap_err();
            assert_eq!(e.class_name(), class, "{name}");
            assert_eq!(e.message(), text, "{name}");
            let live: Value = serde_json::from_slice(
                &std::fs::read(dir.join(crate::constants::PLAN_APPROVAL_JOURNAL_PATH)).unwrap(),
            )
            .unwrap();
            let expected_owner = if rewritten["owner_token"].is_null() {
                json!(TOK)
            } else {
                rewritten["owner_token"].clone()
            };
            assert_eq!(live["owner_token"], expected_owner, "{name}");
            assert_eq!(live["takeover_count"], json!(0), "{name}");
            if torn_progress {
                // the progress record is not read once the journal's owner token differs
                assert_eq!(
                    std::fs::read(runtime.join(format!("PLAN_APPROVAL_OWNER.{TOK}.json"))).unwrap(),
                    b"{",
                    "{name}"
                );
            }
            assert!(runtime
                .join(format!("PLAN_APPROVAL_JOURNAL.claim.{TOK}"))
                .exists());
            assert!(!dir.join(guard_path).exists(), "{name}");
        }
    }
}
