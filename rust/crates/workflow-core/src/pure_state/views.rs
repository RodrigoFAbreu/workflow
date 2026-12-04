//! Reading and validating what the lifecycle, claim and acceptance code starts from: state
//! bytes, a work item's amendment view, a claim, an amendment witness, the plain state of the
//! acceptance CLIs and the state-revision step.

use std::path::Path;

use serde_json::{Map, Value};

use super::raise;
use crate::constants::{
    _RESOLUTION_RESERVATION_STR_FIELDS, AMENDMENT_WITNESS_NONE, AMENDMENT_WITNESS_OPEN,
    AMENDMENT_WITNESS_RESOLVED, AMENDMENT_WITNESS_RESOLVING, AMENDMENT_WITNESS_SCHEMA_VERSION,
    AMENDMENT_WITNESS_STATUSES, CLAIM_SCHEMA_VERSION, DEFAULT_STATE_PATH,
};
use crate::errors::{is_workflow_class, WorkflowError};
use crate::pyfmt::ops::{py_get, py_int_plus_one, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::os::{path_text, py_join, read_bytes};
use crate::pyfmt::{py_eq, py_int, py_repr_list, py_repr_value, py_str_value, py_truthy};
use crate::state_io::loads_raw;
use crate::state_reader::load_json;

fn lifecycle(class: &str, message: String, evidence: Option<Value>) -> WorkflowError {
    WorkflowError::lifecycle_refusal(class, message, evidence)
}

fn unreadable(message: String) -> WorkflowError {
    lifecycle("LifecycleStateUnreadableError", message, None)
}

/// `_parse_state_bytes(raw, where)` (line 8010): `json.loads(raw)` that must be an object;
/// `LifecycleStateUnreadableError` for undecodable bytes, a syntax error or a non-object.
pub fn parse_state_bytes(raw: &[u8], location: &str) -> Result<Value, WorkflowError> {
    let state = match loads_raw(raw) {
        Ok(v) => v,
        Err(fail) => {
            let text = fail.caught_text()?;
            return Err(unreadable(format!(
                "{location} is not readable JSON ({text})"
            )));
        }
    };
    if !state.is_object() {
        return Err(unreadable(format!("{location} is not a JSON object")));
    }
    Ok(state)
}

/// What `_item_view` answers: `{history, amendment_base_commit, state_revision}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    pub history: Vec<Value>,
    /// `None` is `Value::Null`.
    pub amendment_base_commit: Value,
    pub state_revision: Value,
}

impl ItemView {
    /// The dict Python returns.
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("history".into(), Value::Array(self.history.clone()));
        m.insert(
            "amendment_base_commit".into(),
            self.amendment_base_commit.clone(),
        );
        m.insert("state_revision".into(), self.state_revision.clone());
        Value::Object(m)
    }
}

/// `_item_view(state, work_item_id, where)` (line 8020): `None` when the state (or the item) is
/// absent; `LifecycleStateUnreadableError` for a malformed `work_items` or `amendment_history`.
pub fn item_view(
    state: Option<&Value>,
    work_item_id: &Value,
    location: &str,
) -> Result<Option<ItemView>, WorkflowError> {
    let Some(state) = state else { return Ok(None) };
    let empty = Value::Object(Map::new());
    let work_items = py_get(state, "work_items")?.unwrap_or(&empty);
    let Value::Object(items) = work_items else {
        return Err(unreadable(format!(
            "{location}: work_items is not an object"
        )));
    };
    // `work_items.get(work_item_id)`: only a string can be a key of a decoded object
    let key = py_key(work_item_id, Hashing::DictKey)?;
    let item = match key {
        PyKey::Str(s) => items.get(&s),
        _ => None,
    };
    let item = match item {
        None | Some(Value::Null) => return Ok(None),
        Some(item) => item,
    };
    if !item.is_object() {
        return Err(unreadable(format!(
            "{location}: work_items[{}] is not an object",
            py_repr_value(work_item_id)
        )));
    }
    let raw_history = py_get(item, "amendment_history")?;
    let history = match raw_history {
        Some(v) if py_truthy(v) => v.clone(),
        _ => Value::Array(Vec::new()),
    };
    let history = match history {
        Value::Array(a) if a.iter().all(Value::is_object) => a,
        _ => {
            return Err(unreadable(format!(
                "{location}: work_items[{}].amendment_history is not a list of objects",
                py_repr_value(work_item_id)
            )))
        }
    };
    let get = |name: &str| py_get(item, name).map(|v| v.cloned().unwrap_or(Value::Null));
    Ok(Some(ItemView {
        history,
        amendment_base_commit: get("amendment_base_commit")?,
        state_revision: get("state_revision")?,
    }))
}

/// `_worktree_item_view(worktree_root, work_item_id)` (line 8053): the item view of the state
/// file in `worktree_root`; an absent file is `None`, any other read failure is
/// `LifecycleStateUnreadableError`.
pub fn worktree_item_view(
    worktree_root: &str,
    work_item_id: &Value,
) -> Result<Option<ItemView>, WorkflowError> {
    let full = py_join(Path::new(worktree_root), Path::new(DEFAULT_STATE_PATH));
    let shown = path_text(&full);
    let raw = match read_bytes(&full) {
        Ok(raw) => raw,
        Err(fail) if fail.err.raw_os_error() == Some(2) => return Ok(None),
        Err(fail) => {
            return Err(unreadable(format!(
                "cannot read {shown} ({})",
                fail.text(&full)
            )))
        }
    };
    let state = parse_state_bytes(&raw, &shown)?;
    item_view(Some(&state), work_item_id, &shown)
}

/// `_journal_holds_token(worktree_root, token)` (line 8078): whether the plan-approval journal of
/// the worktree is open and names `token` as its owner or one of its previous owners. An
/// unreadable journal is `LifecycleStateUnreadableError`.
pub fn journal_holds_token(worktree_root: &str, token: &Value) -> Result<bool, WorkflowError> {
    let journal = match crate::plan_guard::read_plan_approval_journal(
        Path::new(worktree_root),
        super::paths::default_journal_path(),
    ) {
        Ok(j) => j,
        Err(e) if e.is_a("PlanApprovalJournalUnavailableError") => {
            return Err(unreadable(format!(
                "the plan-approval journal in {worktree_root} is unreadable ({})",
                e.message()
            )))
        }
        Err(e) => return Err(e),
    };
    let Some(journal) = journal else {
        return Ok(false);
    };
    let is_token = |v: &Value| py_eq(token, v);
    Ok(py_get(&journal, "owner_token")?.is_some_and(is_token)
        || matches!(py_get(&journal, "previous_owner_tokens")?, Some(Value::Array(a)) if a.iter().any(is_token)))
}

fn ownership(message: String) -> WorkflowError {
    raise("CheckpointOwnershipUnavailableError", message)
}

/// `_validate_claim(path, data, work_item_id)` (line 6006): the claim record is an object of the
/// current schema with its string fields, naming `work_item_id`;
/// `CheckpointOwnershipUnavailableError` otherwise. Returns `data`.
pub fn validate_claim<'a>(
    path: &Path,
    data: &'a Value,
    work_item_id: &Value,
) -> Result<&'a Value, WorkflowError> {
    let shown = path_text(path);
    let schema_ok = data.is_object()
        && py_eq(
            py_get(data, "schema_version")?.unwrap_or(&Value::Null),
            &Value::from(CLAIM_SCHEMA_VERSION),
        );
    if !schema_ok {
        return Err(ownership(format!(
            "{shown} has an unsupported shape/schema_version (expected {CLAIM_SCHEMA_VERSION})"
        )));
    }
    const REQUIRED: [&str; 8] = [
        "work_item_id",
        "checkpoint_id",
        "repo_root",
        "git_common_dir",
        "worktree_root",
        "worktree_git_dir",
        "claimed_at",
        "owner_token",
    ];
    let missing: Vec<String> = REQUIRED
        .iter()
        .filter(|f| !matches!(py_get(data, f), Ok(Some(Value::String(_)))))
        .map(|f| (*f).to_string())
        .collect();
    if !missing.is_empty() {
        return Err(ownership(format!(
            "{shown} is missing/malformed fields {}",
            py_repr_list(&missing)
        )));
    }
    let recorded = py_subscript(data, "work_item_id")?;
    if !py_eq(recorded, work_item_id) {
        return Err(ownership(format!(
            "{shown} records work item {}, not {}",
            py_repr_value(recorded),
            py_repr_value(work_item_id)
        )));
    }
    Ok(data)
}

/// `_validate_witness(path, data, work_item_id)` (line 8176): the amendment witness is an object
/// of the current schema for `work_item_id`, with a known status whose fields it carries;
/// `AmendmentWitnessUnavailableError` (evidence `witness_path`) otherwise. Returns `data`.
pub fn validate_witness<'a>(
    path: &Path,
    data: &'a Value,
    work_item_id: &Value,
) -> Result<&'a Value, WorkflowError> {
    let shown = path_text(path);
    let refuse = |reason: String| -> WorkflowError {
        let mut evidence = Map::new();
        evidence.insert("witness_path".into(), Value::String(shown.clone()));
        lifecycle(
            "AmendmentWitnessUnavailableError",
            format!(
                "the amendment witness {shown} {reason} -- refusing, as for an undecidable claim (INV-3)"
            ),
            Some(Value::Object(evidence)),
        )
    };
    let get = |name: &str| -> Result<Value, WorkflowError> {
        Ok(py_get(data, name)?.cloned().unwrap_or(Value::Null))
    };
    let schema_ok = data.is_object()
        && py_eq(
            &get("schema_version")?,
            &Value::from(AMENDMENT_WITNESS_SCHEMA_VERSION),
        );
    if !schema_ok {
        return Err(refuse(format!(
            "has an unsupported shape/schema_version (expected {AMENDMENT_WITNESS_SCHEMA_VERSION})"
        )));
    }
    let recorded = get("work_item_id")?;
    if !py_eq(&recorded, work_item_id) {
        return Err(refuse(format!(
            "records work item {}, not {}",
            py_repr_value(&recorded),
            py_repr_value(work_item_id)
        )));
    }
    let status = get("status")?;
    py_key(&status, Hashing::SetElement)?; // `status not in AMENDMENT_WITNESS_STATUSES`
    let status_text = match status.as_str() {
        Some(s) if AMENDMENT_WITNESS_STATUSES.contains(&s) => s,
        _ => {
            return Err(refuse(format!(
                "has unknown status {}",
                py_repr_value(&status)
            )))
        }
    };
    let seq = get("amendment_seq")?;
    let (seq_neg, seq_digits) = match (&seq, py_int(&seq)) {
        (Value::Number(_), Some((neg, digits))) if !neg => (neg, digits),
        _ => {
            return Err(refuse(format!(
                "has a malformed amendment_seq {}",
                py_repr_value(&seq)
            )))
        }
    };
    let seq_is_zero = seq_digits == "0" && !seq_neg;
    if (status_text == AMENDMENT_WITNESS_NONE) != seq_is_zero {
        return Err(refuse(format!(
            "pairs status {} with amendment_seq {}",
            py_repr_value(&status),
            py_str_value(&seq)
        )));
    }
    let is_str = |name: &str| -> Result<bool, WorkflowError> {
        Ok(matches!(py_get(data, name)?, Some(Value::String(_))))
    };
    if status_text != AMENDMENT_WITNESS_NONE && !is_str("request_projection_sha256")? {
        return Err(refuse("is missing its request_projection_sha256".into()));
    }
    if status_text == AMENDMENT_WITNESS_RESOLVED && !is_str("resolution_projection_sha256")? {
        return Err(refuse(
            "is RESOLVED without a resolution_projection_sha256".into(),
        ));
    }
    if status_text == AMENDMENT_WITNESS_RESOLVING {
        let reservation = get("resolution_reservation")?;
        let well_formed = reservation.is_object()
            && _RESOLUTION_RESERVATION_STR_FIELDS
                .iter()
                .all(|f| matches!(py_get(&reservation, f), Ok(Some(Value::String(_)))))
            && matches!(
                py_get(&reservation, "resolver_branch")?,
                None | Some(Value::Null | Value::String(_))
            );
        if !well_formed {
            return Err(refuse(
                "is RESOLVING without a well-formed resolution_reservation".into(),
            ));
        }
    }
    if (status_text == AMENDMENT_WITNESS_OPEN || status_text == AMENDMENT_WITNESS_RESOLVING)
        && !get("previous")?.is_object()
    {
        return Err(refuse(format!(
            "is {status_text} without the previous witness it replaced"
        )));
    }
    Ok(data)
}

/// `_plain_command_state(repo_root, work_item_id)` (line 20445): the validated state of the
/// plain commands. A missing, malformed or unknown state is `_AcceptanceCliRefusal` (`StateMissing`,
/// `StateMalformed`, `UnknownWorkItem`); a corrupt file, an `OSError` and the like pass through.
pub fn plain_command_state(repo_root: &Path, work_item_id: &Value) -> Result<Value, WorkflowError> {
    let path = py_join(repo_root, Path::new(DEFAULT_STATE_PATH));
    let refusal =
        |name: &str, message: String| WorkflowError::acceptance_cli_refusal(name, message);
    let Some(state) = load_json(&path)? else {
        // `_load_json` answers None for JSON null as well as for an absent file
        return Err(if std::fs::metadata(&path).is_ok() {
            refusal(
                "StateMalformed",
                format!(
                    "{DEFAULT_STATE_PATH} holds JSON null, not an object holding a work_items \
                     object; restore it from Git"
                ),
            )
        } else {
            refusal(
                "StateMissing",
                format!("{DEFAULT_STATE_PATH} does not exist"),
            )
        });
    };
    let items = match state.get("work_items") {
        Some(Value::Object(items)) if state.is_object() => items,
        _ => {
            return Err(refusal(
                "StateMalformed",
                format!("{DEFAULT_STATE_PATH} is not an object holding a work_items object"),
            ))
        }
    };
    let found = match py_key(work_item_id, Hashing::DictKey)? {
        PyKey::Str(s) => items.get(&s),
        _ => None,
    };
    match found {
        None => Err(refusal("UnknownWorkItem", py_str_value(work_item_id))),
        Some(item) if !item.is_object() => Err(refusal(
            "StateMalformed",
            format!(
                "work_items[{}] is not an object",
                py_repr_value(work_item_id)
            ),
        )),
        Some(_) => Ok(state),
    }
}

/// `_require_state_revision_step(commit, before_item, after_item, error)` (line 19036): a
/// state-writer commit advances the item's `state_revision` by exactly one; otherwise `error`
/// (a workflow exception class) is raised. `isinstance(x, int)` includes `bool`.
pub fn require_state_revision_step(
    commit: &Value,
    before_item: &Value,
    after_item: &Value,
    error: &str,
) -> Result<(), WorkflowError> {
    assert!(
        is_workflow_class(error),
        "{error} is not a workflow exception class"
    );
    let before = py_get(before_item, "state_revision")?.unwrap_or(&Value::Null);
    let after = py_get(after_item, "state_revision")?.unwrap_or(&Value::Null);
    let advanced = match (py_int(before), py_int(after)) {
        (Some((neg, digits)), Some(after)) => py_int_plus_one(neg, &digits) == after,
        _ => false,
    };
    if !advanced {
        return Err(raise(
            error,
            format!(
                "{} moves state_revision from {} to {}, not by one",
                py_str_value(commit),
                py_repr_value(before),
                py_repr_value(after)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn state_bytes() {
        assert_eq!(
            parse_state_bytes(b"[1]", "w").unwrap_err().message(),
            "w is not a JSON object"
        );
        assert!(parse_state_bytes(b"{", "w")
            .unwrap_err()
            .message()
            .starts_with("w is not readable JSON (Expecting property name"));
    }

    #[test]
    fn item_views() {
        let state =
            json!({"work_items": {"a": {"amendment_history": [{"x": 1}], "state_revision": 4}}});
        let v = item_view(Some(&state), &json!("a"), "w").unwrap().unwrap();
        assert_eq!(v.state_revision, json!(4));
        assert!(item_view(Some(&state), &json!("b"), "w").unwrap().is_none());
        let bad = json!({"work_items": {"a": {"amendment_history": [1]}}});
        assert_eq!(
            item_view(Some(&bad), &json!("a"), "w")
                .unwrap_err()
                .message(),
            "w: work_items['a'].amendment_history is not a list of objects"
        );
    }

    #[test]
    fn revision_step() {
        let item = |r: Value| json!({"state_revision": r});
        let step = |a: Value, b: Value| {
            require_state_revision_step(
                &json!("c"),
                &item(a),
                &item(b),
                "MalformedLegacyRetirementCommitError",
            )
        };
        assert!(step(json!(true), json!(2)).is_ok());
        assert!(step(json!(99), json!(100)).is_ok());
        assert_eq!(
            step(json!(1), json!("2")).unwrap_err().message(),
            "c moves state_revision from 1 to '2', not by one"
        );
        assert!(step(json!("1"), json!(2)).is_err());
    }
}
