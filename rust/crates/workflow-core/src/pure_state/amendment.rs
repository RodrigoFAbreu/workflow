//! The amendment history and witness helpers of the lifecycle code: the item view's `history`
//! and `entry` accessors, the canonical JSON digest and the two projections of an
//! `amendment_history` entry, the witness records, the journal's pinned resolution and the two
//! clear literals.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::views::{item_view, parse_state_bytes, worktree_item_view, ItemView};
use crate::constants::{
    _AMENDMENT_WITNESS_FIELDS, AMENDMENT_RESOLUTION_TIME_KEYS, AMENDMENT_WITNESS_NONE,
    AMENDMENT_WITNESS_RESOLVED, AMENDMENT_WITNESS_SCHEMA_VERSION, LIFECYCLE_MIN_RELEASE,
};
use crate::errors::WorkflowError;
use crate::json::compact_sorted_bytes;
use crate::pyfmt::conv::{py_b64decode, PyInt};
use crate::pyfmt::dumps::dumps_compact_sorted;
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_key, py_sort_by_key, py_subscript, Hashing};
use crate::pyfmt::{py_eq, py_str_value, py_type_name};

fn unreadable(message: impl Into<String>) -> WorkflowError {
    WorkflowError::lifecycle_refusal("LifecycleStateUnreadableError", message.into(), None)
}

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `_history(view)` (line 8064): the `amendment_history` of an item view, `[]` without a view.
pub fn history(view: Option<&ItemView>) -> &[Value] {
    view.map_or(&[], |v| v.history.as_slice())
}

/// `_entry(view, seq)` (line 8068): the 1-based entry `seq` of the history, `None` when `seq` is
/// below 1 or beyond the history (`seq` is an `int`; a `bool` counts as 0 or 1).
pub fn entry(view: Option<&ItemView>, seq: i64) -> Option<&Value> {
    let history = history(view);
    if seq >= 1 && history.len() as i64 >= seq {
        history.get(seq as usize - 1)
    } else {
        None
    }
}

/// `_shows_resolved(view, seq)` (line 8073): the entry exists and its `resolved_at_plan_revision`
/// is not `None` (`AttributeError` for an entry that is not an object).
pub fn shows_resolved(view: Option<&ItemView>, seq: i64) -> Result<bool, WorkflowError> {
    match entry(view, seq) {
        None | Some(Value::Null) => Ok(false),
        Some(e) => Ok(!py_get(e, "resolved_at_plan_revision")?
            .unwrap_or(&Value::Null)
            .is_null()),
    }
}

/// `_journal_tokens(journal)` (line 8093): `[journal["owner_token"], *journal.get(
/// "previous_owner_tokens", [])]`.
pub fn journal_tokens(journal: &Value) -> Result<Vec<Value>, WorkflowError> {
    let mut tokens = vec![py_subscript(journal, "owner_token")?.clone()];
    if let Some(previous) = py_get(journal, "previous_owner_tokens")? {
        match previous {
            Value::Array(_) | Value::Object(_) | Value::String(_) => {
                tokens.extend(py_iter(previous)?)
            }
            other => {
                return Err(WorkflowError::builtin(
                    "TypeError",
                    format!(
                        "Value after * must be an iterable, not {}",
                        py_type_name(other)
                    ),
                ))
            }
        }
    }
    Ok(tokens)
}

/// `_canonical_json_bytes(value)` (line 7914): `json.dumps(value, sort_keys=True,
/// separators=(",", ":"), ensure_ascii=False).encode("utf-8")`, which is `json::compact_sorted_bytes`
/// (nesting over 127 levels is the writer's refusal, `DIV-NESTING`).
pub fn canonical_json_bytes(value: &Value) -> Result<Vec<u8>, WorkflowError> {
    compact_sorted_bytes(value).map_err(|e| WorkflowError::builtin("ValueError", e.to_string()))
}

/// `amendment_request_projection_sha256(entry)` (line 7918): the SHA-256 of the canonical JSON of
/// the entry without its three resolution-time keys.
pub fn amendment_request_projection_sha256(entry: &Value) -> Result<String, WorkflowError> {
    let Value::Object(map) = entry else {
        return Err(unreadable(format!(
            "an amendment_history entry must be an object, got {}",
            py_type_name(entry)
        )));
    };
    let projected: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| !AMENDMENT_RESOLUTION_TIME_KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Ok(sha256_hex(&canonical_json_bytes(&Value::Object(
        projected,
    ))?))
}

/// `amendment_resolution_projection_sha256(entry)` (line 7931): the SHA-256 of the canonical JSON
/// of the request digest, the revision, the outcome and the approved content id of a resolved
/// entry (an absent key is `null`).
pub fn amendment_resolution_projection_sha256(entry: &Value) -> Result<String, WorkflowError> {
    let resolved = match entry {
        Value::Object(_) => !py_get(entry, "resolved_at_plan_revision")?
            .unwrap_or(&Value::Null)
            .is_null(),
        _ => false,
    };
    if !resolved {
        return Err(unreadable(
            "the resolution projection is defined only for a resolved amendment_history entry",
        ));
    }
    let get = |key: &str| -> Result<Value, WorkflowError> {
        Ok(py_get(entry, key)?.cloned().unwrap_or(Value::Null))
    };
    let mut projected = Map::new();
    projected.insert(
        "request_projection_sha256".into(),
        Value::String(amendment_request_projection_sha256(entry)?),
    );
    projected.insert(
        "resolved_at_plan_revision".into(),
        get("resolved_at_plan_revision")?,
    );
    projected.insert(
        "reconciliation_outcome".into(),
        get("reconciliation_outcome")?,
    );
    projected.insert(
        "resolved_review_content_id".into(),
        get("resolved_review_content_id")?,
    );
    Ok(sha256_hex(&canonical_json_bytes(&Value::Object(
        projected,
    ))?))
}

/// `_witness_template(work_item_id, **fields)` (line 8164): every witness field `null`, the
/// schema version and the work item set, then `fields`. A `work_item_id` among `fields` is the
/// `TypeError` of a repeated keyword.
pub fn witness_template(
    work_item_id: &Value,
    fields: &Map<String, Value>,
) -> Result<Value, WorkflowError> {
    if fields.contains_key("work_item_id") {
        return Err(WorkflowError::builtin(
            "TypeError",
            "_witness_template() got multiple values for argument 'work_item_id'",
        ));
    }
    let mut witness = Map::new();
    for name in _AMENDMENT_WITNESS_FIELDS {
        witness.insert((*name).to_string(), Value::Null);
    }
    witness.insert(
        "schema_version".into(),
        Value::from(AMENDMENT_WITNESS_SCHEMA_VERSION),
    );
    witness.insert("work_item_id".into(), work_item_id.clone());
    for (k, v) in fields {
        witness.insert(k.clone(), v.clone());
    }
    Ok(Value::Object(witness))
}

/// `_none_witness(work_item_id)` (line 8172): the template with `amendment_seq` 0 and status
/// `NONE`.
pub fn none_witness(work_item_id: &Value) -> Value {
    let mut fields = Map::new();
    fields.insert("amendment_seq".into(), Value::from(0));
    fields.insert("status".into(), Value::from(AMENDMENT_WITNESS_NONE));
    witness_template(work_item_id, &fields).expect("no work_item_id among the fields")
}

/// A Python dict of decoded JSON values whose keys may be any hashable one (`dict(pairs)` can
/// build `{1: 2}` or `{None: 1}`): insertion order, `True` and `1` one key that keeps its first
/// object.
type PyDict = Vec<(Value, Value)>;

fn dict_set(dict: &mut PyDict, key: Value, value: Value) {
    let hashed = py_key(&key, Hashing::DictKey).ok();
    match dict
        .iter()
        .position(|(k, _)| py_key(k, Hashing::DictKey).ok() == hashed)
    {
        Some(i) => dict[i].1 = value,
        None => dict.push((key, value)),
    }
}

/// `dict(value)` of a decoded JSON value: a dict is copied, a sequence of pairs (a list of
/// two-element lists, strings or dicts) builds one.
fn dict_of(value: &Value) -> Result<PyDict, WorkflowError> {
    match value {
        Value::Object(m) => Ok(m
            .iter()
            .map(|(k, v)| (Value::String(k.clone()), v.clone()))
            .collect()),
        Value::String(s) if s.is_empty() => Ok(Vec::new()),
        Value::String(_) => Err(builtin(
            "ValueError",
            "dictionary update sequence element #0 has length 1; 2 is required",
        )),
        Value::Array(items) => {
            let mut out = PyDict::new();
            for (i, el) in items.iter().enumerate() {
                let pair: Vec<Value> = match el {
                    Value::Array(x) => x.clone(),
                    Value::String(t) => t.chars().map(|c| Value::String(c.to_string())).collect(),
                    Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
                    // CPython 3.14: `PySequence_Fast(item, "")`
                    _ => return Err(builtin("TypeError", "object is not iterable")),
                };
                if pair.len() != 2 {
                    return Err(builtin(
                        "ValueError",
                        format!(
                            "dictionary update sequence element #{i} has length {}; 2 is required",
                            pair.len()
                        ),
                    ));
                }
                py_key(&pair[0], Hashing::DictKey)?;
                dict_set(&mut out, pair[0].clone(), pair[1].clone());
            }
            Ok(out)
        }
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not iterable", py_type_name(other)),
        )),
    }
}

/// `_resolved_witness_from(base, *, entry, commit)` (line 8271): `base` advanced to `RESOLVED`,
/// binding `entry`'s resolution; the reservation and `previous` are dropped. `base` is a witness
/// object (every caller passes a validated one); any other value is what `dict(base)` makes of
/// it. A dict with a non-string key (`dict([[1, 2]])`) always meets the string keys of the
/// update, so the `json.dumps(sort_keys=True)` of the answer raises the `TypeError` of comparing
/// the keys: that is the error returned.
pub fn resolved_witness_from(
    base: &Value,
    entry: &Value,
    commit: &Value,
) -> Result<Value, WorkflowError> {
    let mut resolved = dict_of(base)?;
    let revision = py_get(entry, "resolved_at_plan_revision")?
        .cloned()
        .unwrap_or(Value::Null);
    let digest = amendment_resolution_projection_sha256(entry)?;
    for (k, v) in [
        ("status", Value::from(AMENDMENT_WITNESS_RESOLVED)),
        ("resolved_at_plan_revision", revision),
        ("resolved_commit", commit.clone()),
        ("resolution_projection_sha256", Value::String(digest)),
        ("resolution_reservation", Value::Null),
        ("previous", Value::Null),
    ] {
        dict_set(&mut resolved, Value::String(k.to_string()), v);
    }
    if resolved.iter().any(|(k, _)| !k.is_string()) {
        let keys = resolved.into_iter().map(|(k, _)| (k, ())).collect();
        return Err(match py_sort_by_key(keys) {
            Err(e) => e,
            Ok(_) => builtin("NotImplementedError", "a dict with mixed keys sorted"),
        });
    }
    Ok(Value::Object(
        resolved
            .into_iter()
            .map(|(k, v)| (k.as_str().expect("string keys").to_string(), v))
            .collect(),
    ))
}

/// What `_pinned_resolution` finds: the sequence number of the amendment the journal's pinned
/// post-state resolves, that resolved entry and its resolution digest.
pub type PinnedResolution = (usize, Value, String);

/// `_pinned_resolution(journal)` (line 9015): `None` when the journal's pinned pre-state has no
/// open amendment; `LifecycleStateUnreadableError` when the post-state does not resolve it. The
/// pinned states are base64 (`base64.b64decode`, non-strict) of state bytes.
pub fn pinned_resolution(journal: &Value) -> Result<Option<PinnedResolution>, WorkflowError> {
    let work_item_id = py_subscript(journal, "work_item_id")?;
    let pre_where = "journal pre-state";
    let pre = parse_state_bytes(
        &py_b64decode(py_subscript(journal, "pre_procedure_state_b64")?)?,
        pre_where,
    )?;
    let pre_view = item_view(Some(&pre), work_item_id, pre_where)?;
    let history = history(pre_view.as_ref());
    let open = match history.last() {
        None => false,
        Some(last) => py_get(last, "resolved_at_plan_revision")?
            .unwrap_or(&Value::Null)
            .is_null(),
    };
    if !open {
        return Ok(None);
    }
    let post_where = "journal post-state";
    let post = parse_state_bytes(
        &py_b64decode(py_subscript(journal, "expected_post_state_b64")?)?,
        post_where,
    )?;
    let post_view = item_view(Some(&post), work_item_id, post_where)?;
    let seq = history.len();
    let resolved = match entry(post_view.as_ref(), seq as i64) {
        Some(e)
            if !py_get(e, "resolved_at_plan_revision")?
                .unwrap_or(&Value::Null)
                .is_null() =>
        {
            e.clone()
        }
        _ => {
            return Err(unreadable(format!(
            "{}: the journal's expected post-state does not resolve amendment seq {seq} (INV-3)",
            crate::pyfmt::py_repr_value(work_item_id)
        )))
        }
    };
    let digest = amendment_resolution_projection_sha256(&resolved)?;
    Ok(Some((seq, resolved, digest)))
}

/// `index > recorded` of two `int`s, the `TypeError` of `<`-style operands otherwise.
fn int_gt(index: usize, recorded: &Value) -> Result<bool, WorkflowError> {
    match PyInt::from_value(recorded) {
        Some(r) => Ok(PyInt::from_u64(index as u64) > r),
        None => Err(WorkflowError::builtin(
            "TypeError",
            format!(
                "'>' not supported between instances of 'int' and '{}'",
                py_type_name(recorded)
            ),
        )),
    }
}

/// `_unrecorded_local_amendment(repo_root, work_item_id, witness)` (line 8917): a description of
/// an unresolved entry of this worktree's own working-tree state that the witness does not
/// record, or `None`. Reads the state file of `repo_root` (plain file read, no git).
pub fn unrecorded_local_amendment(
    repo_root: &str,
    work_item_id: &Value,
    witness: &Value,
) -> Result<Option<String>, WorkflowError> {
    let view = worktree_item_view(repo_root, work_item_id)?;
    let history = history(view.as_ref());
    let status = py_subscript(witness, "status")?;
    let recorded = if py_eq(status, &Value::from(AMENDMENT_WITNESS_NONE)) {
        Value::from(0)
    } else {
        py_subscript(witness, "amendment_seq")?.clone()
    };
    for (i, entry) in history.iter().enumerate() {
        let index = i + 1;
        if int_gt(index, &recorded)?
            && py_get(entry, "resolved_at_plan_revision")?
                .unwrap_or(&Value::Null)
                .is_null()
        {
            return Ok(Some(format!(
                "this worktree's own state holds unresolved amendment seq {index}, which the \
                 amendment witness ({} at seq {}) does not record -- it was requested by a \
                 pre-{LIFECYCLE_MIN_RELEASE} release and cannot be resolved under this one; \
                 discard it (restore this worktree's WORKFLOW_STATE.json to its pre-amendment \
                 committed state) and request the amendment again",
                py_str_value(py_subscript(witness, "status")?),
                py_str_value(py_subscript(witness, "amendment_seq")?),
            )));
        }
    }
    Ok(None)
}

/// `amendment_witness_clear_literal(work_item_id, witness_sha256)` (line 8469).
pub fn amendment_witness_clear_literal(work_item_id: &Value, witness_sha256: &Value) -> String {
    format!(
        "clear amendment witness {} {}",
        py_str_value(work_item_id),
        py_str_value(witness_sha256)
    )
}

/// `amendment_resolution_clear_literal(work_item_id, witness_sha256)` (line 8473).
pub fn amendment_resolution_clear_literal(work_item_id: &Value, witness_sha256: &Value) -> String {
    format!(
        "clear amendment resolution {} {}",
        py_str_value(work_item_id),
        py_str_value(witness_sha256)
    )
}

/// `_sha256_canonical(obj)` (line 11678): the SHA-256 of `json.dumps(obj, sort_keys=True,
/// separators=(",", ":"))`, which writes with the default `ensure_ascii=True` (so it is not
/// [`canonical_json_bytes`]); nesting over 127 levels is the writer's refusal (`DIV-NESTING`).
pub fn sha256_canonical(obj: &Value) -> Result<String, WorkflowError> {
    Ok(sha256_hex(dumps_compact_sorted(obj)?.as_bytes()))
}

/// `_witness_without_previous(witness)` (line 8267): the witness with its `previous` key replaced
/// by `None` and moved last (`{k: v ... if k != "previous"} | {"previous": None}`).
pub fn witness_without_previous(witness: &Value) -> Result<Value, WorkflowError> {
    let mut out = Map::new();
    for (key, value) in py_items(witness)? {
        if key != "previous" {
            out.insert(key.clone(), value.clone());
        }
    }
    out.insert("previous".to_owned(), Value::Null);
    Ok(Value::Object(out))
}

/// `_release_start_next_step(work_item_id, checkpoint_id, *, entry_may_be_unclaimed=False)`
/// (line 14866): the next step the amendment refusals name (`D-Amendment-Message`). It is the step
/// for a start that was never committed; `entry_may_be_unclaimed` adds the two refusals the raise
/// site cannot see (an `IN_PROGRESS` entry nothing claims, and a claim held by another
/// worktree). Both arguments are formatted with `str()`.
pub fn release_start_next_step(
    work_item_id: &Value,
    checkpoint_id: &Value,
    entry_may_be_unclaimed: bool,
) -> String {
    let (work_item_id, checkpoint_id) = (py_str_value(work_item_id), py_str_value(checkpoint_id));
    let mut step = format!(
        "If the checkpoint's own approved plan forbids completing it and its start was never \
         committed, stop its owner session and run the user-only /release-checkpoint-start \
         {work_item_id} {checkpoint_id} from the worktree that holds the claim"
    );
    if entry_may_be_unclaimed {
        step.push_str(&format!(
            ". The release refuses an IN_PROGRESS entry that nothing claims; \
             /milestone-implement {work_item_id} (step 1c) adopts such an entry only when \
             current_checkpoint_id names it, so with that pointer absent or naming another \
             checkpoint, adoption is not offered and the entry is not releasable until state and \
             claim agree. Run from the worktree that holds the work item's claim: if that claim \
             is for another checkpoint, the release of this one refuses with the claim's \
             checkpoint named; release that checkpoint instead"
        ));
    }
    step
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(history: Value) -> ItemView {
        ItemView {
            history: history.as_array().unwrap().clone(),
            amendment_base_commit: Value::Null,
            state_revision: Value::Null,
        }
    }

    #[test]
    fn history_and_entries() {
        let v = view(json!([{"a": 1}, {"resolved_at_plan_revision": 3}]));
        assert_eq!(history(None).len(), 0);
        assert_eq!(history(Some(&v)).len(), 2);
        assert!(entry(Some(&v), 0).is_none());
        assert!(entry(Some(&v), 3).is_none());
        assert!(entry(Some(&v), -1).is_none());
        assert_eq!(entry(Some(&v), 1), Some(&json!({"a": 1})));
        assert!(!shows_resolved(Some(&v), 1).unwrap());
        assert!(shows_resolved(Some(&v), 2).unwrap());
        assert!(!shows_resolved(None, 1).unwrap());
    }

    #[test]
    fn projections_ignore_the_resolution_keys() {
        let open = json!({"reason": "r", "requested_at": "t"});
        let resolved = json!({"reason": "r", "requested_at": "t", "resolved_at_plan_revision": 4,
            "reconciliation_outcome": "x", "resolved_review_content_id": "c"});
        assert_eq!(
            amendment_request_projection_sha256(&open).unwrap(),
            amendment_request_projection_sha256(&resolved).unwrap()
        );
        assert_eq!(
            amendment_request_projection_sha256(&json!(1))
                .unwrap_err()
                .frame_text(),
            "LifecycleStateUnreadableError: an amendment_history entry must be an object, got int"
        );
        assert_eq!(
            amendment_resolution_projection_sha256(&open)
                .unwrap_err()
                .message(),
            "the resolution projection is defined only for a resolved amendment_history entry"
        );
        assert_eq!(
            amendment_resolution_projection_sha256(&resolved)
                .unwrap()
                .len(),
            64
        );
    }

    #[test]
    fn witness_templates() {
        let w = none_witness(&json!("w"));
        let keys: Vec<&String> = w.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), _AMENDMENT_WITNESS_FIELDS.len());
        assert_eq!(w["status"], json!("NONE"));
        assert_eq!(w["amendment_seq"], json!(0));
        let mut extra = Map::new();
        extra.insert("zzz".into(), json!(1));
        let w = witness_template(&json!("w"), &extra).unwrap();
        assert_eq!(w.as_object().unwrap().keys().next_back().unwrap(), "zzz");
        let mut clash = Map::new();
        clash.insert("work_item_id".into(), json!("x"));
        assert_eq!(
            witness_template(&json!("w"), &clash)
                .unwrap_err()
                .frame_text(),
            "TypeError: _witness_template() got multiple values for argument 'work_item_id'"
        );
    }

    #[test]
    fn journal_tokens_unpack() {
        assert_eq!(
            journal_tokens(&json!({"owner_token": "a", "previous_owner_tokens": ["b", "c"]}))
                .unwrap(),
            vec![json!("a"), json!("b"), json!("c")]
        );
        assert_eq!(
            journal_tokens(&json!({"owner_token": "a"})).unwrap(),
            vec![json!("a")]
        );
        assert_eq!(
            journal_tokens(&json!({"owner_token": "a", "previous_owner_tokens": null}))
                .unwrap_err()
                .frame_text(),
            "TypeError: Value after * must be an iterable, not NoneType"
        );
    }
}

#[cfg(test)]
mod tests_3c4a {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_canonical_digest_escapes_non_ascii_unlike_the_json_bytes() {
        let v = json!({"b": "\u{e9}", "a": [1, null]});
        assert_eq!(
            sha256_canonical(&v).unwrap(),
            sha256_hex(b"{\"a\":[1,null],\"b\":\"\\u00e9\"}")
        );
        assert_ne!(
            sha256_canonical(&v).unwrap(),
            sha256_hex(&canonical_json_bytes(&v).unwrap())
        );
    }

    #[test]
    fn previous_moves_last_and_is_nulled() {
        let w = json!({"previous": {"x": 1}, "a": 1, "b": 2});
        let out = witness_without_previous(&w).unwrap();
        let keys: Vec<&str> = out
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["a", "b", "previous"]);
        assert_eq!(out["previous"], Value::Null);
        assert_eq!(
            witness_without_previous(&json!([]))
                .unwrap_err()
                .frame_text(),
            "AttributeError: 'list' object has no attribute 'items'"
        );
    }

    #[test]
    fn the_release_step_names_both_ids_and_the_unclaimed_case() {
        let (w, c) = (json!("wi"), json!(7));
        let plain = release_start_next_step(&w, &c, false);
        assert!(plain
            .ends_with("/release-checkpoint-start wi 7 from the worktree that holds the claim"));
        let long = release_start_next_step(&w, &c, true);
        assert!(long.starts_with(&plain));
        assert!(long.contains("/milestone-implement wi (step 1c) adopts"));
        assert!(long.ends_with("release that checkpoint instead"));
    }
}
