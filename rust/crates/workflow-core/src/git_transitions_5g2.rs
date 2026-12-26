//! The plan-approval verification and journal, the routing, the amendment request, the
//! resumption and the gate-policy adoption of `workflow_state.py` (port step 5g, part 2). Each
//! function names its Python original and line (Workflow 2.29.19).
//!
//! The git calls go through the 4a seam; the journal's owner token comes from the [`IdSource`]
//! seam (`secrets.token_hex(16)`) and its temp file from the [`TempRoot`] seam; no function
//! reads the clock (`now` is an argument). Typed parameters are listed in
//! `docs/GIT_INVOCATION.md`, "Step 5g, part 2".

use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::{
    _AMENDMENT_REQUEST_ALLOWED_PHASES, AMENDMENT_WITNESS_NONE, AMENDMENT_WITNESS_OPEN,
    GATE_POLICY_ADOPTION_SCOPE, GATE_POLICY_ADOPTION_TRAILER, LIFECYCLE_SIDE_AMENDMENT,
    PLAN_APPROVAL_JOURNAL_SCHEMA_VERSION, TERMINAL_PHASES, TWO_STAGE_PLAN_REVIEW_VERSIONS,
};
use crate::fingerprint::{
    artifacts_path_for_work_item, validate_work_item_id, validate_work_item_type,
};
use crate::fingerprint_constants::FEEDBACK_LAYOUT_SCOPED;
use crate::gate_policy::validate_gate_policy_confirmation;
use crate::gate_policy_history::{assert_gate_policy_fields_unchanged_or_tightened, Gp};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_state::{is_ancestor, read_committed_bytes, Scope};
use crate::git_transitions as t;
use crate::git_transitions_5b as b;
use crate::git_transitions_5c::discover_plan_approval_commit;
use crate::git_transitions_5c_claims::{identity_reference_admits, lifecycle_lock, resolve_claim};
use crate::git_transitions_5d::{publish_amendment_witness, rollback_witness};
use crate::git_transitions_5e_claims::{plus_one, Stash};
use crate::git_transitions_5e_lifecycle::{
    committed_view, enforce_claim_lifecycle, evaluate_lifecycle, get_v, obj, refusal, seq_of, sv,
    working_view,
};
use crate::git_transitions_5f_policy::{
    gate_policy_adoption_preview, validate_gate_policy_adoption_commit,
};
use crate::ids::IdSource;
use crate::pure_state::adoption::record_gate_policy_adoption;
use crate::pure_state::amendment::{
    amendment_request_projection_sha256, entry, history, release_start_next_step,
    unrecorded_local_amendment, witness_template, witness_without_previous,
};
use crate::pure_state::anchors::checkpoint_id_supports_anchor;
use crate::pure_state::approval::{
    assert_committed_plan_approval_closure, verify_post_approval_manifest_match,
};
use crate::pure_state::completion::{
    load_authoritative_registry_or_none, resume_implementation_state,
};
use crate::pure_state::confirmation::validate_user_only_confirmation;
use crate::pure_state::defaults::{
    assert_default_admits_new_work_item, default_work_item, NewWorkItem,
};
use crate::pure_state::paths::plan_approval_journal_path;
use crate::pure_state::plan_approval::apply_plan_approval;
use crate::pure_state::review_stages::{
    assert_plan_stage_non_ready_phase, write_consumed_plan_review_binding,
};
use crate::pure_state::validate_leaf::{in_frozenset, validate_work_item_kind};
use crate::pyfmt::digest::sha256_hex;
use crate::pyfmt::ops::Hashing;
use crate::pyfmt::ops::{py_get, py_in, py_items, py_iter, py_key, py_sorted, py_subscript, PySet};
use crate::pyfmt::os::{mkdir_parents_exist_ok, oserror, path_text, py_parent, unlink_missing_ok};
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_strip, py_truthy,
    py_type_name,
};
use crate::pyjson::{loads_bytes, LoadsBytesError, LoadsError};
use crate::state_io::{
    fsync_dir, link, make_temp, serialize_state, state_transaction, write_flush_fsync, TxOptions,
};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn wf(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

fn builtin(class: &'static str, message: String) -> Error {
    Error::builtin(class, message)
}

/// `x.get(key, default)` of a value that must be a dict.
fn get_or(x: &Value, key: &str, default: Value) -> R<Value> {
    Ok(py_get(x, key)?.cloned().unwrap_or(default))
}

/// `x.setdefault(key, default)` of a value that must be a dict: the stored value.
pub(crate) fn setdefault<'a>(x: &'a mut Value, key: &str, default: Value) -> R<&'a mut Value> {
    match x {
        Value::Object(m) => Ok(m.entry(key.to_owned()).or_insert(default)),
        other => Err(builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'setdefault'",
                py_type_name(other)
            ),
        )),
    }
}

/// `x[key] = value` for a `str` key: a dict stores it (an existing key keeps its place), a list
/// refuses the `str` index, any other value does not support item assignment.
pub(crate) fn set_item(x: &mut Value, key: &str, value: Value) -> R<()> {
    match x {
        Value::Object(m) => {
            m.insert(key.to_owned(), value);
            Ok(())
        }
        Value::Array(_) => Err(builtin(
            "TypeError",
            "list indices must be integers or slices, not str".into(),
        )),
        other => Err(builtin(
            "TypeError",
            format!(
                "'{}' object does not support item assignment",
                py_type_name(other)
            ),
        )),
    }
}

/// `x[key]` for a `str` key, mutable (the read side of `x[key][...] = ...`).
pub(crate) fn subscript_mut<'a>(x: &'a mut Value, key: &str) -> R<&'a mut Value> {
    py_subscript(x, key)?;
    Ok(x.get_mut(key).expect("the subscript succeeded on a dict"))
}

/// `len(x)` of a decoded value.
fn py_len(x: &Value) -> R<usize> {
    match x {
        Value::Array(a) => Ok(a.len()),
        Value::Object(o) => Ok(o.len()),
        Value::String(s) => Ok(s.chars().count()),
        other => Err(builtin(
            "TypeError",
            format!("object of type '{}' has no len()", py_type_name(other)),
        )),
    }
}

/// `x.append(item)` of a value that must be a list.
fn append(x: &mut Value, item: Value) -> R<()> {
    match x {
        Value::Array(a) => {
            a.push(item);
            Ok(())
        }
        other => Err(builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'append'", py_type_name(other)),
        )),
    }
}

/// `dict.get(key)` of a decoded key (the key is hashed first; only a `str` can be stored).
pub(crate) fn get_by(container: &Value, key: &Value) -> R<Value> {
    py_get(container, "")?;
    py_key(key, Hashing::DictKey)?;
    Ok(match key {
        Value::String(k) => container.get(k.as_str()).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    })
}

/// `git rev-parse HEAD` through `_run`, stripped.
fn rev_parse_head(git: &dyn GitRunner, repo_root: &Path) -> R<String> {
    let out = run_text(
        git,
        &["git", "rev-parse", "HEAD"],
        repo_root,
        GitEnv::Inherit,
    )?;
    Ok(py_strip(&out).to_owned())
}

/// `base64.b64encode(data).decode("ascii")`.
fn b64encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// the plan-approval commit and journal
// ---------------------------------------------------------------------------------------------

/// `json.loads(committed_bytes)` inside `except (CalledProcessError, UnicodeDecodeError,
/// JSONDecodeError)`: `Err(text)` is the caught exception's `str()`; anything else propagates.
fn loads_caught(raw: &[u8]) -> R<Result<Value, String>> {
    match loads_bytes(raw) {
        Ok(v) => Ok(Ok(v)),
        Err(LoadsBytesError::Unicode(e)) => Ok(Err(e.to_string())),
        Err(LoadsBytesError::Codec(e)) => Ok(Err(e.to_string())),
        Err(LoadsBytesError::Loads(LoadsError::Decode(text))) => Ok(Err(text)),
        Err(LoadsBytesError::Loads(e)) => Err(e.into()),
    }
}

/// `verify_plan_approval_commit(repo_root, journal, commit, *, state_path=DEFAULT_STATE_PATH)`
/// (workflow_state.py:3005): the post-commit verification of a plan-approval transaction, from
/// the committed state alone. Returns the committed work item.
pub fn verify_plan_approval_commit(
    cx: Gp<'_>,
    repo_root: &Path,
    journal: &Value,
    commit: &str,
    state_path: &str,
) -> R<Value> {
    let git = cx.git;
    t::verify_committed_plan_approval_state_blob_value(
        git,
        repo_root,
        commit,
        py_subscript(journal, "expected_post_state_sha256")?,
        state_path,
    )?;
    let work_item_id = py_subscript(journal, "work_item_id")?;
    let raw = read_committed_bytes(git, repo_root, commit, state_path);
    let committed = match raw {
        Ok(raw) => loads_caught(&raw)?,
        Err(e) if e.class_name() == "CalledProcessError" => Err(e.message()),
        Err(e) => return Err(e),
    };
    let committed_state = committed.map_err(|exc| {
        wf(
            "MissingApprovalRecordError",
            format!(
                "{}/plan: {state_path} at {commit} cannot be read as JSON ({exc})",
                py_str_value(work_item_id)
            ),
        )
    })?;
    let work_items = match &committed_state {
        Value::Object(_) => get_v(&committed_state, "work_items")?,
        _ => Value::Null,
    };
    let work_item = match &work_items {
        Value::Object(_) => get_by(&work_items, work_item_id)?,
        _ => Value::Null,
    };
    if !work_item.is_object() {
        return Err(wf(
            "MissingApprovalRecordError",
            format!(
                "{}/plan: {state_path} at {commit} has no work_items entry for it",
                py_str_value(work_item_id)
            ),
        ));
    }
    let base_commit = py_subscript(journal, "base_commit")?;
    let expected = py_subscript(journal, "expected_review_content_id")?;
    verify_post_approval_manifest_match(
        git,
        repo_root,
        &work_item,
        &sv("plan"),
        base_commit,
        commit,
        Some(expected),
    )?;
    let applicable = Value::Array(py_iter(py_subscript(journal, "applicable_paths")?)?);
    t::assert_committed_path_set_matches(git, repo_root, commit, &applicable)?;
    let manifest = py_subscript(
        py_subscript(&work_item, "plan_approval")?,
        "review_content_manifest",
    )?;
    let removals = get_or(journal, "removal_paths", Value::Array(Vec::new()))?;
    assert_committed_plan_approval_closure(git, repo_root, commit, manifest, &removals)?;
    if py_truthy(py_subscript(journal, "fifth_member_applies")?) {
        // `work_item_id` found the entry, so it is a `str` key of `work_items`.
        let id = work_item_id.as_str().unwrap_or_default();
        let declaration = artifacts_path_for_work_item(id)?;
        t::verify_committed_blob_sha256_value(
            git,
            repo_root,
            commit,
            &declaration,
            py_subscript(journal, "fifth_member_sha256")?,
        )?;
    }
    assert_gate_policy_fields_unchanged_or_tightened(cx, repo_root, &sv(commit))?;
    Ok(work_item)
}

/// The arguments of [`open_plan_approval_journal`] (the Python's keyword arguments).
pub struct JournalArgs<'a> {
    pub work_item_id: &'a str,
    pub base_commit: &'a Value,
    pub pre_state: &'a Value,
    pub record: &'a Value,
    pub approval_now: &'a str,
    pub expected_bundle_id: &'a Value,
    pub expected_review_content_id: &'a Value,
    pub applicable_paths: &'a [Value],
    pub fifth_member_applies: &'a Value,
    pub fifth_member_sha256: &'a Value,
    pub user_confirmation: &'a Value,
    pub quiescence_authorization: &'a Value,
    pub path: &'a Path,
    pub pre_registry: Option<&'a Value>,
    pub pre_plan_text: Option<&'a str>,
    pub post_registry: Option<&'a Value>,
    pub post_plan_text: Option<&'a str>,
    pub removal_paths: &'a [Value],
}

/// `x.get(key)` where `x` must be a dict, then `or {}` / `or []`: a falsy value is replaced.
fn get_or_falsy(x: &Value, key: &Value, empty: Value) -> R<Value> {
    let got = get_by(x, key)?;
    Ok(if py_truthy(&got) { got } else { empty })
}

/// `xs[-1]` of a decoded value (a non-empty list, `str` or other truthy value).
fn last_item(xs: &Value) -> R<Value> {
    crate::pyfmt::conv::py_getitem(xs, &Value::from(-1)).map_err(Error::from)
}

/// `open_plan_approval_journal(repo_root, *, work_item_id, base_commit, pre_state, record,
/// approval_now, expected_bundle_id, expected_review_content_id, applicable_paths,
/// fifth_member_applies, fifth_member_sha256, user_confirmation, quiescence_authorization,
/// path=PLAN_APPROVAL_JOURNAL_PATH, pre_registry=None, pre_plan_text=None, post_registry=None,
/// post_plan_text=None, removal_paths=())` (workflow_state.py:3201): pins the pre- and the
/// expected post-approval state and publishes the journal exclusively (a complete temp file,
/// `fsync`, `os.link`, a directory `fsync`); `PlanApprovalTransactionInProgressError` when one is
/// already open. Returns the journal.
pub fn open_plan_approval_journal(
    git: &dyn GitRunner,
    ids: &dyn IdSource,
    temp: &dyn TempRoot,
    repo_root: &Path,
    a: &JournalArgs<'_>,
) -> R<Value> {
    let removal_set = PySet::of(a.removal_paths)?;
    let applicable_set = PySet::of(a.applicable_paths)?;
    let mut subset = true;
    for item in removal_set.items() {
        if !applicable_set.contains(item)? {
            subset = false;
            break;
        }
    }
    if !subset {
        return Err(builtin(
            "ValueError",
            format!(
                "removal_paths {} must be a subset of applicable_paths {}",
                py_repr_value(&Value::Array(py_sorted(a.removal_paths)?)),
                py_repr_value(&Value::Array(py_sorted(a.applicable_paths)?)),
            ),
        ));
    }
    let wid = sv(a.work_item_id);
    let work_items = get_or_falsy_dict(a.pre_state, "work_items")?;
    let item = get_or_falsy(&work_items, &wid, Value::Object(Map::new()))?;
    let pre_history = {
        let got = get_v(&item, "amendment_history")?;
        if py_truthy(&got) {
            got
        } else {
            Value::Array(Vec::new())
        }
    };
    if py_truthy(&pre_history)
        && get_v(&last_item(&pre_history)?, "resolved_at_plan_revision")?.is_null()
    {
        if let Some(claim) = resolve_claim(git, repo_root, a.work_item_id)? {
            return Err(wf(
                "AmendmentCheckpointActiveError",
                format!(
                    "{} has an open amendment and a live checkpoint claim (checkpoint {}, \
                     worktree {}) -- refusing to open a plan-approval transaction that would \
                     resolve the amendment under it",
                    py_repr_str(a.work_item_id),
                    py_repr_value(&get_v(&claim, "checkpoint_id")?),
                    py_repr_value(&get_v(&claim, "worktree_root")?),
                ),
            ));
        }
    }
    let full_path = plan_approval_journal_path(repo_root, a.path);
    let parent = py_parent(&full_path);
    mkdir_parents_exist_ok(&parent)?;
    let (repo_root_id, git_common_dir, worktree_root) = t::git_identity(git, repo_root)?;
    let pre_procedure_head = rev_parse_head(git, repo_root)?;
    let pre_state_bytes = serialize_state(a.pre_state)?;
    let expected_post_state = apply_plan_approval(
        a.pre_state,
        a.work_item_id,
        a.record,
        a.approval_now,
        a.pre_registry,
        a.pre_plan_text,
        a.post_registry,
        a.post_plan_text,
    )?;
    let expected_post_state_bytes = serialize_state(&expected_post_state)?;
    let journal = obj(vec![
        (
            "schema_version",
            Value::from(PLAN_APPROVAL_JOURNAL_SCHEMA_VERSION),
        ),
        ("owner_token", Value::String(ids.next_hex()?)),
        ("takeover_count", Value::from(0)),
        ("previous_owner_tokens", Value::Array(Vec::new())),
        (
            "quiescence_authorization",
            a.quiescence_authorization.clone(),
        ),
        ("work_item_id", wid.clone()),
        ("stage", sv("plan")),
        ("repo_root", Value::String(repo_root_id)),
        ("git_common_dir", Value::String(git_common_dir)),
        ("worktree_root", Value::String(worktree_root)),
        ("pre_procedure_head", Value::String(pre_procedure_head)),
        (
            "pre_procedure_state_b64",
            Value::String(b64encode(&pre_state_bytes)),
        ),
        (
            "pre_procedure_state_sha256",
            Value::String(sha256_hex(&pre_state_bytes)),
        ),
        ("base_commit", a.base_commit.clone()),
        ("expected_bundle_id", a.expected_bundle_id.clone()),
        (
            "expected_review_content_id",
            a.expected_review_content_id.clone(),
        ),
        (
            "applicable_paths",
            Value::Array(py_sorted(a.applicable_paths)?),
        ),
        ("removal_paths", Value::Array(py_sorted(a.removal_paths)?)),
        ("fifth_member_applies", a.fifth_member_applies.clone()),
        ("fifth_member_sha256", a.fifth_member_sha256.clone()),
        ("user_confirmation", a.user_confirmation.clone()),
        ("approval_now", sv(a.approval_now)),
        (
            "expected_post_state_b64",
            Value::String(b64encode(&expected_post_state_bytes)),
        ),
        (
            "expected_post_state_sha256",
            Value::String(sha256_hex(&expected_post_state_bytes)),
        ),
        ("created_at", sv(a.approval_now)),
    ]);
    let payload = format!("{}\n", crate::pyfmt::dumps::dumps_indent2_sorted(&journal)?);
    let (tmp, mut file) = make_temp(temp, &parent, ".plan-approval-journal-", ".tmp")?;
    let outcome = (|| -> R<()> {
        write_flush_fsync(&mut file, payload.as_bytes()).map_err(|e| oserror(&e, None, None))?;
        drop(file);
        match link(&tmp, &full_path) {
            Ok(()) => {}
            Err(e) if e.class() == "FileExistsError" => {
                return Err(wf(
                    "PlanApprovalTransactionInProgressError",
                    format!(
                        "{} already exists -- a plan-approval transaction is already open for \
                         this repository; resume or take over the existing one rather than \
                         opening a second one",
                        path_text(&full_path)
                    ),
                ))
            }
            Err(e) => return Err(e.into()),
        }
        fsync_dir(&parent)?;
        Ok(())
    })();
    unlink_missing_ok(&tmp)?;
    outcome?;
    Ok(journal)
}

/// `(x.get(key) or {})` of a value that must be a dict.
fn get_or_falsy_dict(x: &Value, key: &str) -> R<Value> {
    let got = get_v(x, key)?;
    Ok(if py_truthy(&got) {
        got
    } else {
        Value::Object(Map::new())
    })
}

// ---------------------------------------------------------------------------------------------
// the routing
// ---------------------------------------------------------------------------------------------

/// The arguments of [`route_work_item`] (the Python's keyword arguments; `mapping_path` and
/// `base_commit` default to `None`).
pub struct RouteArgs<'a> {
    pub work_item_id: &'a Value,
    pub work_item_type: &'a Value,
    pub work_item_kind: &'a Value,
    pub plan_path: &'a Value,
    pub registry_path: &'a Value,
    pub plan_revision: &'a Value,
    pub now: &'a Value,
    pub mapping_path: &'a Value,
    pub base_commit: &'a Value,
}

/// `route_work_item(state, config, *, work_item_id, work_item_type, work_item_kind, plan_path,
/// registry_path, plan_revision, now, mapping_path=None, base_commit=None, repo_root=None)`
/// (workflow_state.py:11120): creates the item (a fresh id) or resumes it (a non-terminal one);
/// returns the new state, the input untouched.
pub fn route_work_item(
    git: &dyn GitRunner,
    state: &Value,
    config: &Value,
    a: &RouteArgs<'_>,
    repo_root: Option<&Path>,
) -> R<Value> {
    validate_work_item_id(a.work_item_id)?;
    validate_work_item_type(a.work_item_type)?;
    validate_work_item_kind(a.work_item_kind)?;
    // a valid id is a `str`
    let wid = a.work_item_id.as_str().unwrap_or_default();
    let mut new_state = state.clone();
    let work_items = setdefault(&mut new_state, "work_items", Value::Object(Map::new()))?;
    let existing = get_v(work_items, wid)?;
    if !existing.is_null() {
        let phase = get_v(&existing, "phase")?;
        if in_frozenset(&phase, TERMINAL_PHASES)? {
            return Err(wf(
                "WorkItemTerminalReuseError",
                format!(
                    "{} already exists at a terminal phase ({}) -- use a new work_item_id",
                    py_repr_str(wid),
                    py_repr_value(&get_v(&existing, "phase")?)
                ),
            ));
        }
    }
    if existing.is_null() {
        if let Some(root) = repo_root {
            identity_reference_admits(git, root, wid, None, None)?;
        }
        let governing = assert_default_admits_new_work_item(config)?;
        let mut item = default_work_item(&NewWorkItem {
            work_item_id: a.work_item_id,
            work_item_type: a.work_item_type,
            work_item_kind: a.work_item_kind,
            plan_path: a.plan_path,
            registry_path: a.registry_path,
            governing_workflow_version: &governing,
            plan_revision: a.plan_revision,
            last_transition: a.now,
            mapping_path: a.mapping_path,
            base_commit: a.base_commit,
        })?;
        set_item(&mut item, "feedback_layout", sv(FEEDBACK_LAYOUT_SCOPED))?;
        set_item(work_items, wid, item)?;
    } else {
        assert_plan_stage_non_ready_phase(&existing, wid, "advance its plan revision")?;
        let item = work_items
            .get_mut(wid)
            .expect("the existing item is in work_items");
        for (field, supplied) in [
            ("plan_path", a.plan_path),
            ("registry_path", a.registry_path),
            ("mapping_path", a.mapping_path),
            ("base_commit", a.base_commit),
        ] {
            if supplied.is_null() {
                continue;
            }
            let stored = get_v(item, field)?;
            if stored.is_null() {
                set_item(item, field, supplied.clone())?;
            } else if !py_eq(&stored, supplied) {
                return Err(wf(
                    "WorkItemDeclarationFactConflictError",
                    format!(
                        "{wid}.{field} is already {}, cannot set to {}",
                        py_repr_value(&stored),
                        py_repr_value(supplied)
                    ),
                ));
            }
        }
        set_item(item, "plan_revision", a.plan_revision.clone())?;
        let revision = plus_one(&get_or(item, "state_revision", Value::from(1))?)?;
        set_item(item, "state_revision", revision)?;
        set_item(item, "last_transition", a.now.clone())?;
    }
    let active = get_v(&new_state, "active_work_item_id")?;
    if active.is_null() || py_eq(&active, a.work_item_id) {
        set_item(
            &mut new_state,
            "active_work_item_id",
            a.work_item_id.clone(),
        )?;
    }
    Ok(new_state)
}

// ---------------------------------------------------------------------------------------------
// the amendment request
// ---------------------------------------------------------------------------------------------

/// `request_plan_amendment(state, work_item_id, reason, *, repo_root, now)`
/// (workflow_state.py:14891): `/request-plan-amendment`'s sole writer, run under the lifecycle
/// lock. Refuses a wrong phase, a checkpoint in progress or claimed, a registry naming a
/// checkpoint without an id or with an id the anchor grammar cannot name, and an approval commit
/// not reachable from `HEAD`; then supersedes `plan_approval`, appends the history entry, moves
/// the item to `AMENDING_PLAN` and (two-stage) consumes the review binding. Returns the new state.
pub fn request_plan_amendment(
    git: &dyn GitRunner,
    state: &Value,
    work_item_id: &str,
    reason: &Value,
    repo_root: &Path,
    now: &str,
) -> R<Value> {
    b::assert_lifecycle_lock_held(git, repo_root, work_item_id)?;
    let wid = sv(work_item_id);
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    let phase = get_v(work_item, "phase")?;
    if !in_frozenset(&phase, _AMENDMENT_REQUEST_ALLOWED_PHASES)? {
        let mut allowed: Vec<String> = _AMENDMENT_REQUEST_ALLOWED_PHASES
            .iter()
            .map(|s| s.to_string())
            .collect();
        allowed.sort();
        return Err(wf(
            "WrongPhaseForAmendmentRequestError",
            format!(
                "{work_item_id} is at phase {} -- /request-plan-amendment requires phase in {}",
                py_repr_value(&phase),
                py_repr_list(&allowed)
            ),
        ));
    }
    let checkpoints = get_or(work_item, "checkpoints", Value::Object(Map::new()))?;
    let mut in_progress: Vec<Value> = Vec::new();
    for (cid, cp) in py_items(&checkpoints)? {
        if py_eq(&get_v(cp, "status")?, &sv("IN_PROGRESS")) {
            in_progress.push(sv(cid));
        }
    }
    if let Some(first) = in_progress.first() {
        let current = get_v(work_item, "current_checkpoint_id")?;
        let named = if in_progress.iter().any(|c| py_eq(c, &current)) {
            current
        } else {
            first.clone()
        };
        return Err(wf(
            "AmendmentCheckpointActiveError",
            format!(
                "{} has a checkpoint IN_PROGRESS ({}) -- /request-plan-amendment refuses while \
                 implementation is live. {}",
                py_repr_str(work_item_id),
                py_repr_value(&named),
                release_start_next_step(&wid, &named, true)
            ),
        ));
    }
    if let Some(claim) = resolve_claim(git, repo_root, work_item_id)? {
        let checkpoint_id = get_v(&claim, "checkpoint_id")?;
        return Err(wf(
            "AmendmentCheckpointActiveError",
            format!(
                "{} has an outstanding checkpoint claim (checkpoint {}, worktree {}) -- \
                 /request-plan-amendment refuses while a checkpoint start is in flight, even \
                 though WORKFLOW_STATE.json may not show it IN_PROGRESS yet. {}",
                py_repr_str(work_item_id),
                py_repr_value(&checkpoint_id),
                py_repr_value(&get_v(&claim, "worktree_root")?),
                release_start_next_step(&wid, &get_v(&claim, "checkpoint_id")?, false)
            ),
        ));
    }
    if let Some(registry) = load_authoritative_registry_or_none(git, repo_root, work_item, false)? {
        let rows = || -> R<Vec<Value>> {
            Ok(py_iter(&get_or(
                &registry,
                "checkpoints",
                Value::Array(Vec::new()),
            )?)?)
        };
        let mut missing: Vec<String> = Vec::new();
        for (i, row) in rows()?.iter().enumerate() {
            if !py_in(&sv("id"), row)? {
                missing.push(i.to_string());
            }
        }
        if !missing.is_empty() {
            return Err(wf(
                "AmendmentRegistryMissingIdError",
                format!(
                    "{work_item_id}'s registry ({}) has checkpoint entries with no 'id' key at \
                     index/indices [{}] -- cannot check anchor-shape compatibility",
                    py_str_value(&get_v(work_item, "registry_path")?),
                    missing.join(", ")
                ),
            ));
        }
        let mut unsupported: Vec<Value> = Vec::new();
        for row in rows()? {
            if !checkpoint_id_supports_anchor(py_subscript(&row, "id")?)? {
                unsupported.push(py_subscript(&row, "id")?.clone());
            }
        }
        if !unsupported.is_empty() {
            return Err(wf(
                "AmendmentCheckpointIdShapeError",
                format!(
                    "{work_item_id}'s registry ({}) names checkpoint id(s) {} that are not of the \
                     shape 'CP<digits>[A-Z]?' -- the plan-amendment anchor grammar \
                     (D-Plan-Amendment-4) can never be satisfied for these, so \
                     /request-plan-amendment refuses before superseding plan_approval",
                    py_str_value(&get_v(work_item, "registry_path")?),
                    py_repr_value(&Value::Array(unsupported))
                ),
            ));
        }
    }
    let plan_approval = get_or_falsy_dict(work_item, "plan_approval")?;
    let base_commit = py_str_value(py_subscript(work_item, "base_commit")?);
    let head = rev_parse_head(git, repo_root)?;
    let review_content_id = get_v(&plan_approval, "approved_review_content_id")?;
    let approval_commit = discover_plan_approval_commit(
        git,
        repo_root,
        &wid,
        &review_content_id,
        &base_commit,
        &head,
    )?;
    let reachable = match &approval_commit {
        Some(c) => is_ancestor(git, repo_root, c, &head)?,
        None => false,
    };
    let Some(approval_commit) = approval_commit.filter(|_| reachable) else {
        return Err(wf(
            "AmendmentApprovalCommitUnreachableError",
            format!(
                "{work_item_id}'s current plan_approval commit is not discoverable in \
                 {base_commit}..{head}, or not an ancestor of it -- refusing before superseding \
                 anything"
            ),
        ));
    };
    let mut new_state = state.clone();
    let item = subscript_mut(subscript_mut(&mut new_state, "work_items")?, work_item_id)?;
    let history_len = py_len(setdefault(
        item,
        "amendment_history",
        Value::Array(Vec::new()),
    )?)?;
    let new_entry = obj(vec![
        ("amendment_id", Value::String(history_len.to_string())),
        ("requested_at", sv(now)),
        ("requested_from_phase", phase),
        ("reason", reason.clone()),
        ("superseded_plan_revision", get_v(item, "plan_revision")?),
        ("superseded_plan_approval", get_v(item, "plan_approval")?),
        (
            "checkpoints_snapshot",
            get_or(item, "checkpoints", Value::Object(Map::new()))?,
        ),
        (
            "pre_amendment_approval_commit",
            Value::String(approval_commit),
        ),
        ("resolved_at_plan_revision", Value::Null),
    ]);
    append(
        item.get_mut("amendment_history")
            .expect("setdefault stored it"),
        new_entry,
    )?;
    set_item(
        subscript_mut(item, "plan_approval")?,
        "status",
        sv("SUPERSEDED"),
    )?;
    set_item(item, "amendment_base_commit", Value::String(head))?;
    set_item(item, "phase", sv("AMENDING_PLAN"))?;
    if in_frozenset(
        &get_v(item, "governing_workflow_version")?,
        TWO_STAGE_PLAN_REVIEW_VERSIONS,
    )? {
        let revision = get_v(item, "plan_revision")?;
        write_consumed_plan_review_binding(item, &review_content_id, &revision, now)?;
    }
    let revision = plus_one(&get_or(item, "state_revision", Value::from(1))?)?;
    set_item(item, "state_revision", revision)?;
    set_item(item, "last_transition", sv(now))?;
    Ok(new_state)
}

/// `request_plan_amendment_transaction(repo_root, work_item_id, reason, *, now)`
/// (workflow_state.py:8942): under the lifecycle lock, the amendment side of the lag probe and
/// the predicate list, then one `state_transaction` whose mutator runs
/// [`request_plan_amendment`] and publishes the `OPEN` witness before the state. A failed
/// transaction rolls the published witness back unless the working state already holds the
/// entry (or cannot be read). Returns the published state.
pub fn request_plan_amendment_transaction(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    reason: &Value,
    now: &str,
) -> R<Value> {
    request_plan_amendment_transaction_with(
        git,
        temp,
        repo_root,
        work_item_id,
        reason,
        now,
        |mutate| {
            let stash = Stash::default();
            state_transaction(
                repo_root,
                |state: &mut Value| mutate(state).map_err(|e| stash.lower(e)),
                TxOptions::default(),
                temp,
            )
            .map_err(|w| stash.raise(w))
        },
    )
}

/// [`request_plan_amendment_transaction`] with its one state write made by `publish`, which
/// runs the mutator it is given as `state_transaction` does (the step subcommand `amendment
/// request` passes its transaction runner's write, slice A2b-ii). The lifecycle lock, the
/// evaluation, the witness publish inside the mutator and the rollback of a failed write are
/// this function's, unchanged.
pub fn request_plan_amendment_transaction_with(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    reason: &Value,
    now: &str,
    publish: impl FnOnce(&mut dyn FnMut(&mut Value) -> R<Value>) -> R<Value>,
) -> R<Value> {
    lifecycle_lock(git, repo_root, work_item_id, || {
        let (witness, _probe) = evaluate_lifecycle(
            git,
            temp,
            repo_root,
            work_item_id,
            LIFECYCLE_SIDE_AMENDMENT,
            None,
        )?;
        let here = b::here_identity(git, repo_root)?;
        let head_len =
            history(committed_view(git, repo_root, "HEAD", work_item_id)?.as_ref()).len();
        let published: std::cell::RefCell<Option<Value>> = std::cell::RefCell::new(None);
        let mut mutate = |state: &mut Value| -> R<Value> {
            let new_state =
                request_plan_amendment(git, state, work_item_id, reason, repo_root, now)?;
            let item = py_subscript(py_subscript(&new_state, "work_items")?, work_item_id)?;
            let item_history = py_subscript(item, "amendment_history")?;
            let seq = py_len(item_history)?;
            let status = py_subscript(&witness, "status")?;
            let expected_previous = if py_eq(status, &sv(AMENDMENT_WITNESS_NONE)) {
                Value::from(0)
            } else {
                py_subscript(&witness, "amendment_seq")?.clone()
            };
            let seq_v = Value::from(seq);
            if !py_eq(&seq_v, &plus_one(&expected_previous)?) || head_len + 1 > seq {
                let evidence = obj(vec![
                    ("seq", seq_v.clone()),
                    (
                        "witness_seq",
                        py_subscript(&witness, "amendment_seq")?.clone(),
                    ),
                ]);
                let unrecorded =
                    unrecorded_local_amendment(&path_text(repo_root), &sv(work_item_id), &witness)?;
                if let Some(unrecorded) = unrecorded {
                    return Err(refusal(
                        "StaleLifecycleStateError",
                        format!("{}: {unrecorded}", py_repr_str(work_item_id)),
                        Some(evidence),
                    ));
                }
                return Err(refusal(
                    "StaleLifecycleStateError",
                    format!(
                        "{}: this request would be amendment seq {seq}, but the witness records \
                         seq {} ({}) and this worktree's HEAD holds {head_len} -- merge the \
                         recorded amendment first",
                        py_repr_str(work_item_id),
                        py_str_value(py_subscript(&witness, "amendment_seq")?),
                        py_str_value(status),
                    ),
                    Some(evidence),
                ));
            }
            let last = last_item(item_history)?;
            let mut fields = Map::new();
            fields.insert("amendment_seq".into(), seq_v);
            fields.insert("status".into(), sv(AMENDMENT_WITNESS_OPEN));
            fields.insert(
                "amendment_base_commit".into(),
                get_v(item, "amendment_base_commit")?,
            );
            fields.insert(
                "requester_worktree_root".into(),
                py_subscript(&here, "root")?.clone(),
            );
            fields.insert(
                "requester_worktree_git_dir".into(),
                py_subscript(&here, "git_dir")?.clone(),
            );
            fields.insert(
                "requester_branch".into(),
                py_subscript(&here, "branch")?.clone(),
            );
            fields.insert("state_revision".into(), get_v(item, "state_revision")?);
            fields.insert("requested_at".into(), get_v(&last, "requested_at")?);
            fields.insert(
                "request_projection_sha256".into(),
                sv(&amendment_request_projection_sha256(&last)?),
            );
            fields.insert("previous".into(), witness_without_previous(&witness)?);
            let opened = witness_template(&sv(work_item_id), &fields)?;
            publish_amendment_witness(git, temp, repo_root, work_item_id, &opened)?;
            *published.borrow_mut() = Some(opened);
            Ok(new_state)
        };
        let outcome = publish(&mut mutate);
        let failure = match outcome {
            Ok(state) => return Ok(state),
            Err(e) => e,
        };
        let opened = published.borrow_mut().take();
        if let Some(opened) = opened {
            let seq = seq_of(py_subscript(&opened, "amendment_seq")?)?;
            let found = match working_view(&path_text(repo_root), work_item_id) {
                Ok(view) => Some(entry(view.as_ref(), seq).cloned()),
                Err(Error::Workflow(w)) if w.is_a("LifecycleStateUnreadableError") => {
                    // undecidable: leave the witness to the orphan test
                    Some(Some(Value::Object(Map::new())))
                }
                Err(e) => return Err(e),
            }
            .flatten();
            let roll_back = match &found {
                None => true,
                Some(e) if py_truthy(e) => !py_eq(
                    &sv(&amendment_request_projection_sha256(e)?),
                    py_subscript(&opened, "request_projection_sha256")?,
                ),
                Some(_) => false,
            };
            if roll_back {
                rollback_witness(git, temp, repo_root, work_item_id, &opened)?;
            }
        }
        Err(failure)
    })
}

// ---------------------------------------------------------------------------------------------
// the resumption and the gate-policy adoption
// ---------------------------------------------------------------------------------------------

/// `resume_implementation(repo_root, work_item_id, now, user_confirmation)`
/// (workflow_state.py:19172): validates the confirmation, then, holding the lifecycle lock, one
/// `state_transaction` whose mutator runs the claim side of the lifecycle and
/// `resume_implementation_state`. Returns the new state.
pub fn resume_implementation(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    now: &str,
    user_confirmation: &Value,
) -> R<Value> {
    validate_user_only_confirmation(user_confirmation, &sv(work_item_id), &sv("resumption"))?;
    lifecycle_lock(git, repo_root, work_item_id, || {
        let stash = Stash::default();
        state_transaction(
            repo_root,
            |state: &mut Value| {
                (|| -> R<Value> {
                    enforce_claim_lifecycle(git, temp, repo_root, work_item_id)?;
                    resume_implementation_state(
                        git,
                        state,
                        repo_root,
                        work_item_id,
                        now,
                        user_confirmation,
                    )
                })()
                .map_err(|e| stash.lower(e))
            },
            TxOptions::default(),
            temp,
        )
        .map_err(|w| stash.raise(w))
    })
}

/// `adopt_gate_policy(repo_root, *, confirmation, now)` (workflow_state.py:21321): adopts the
/// working-tree `GATE_POLICY.json` after the preview, the confirmation and the index checks:
/// records the adoption and the reset floor in one `state_transaction`, stages them, commits
/// with the adoption trailer, validates the commit and clears the gate-policy caches. Returns the
/// commit sha.
pub fn adopt_gate_policy(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    repo_root: &Path,
    confirmation: &Value,
    now: &Value,
) -> R<String> {
    let preview = gate_policy_adoption_preview(cx, repo_root)?;
    validate_gate_policy_confirmation(confirmation, py_subscript(&preview, "digest")?)?;
    t::assert_index_clean_apart_from_state(cx.git, repo_root)?;
    let policy = py_subscript(&preview, "policy")?;
    let lowered = py_subscript(&preview, "lowered")?;
    state_transaction(
        repo_root,
        |state: &mut Value| record_gate_policy_adoption(state, policy, confirmation, now, lowered),
        TxOptions::default(),
        temp,
    )?;
    t::stage_state_for_commit(
        cx.git,
        repo_root,
        &Scope::TopLevel(
            GATE_POLICY_ADOPTION_SCOPE
                .iter()
                .map(|s| s.to_string())
                .collect(),
        ),
    )?;
    let subject = format!(
        "chore: adopt gate policy {}",
        py_str_value(py_subscript(&preview, "digest_prefix")?)
    );
    let trailer = format!(
        "{GATE_POLICY_ADOPTION_TRAILER}: {}",
        py_str_value(py_subscript(&preview, "digest")?)
    );
    run_text(
        cx.git,
        &["git", "commit", "-q", "-m", &subject, "-m", &trailer],
        repo_root,
        GitEnv::Inherit,
    )?;
    let commit = t::head_sha(cx.git, repo_root)?;
    validate_gate_policy_adoption_commit(cx, repo_root, &commit)?;
    cx.cache.clear();
    Ok(commit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64encode_is_the_standard_alphabet_with_padding() {
        assert_eq!(b64encode(b""), "");
        assert_eq!(b64encode(b"f"), "Zg==");
        assert_eq!(b64encode(b"fo"), "Zm8=");
        assert_eq!(b64encode(b"foo"), "Zm9v");
        assert_eq!(b64encode(b"foob"), "Zm9vYg==");
        assert_eq!(b64encode(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn py_len_counts_code_points_and_refuses_scalars() {
        assert_eq!(py_len(&sv("é")).unwrap(), 1);
        assert_eq!(py_len(&serde_json::json!({"a": 1})).unwrap(), 1);
        let e = py_len(&Value::Null).unwrap_err();
        assert_eq!(e.message(), "object of type 'NoneType' has no len()");
    }

    #[test]
    fn setdefault_and_set_item_follow_python() {
        let mut v = serde_json::json!({"b": 1});
        setdefault(&mut v, "a", Value::from(2)).unwrap();
        set_item(&mut v, "b", Value::from(3)).unwrap();
        assert_eq!(
            crate::pyfmt::dumps::dumps_indent2(&v).unwrap(),
            "{\n  \"b\": 3,\n  \"a\": 2\n}"
        );
        let e = setdefault(&mut serde_json::json!([]), "a", Value::Null).unwrap_err();
        assert_eq!(e.message(), "'list' object has no attribute 'setdefault'");
        let e = set_item(&mut Value::Null, "a", Value::Null).unwrap_err();
        assert_eq!(
            e.message(),
            "'NoneType' object does not support item assignment"
        );
    }
}
