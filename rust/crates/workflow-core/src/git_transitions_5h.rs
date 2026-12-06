//! Step 5h of the port: the plan-approval takeover evidence and the takeover itself, the two
//! takeover literals, the materialisation and freshness checks of `/approve-review plan` step 8b
//! and the post-commit failure classification (`workflow_state.py` of Workflow 2.29.19, line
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
use crate::git_transitions_5g2::get_by;
use crate::ids::IdSource;
use crate::plan_guard::{
    acquire_plan_approval_guard_values, plan_approval_guard_path,
    plan_approval_guard_release_authorization_literal, read_plan_approval_guard,
    read_plan_approval_journal, read_plan_approval_owner_progress,
    read_plan_approval_owner_progress_value, release_plan_approval_guard,
    replace_plan_approval_journal, AcquireValues,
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

/// `plan_approval_takeover_authorization_literal(evidence)` (line 4024): names the journal's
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
/// state_path)` (line 4462): compares only `work_items[work_item_id]` of the current working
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
/// *, state_path)` (line 4511): the sha256 hex digest of `(repo_root / state_path).read_bytes()`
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

/// `plan_approval_takeover_evidence(repo_root, journal_path, guard_path)` (line 4006): the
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

/// `os.link(src, dst)`: a NUL in either path is the path converter's `ValueError` (`link:
/// embedded null character in src` / `dst`) before any system call; the source is converted first.
fn link_checked(src: &Path, dst: &Path) -> Result<(), WorkflowError> {
    for (path, name) in [(src, "src"), (dst, "dst")] {
        if path.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(WorkflowError::builtin(
                "ValueError",
                format!("link: embedded null character in {name}"),
            ));
        }
    }
    link(src, dst)
}

/// `take_over_plan_approval_transaction(repo_root, *, work_item_id, now, user_authorization,
/// evidence, guard_release_authorization, journal_path, guard_path)` (line 4047): the explicit
/// ownership transfer. Returns the fresh owner token.
///
/// 1. gather the evidence when none is given; no journal is `NoPlanApprovalTransactionError`
/// 2. the journal's `work_item_id` must equal the resolved one
///    (`PlanApprovalTakeoverWorkItemMismatchError`)
/// 3. the authorization must be the takeover literal; an observed guard must not be destructive
///    and needs the guard-release literal too (`PlanApprovalTakeoverRefusedError`)
/// 4. `os.link` the journal onto `PLAN_APPROVAL_JOURNAL.claim.<T>` (`T = evidence["owner_token"]`);
///    a claim left by a dead attempt of the same epoch is cleared once and the link retried;
///    otherwise `PlanApprovalTakeoverInProgressError`
/// 5. acquire the guard (`step="takeover"`, `role="takeover"`, the observed guard's lease as the
///    authorized one)
/// 6. under the guard, re-read the journal and `T`'s progress: an owner token or a
///    `step_seq`/`updated_at` that moved refuses; else rotate the journal (fresh token,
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
    match link_checked(&full_journal_path, &claim_path) {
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
            match link_checked(&full_journal_path, &claim_path) {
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

    // `guard.get("lease_id") if guard else None`: a non-`None` guard is a dict by now
    let authorized = if py_truthy(&guard) {
        Some(get_or_null(&guard, "lease_id")?)
    } else {
        None
    };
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
    let current_progress = read_plan_approval_owner_progress_value(repo_root, observed_token)?;
    let observed_progress = get_or_null(evidence, "progress")?;
    let changed = match &current_journal {
        None => true,
        Some(journal) => {
            !py_eq(&get_or_null(journal, "owner_token")?, observed_token) || {
                let current = or_empty(current_progress.unwrap_or(NULL));
                let observed = or_empty(observed_progress);
                !py_eq(
                    &get_or_null(&current, "step_seq")?,
                    &get_or_null(&observed, "step_seq")?,
                ) || !py_eq(
                    &get_or_null(&current, "updated_at")?,
                    &get_or_null(&observed, "updated_at")?,
                )
            }
        }
    };
    let Some(current_journal) = current_journal.filter(|_| !changed) else {
        return Err(refused(
            "the transaction changed between the evidence the user authorized and this takeover \
             -- refusing, having mutated nothing; present fresh evidence and obtain a fresh \
             authorization"
                .to_owned(),
        ));
    };
    let new_token = ids.next_hex();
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
        let e = link_checked(Path::new("a\0b"), Path::new("c\0d")).unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert_eq!(e.message(), "link: embedded null character in src");
        let e = link_checked(Path::new("a"), Path::new("c\0d")).unwrap_err();
        assert_eq!(e.message(), "link: embedded null character in dst");
    }
}
