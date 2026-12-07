//! The policy records of slice 5p that read only the values they are given: the audit of a
//! verdict a session wrote itself (`local_review_audit`, through the [`ReviewGatePolicy`] seam of
//! `review_stage_audit`), the ledger inputs and the `policy_evidence` of a `POLICY_SATISFIED`
//! record (`_policy_ledger_inputs`, `build_policy_evidence`), the record's trailer value
//! (`gate_satisfied_by_trailer`), the remediation child (`create_remediation_child_work_item`) and
//! the `/apply-pr-review` consumption write (`mark_pr_key_applied`). Each names its Python line
//! (Workflow 2.29.20).
//!
//! The state, the evaluation, the ledger entries, the record and the configuration are decoded
//! JSON a hand edit may have broken (D-011): every wrong type raises CPython's exception at the
//! point Python raises it. The ids, the paths, the key and the time come from the commands and
//! are `str`.
//!
//! The record builder and the re-evaluation, which run the gate evaluation and the content-id
//! computations against the repository, are `crate::policy_records_git`.

use std::borrow::Cow;
use std::path::Path;

use serde_json::{Map, Value};

use super::acceptance::py_dict_of;
use super::approval_basis::{append, bump, item_mut};
use super::defaults::{assert_default_admits_new_work_item, default_work_item, NewWorkItem};
use super::raise;
use super::review_audit::{review_stage_audit, ReviewGatePolicy};
use crate::constants::{LOCAL_RUN_REF_PREFIX, POLICY_CONFIRMATION_PREFIX, POLICY_EVIDENCE_TRUST};
use crate::errors::WorkflowError;
use crate::fingerprint::validate_work_item_id;
use crate::fingerprint_constants::FEEDBACK_LAYOUT_SCOPED;
use crate::gate_policy_constants::GATE_EVIDENCE_KEY;
use crate::gate_policy_evidence::{gate_evidence_of, ledger_entry_sha256};
use crate::git_transitions_5f_policy::slice12;
use crate::git_transitions_5g2::{set_item, setdefault};
use crate::pyfmt::ops::{py_get, py_in, py_items, py_iter, py_subscript};
use crate::pyfmt::{py_eq, py_repr_str, py_truthy};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// `local_review_audit(repo_root, state, work_item_id, stage, *, feedback_text, feedback_path)`
/// (line 21440): `review_stage_audit` of a verdict this session wrote itself, whose `run_ref` is
/// `session:local <feedback_path>`.
pub fn local_review_audit(
    policy: &dyn ReviewGatePolicy,
    repo_root: &Path,
    state: &Value,
    work_item_id: &str,
    stage: &str,
    feedback_text: &str,
    feedback_path: &str,
) -> Result<Option<Value>, WorkflowError> {
    let run_ref = format!("{LOCAL_RUN_REF_PREFIX} {feedback_path}");
    review_stage_audit(
        policy,
        repo_root,
        state,
        work_item_id,
        stage,
        feedback_text,
        Some(&run_ref),
    )
}

/// `entry.get(key)`: the value, `None` when absent; a non-dict entry is the `AttributeError`.
fn got(entry: &Value, key: &str) -> Result<Value, WorkflowError> {
    Ok(py_get(entry, key)?.cloned().unwrap_or(Value::Null))
}

/// `_policy_ledger_inputs(entry)` (line 21492): `None` for an absent stage, else its bundle id,
/// verdict, round, verdict hash, the sha256 of its canonical bytes, run reference and reviewer
/// model, each read with `.get` in that order.
pub fn policy_ledger_inputs(entry: &Value) -> Result<Value, WorkflowError> {
    if entry.is_null() {
        return Ok(Value::Null);
    }
    let mut out = Map::new();
    for key in ["bundle_id", "verdict", "round", "verdict_sha256"] {
        out.insert(key.to_owned(), got(entry, key)?);
    }
    out.insert(
        "ledger_entry_sha256".to_owned(),
        ledger_entry_sha256(entry)?.map_or(Value::Null, Value::String),
    );
    for key in ["run_ref", "reviewer_model"] {
        out.insert(key.to_owned(), got(entry, key)?);
    }
    Ok(Value::Object(out))
}

/// `build_policy_evidence(repo_root, state, evaluation, *, now)` (line 21503): the
/// `policy_evidence` of a `POLICY_SATISFIED` record. `repo_root` is not read by the Python, so it
/// is not a parameter here. The values are read in the order of the Python's dict display:
/// `state.get("gate_policy_adoption") or {}`, `evaluation["evidence"]`, `evaluation["digests"]`,
/// then key by key (`digests["adopted"]` twice: its truthiness decides whether `adopted_at` is
/// read from the adoption); every requirement is `dict(r)`; `workflow_release` is
/// `workflow_protocol.WORKFLOW_RELEASE`.
pub fn build_policy_evidence(state: &Value, evaluation: &Value, now: &str) -> R<Value> {
    let adoption = match py_get(state, "gate_policy_adoption")? {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Object(Map::new()),
    };
    let evidence = py_subscript(evaluation, "evidence")?;
    let digests = py_subscript(evaluation, "digests")?;
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| {
        out.insert(key.to_owned(), value);
    };
    put(
        "policy_digest",
        py_subscript(evaluation, "policy_digest")?.clone(),
    );
    put("policy_source", py_subscript(evaluation, "source")?.clone());
    put("file_digest", py_subscript(digests, "file")?.clone());
    put("adopted_digest", py_subscript(digests, "adopted")?.clone());
    let adopted_at = if py_truthy(py_subscript(digests, "adopted")?) {
        got(&adoption, "adopted_at")?
    } else {
        Value::Null
    };
    put("adopted_at", adopted_at);
    let mut requirements = Vec::new();
    for r in py_iter(py_subscript(evaluation, "requirements")?)? {
        requirements.push(Value::Object(py_dict_of(&r)?));
    }
    put("requirements", Value::Array(requirements));
    let mut inputs = Map::new();
    inputs.insert(
        "review_content_id".to_owned(),
        py_subscript(evidence, "review_content_id")?.clone(),
    );
    let mut ledger = Map::new();
    for (name, entry) in py_items(py_subscript(evidence, "ledger")?)? {
        ledger.insert(name.clone(), policy_ledger_inputs(entry)?);
    }
    inputs.insert("ledger".to_owned(), Value::Object(ledger));
    inputs.insert(
        "gate_status_digest".to_owned(),
        py_subscript(evidence, "gate_status_digest")?.clone(),
    );
    put("inputs", Value::Object(inputs));
    put("floor_digest", py_subscript(digests, "floor")?.clone());
    put(
        "trust",
        Value::Object(py_dict_of(&POLICY_EVIDENCE_TRUST.to_value())?),
    );
    put("evaluated_at", Value::from(now));
    put(
        "workflow_release",
        Value::from(crate::protocol_constants::WORKFLOW_RELEASE),
    );
    Ok(Value::Object(out))
}

/// `gate_satisfied_by_trailer(record)` (line 21592): `policy:` plus
/// `str(record["policy_evidence"]["policy_digest"][:12])` (a list is sliced and printed too).
pub fn gate_satisfied_by_trailer(record: &Value) -> R<String> {
    let digest = py_subscript(py_subscript(record, "policy_evidence")?, "policy_digest")?;
    Ok(format!("{POLICY_CONFIRMATION_PREFIX}{}", slice12(digest)?))
}

/// The `str` arguments of `create_remediation_child_work_item` after `state` and `config`.
#[derive(Debug, Clone, Copy)]
pub struct RemediationChild<'a> {
    pub parent_work_item_id: &'a str,
    pub plan_path: &'a str,
    pub registry_path: &'a str,
    pub base_commit: &'a str,
    pub now: &'a str,
}

/// `create_remediation_child_work_item(state, config, *, parent_work_item_id, plan_path,
/// registry_path, base_commit, now)` (line 13864): a new `PLANNING` item
/// `<parent>-remediation-<n>` on a copy of the state, `n` one past the number of items whose
/// `parent_work_item_id` equals (`==`) the parent's id. In order: the parent is subscripted, every
/// item is read with `.get` (a non-dict item is the `AttributeError`), the child id is validated,
/// an existing child id is `RemediationChildAlreadyExistsError`, the configuration's default must
/// admit new work, then the parent's `work_item_type` and `work_item_kind` are subscripted and
/// `default_work_item` validates them. Answers the new state and the child id;
/// `active_work_item_id` is left alone.
pub fn create_remediation_child_work_item(
    state: &Value,
    config: &Value,
    a: &RemediationChild,
) -> R<(Value, String)> {
    let parent_id = a.parent_work_item_id;
    let items = py_subscript(state, "work_items")?;
    let parent = py_subscript(items, parent_id)?;
    // `state.get("work_items", {})` is the dict just subscripted (a subscript of any other type
    // has raised), so its keys are iterated.
    let wanted = Value::from(parent_id);
    let mut existing = 0u64;
    for (_, item) in py_items(items)? {
        if py_eq(&got(item, "parent_work_item_id")?, &wanted) {
            existing += 1;
        }
    }
    let child_id = format!("{parent_id}-remediation-{}", existing + 1);
    let child_value = Value::from(child_id.as_str());
    validate_work_item_id(&child_value)?;
    let mut new_state = state.clone();
    let work_items = setdefault(&mut new_state, "work_items", Value::Object(Map::new()))?;
    if py_in(&child_value, work_items)? {
        return Err(raise(
            "RemediationChildAlreadyExistsError",
            format!(
                "{} already exists -- remediation-child numbering should never collide; check \
                 for a hand-edited state file",
                py_repr_str(&child_id)
            ),
        )
        .into());
    }
    let governing = assert_default_admits_new_work_item(config)?;
    let none = Value::Null;
    let mut child = default_work_item(&NewWorkItem {
        work_item_id: &child_value,
        work_item_type: py_subscript(parent, "work_item_type")?,
        work_item_kind: py_subscript(parent, "work_item_kind")?,
        plan_path: &Value::from(a.plan_path),
        registry_path: &Value::from(a.registry_path),
        governing_workflow_version: &governing,
        plan_revision: &Value::from(1),
        last_transition: &Value::from(a.now),
        mapping_path: &none,
        base_commit: &none,
    })?;
    set_item(&mut child, "parent_work_item_id", wanted)?;
    set_item(&mut child, "base_commit", Value::from(a.base_commit))?;
    set_item(
        &mut child,
        "feedback_layout",
        Value::from(FEEDBACK_LAYOUT_SCOPED),
    )?;
    set_item(work_items, &child_id, child)?;
    Ok((new_state, child_id))
}

/// `mark_pr_key_applied(state, work_item_id, key, now)` (line 21968): adds `key` to a copy of the
/// item's `gate_evidence.pr_keys.applied` (`key in applied` is Python's `in`: a list compares
/// with `==`, a dict holds keys, a `str` substrings) and stores the whole evidence on a copy of the
/// state, with the revision and the time. A key already applied answers the input itself
/// (`Cow::Borrowed`), as Python returns the same object.
pub fn mark_pr_key_applied<'s>(
    state: &'s Value,
    work_item_id: &str,
    key: &str,
    now: &str,
) -> R<Cow<'s, Value>> {
    let work_item = py_subscript(py_subscript(state, "work_items")?, work_item_id)?;
    let mut evidence = gate_evidence_of(work_item)?;
    let key = Value::from(key);
    let applied = py_subscript(py_subscript(&evidence, "pr_keys")?, "applied")?;
    if py_in(&key, applied)? {
        return Ok(Cow::Borrowed(state));
    }
    let applied = evidence
        .get_mut("pr_keys")
        .and_then(|k| k.get_mut("applied"))
        .expect("pr_keys.applied was subscripted");
    append(applied, key)?;
    let mut new_state = state.clone();
    let new_item = item_mut(&mut new_state, work_item_id)?;
    set_item(new_item, GATE_EVIDENCE_KEY, evidence)?;
    bump(new_item, now)?;
    Ok(Cow::Owned(new_state))
}
