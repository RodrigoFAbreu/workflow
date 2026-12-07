//! `reconcile_checkpoints_after_amendment` (slice 3c-4a): `D-Plan-Amendment-4`'s reconciliation of
//! the live checkpoint map against an amended registry and plan text.
//!
//! The registries and the checkpoint map are decoded JSON a hand edit may have broken; every
//! wrong type raises the exception CPython raises, at the point CPython raises it (D-011).

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::anchors::{checkpoint_content_hash, checkpoints_or_empty};
use super::validate_leaf::get;
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_key, py_subscript, Hashing, PyDict, PyKey};
use crate::pyfmt::{py_eq, py_type_name};

/// `value.<name>` where `value` is not a dict: the `AttributeError` of a method call.
pub(super) fn no_attribute(value: &Value, name: &str) -> WorkflowError {
    WorkflowError::builtin(
        "AttributeError",
        format!("'{}' object has no attribute '{name}'", py_type_name(value)),
    )
}

/// `{entry["id"]: entry for entry in registry.get("checkpoints", [])}`.
fn rows_of(registry: &Value) -> Result<PyDict, WorkflowError> {
    let mut rows = PyDict::new();
    for entry in py_iter(&checkpoints_or_empty(registry)?)? {
        let id = py_subscript(&entry, "id")?.clone();
        rows.insert(&id, entry)?;
    }
    Ok(rows)
}

/// What `json.dumps` writes for a dict key that is not a `str`.
fn json_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        other => crate::pyfmt::py_str_value(other),
    }
}

/// `dict(entry, status="NEEDS_REVALIDATION")` of an entry that has a `status`.
fn revalidate(entry: &Value) -> Value {
    let mut copy = entry.clone();
    if let Value::Object(m) = &mut copy {
        m.insert("status".to_owned(), Value::from("NEEDS_REVALIDATION"));
    }
    copy
}

/// `reconcile_checkpoints_after_amendment(pre_registry, post_registry, pre_plan_text,
/// post_plan_text, checkpoints)` (line 5017): `{"checkpoints": <new map>, "outcome": {id:
/// "retained" | "needs_revalidation" | "needs_revalidation_dependency" | "dropped" | "new"},
/// "dropped": [id, ...]}`. A checkpoint is `retained` when its registry row and its anchor content
/// are unchanged; a `COMPLETE` one whose row or content changed becomes `NEEDS_REVALIDATION`; one
/// removed from the registry is dropped; and a single forward pass demotes any `COMPLETE`
/// checkpoint that depends on one that is no longer `COMPLETE`.
///
/// The outcome's keys are the registry ids: `json.dumps` turns a non-`str` one into its text
/// (`1` into `"1"`, `None` into `"null"`), as the returned object does.
pub fn reconcile_checkpoints_after_amendment(
    pre_registry: &Value,
    post_registry: &Value,
    pre_plan_text: &str,
    post_plan_text: &str,
    checkpoints: &Value,
) -> Result<Value, WorkflowError> {
    let pre_rows = rows_of(pre_registry)?;
    let post_rows = rows_of(post_registry)?;

    let mut new_checkpoints = checkpoints.clone();
    let mut outcome: PyDict<&'static str> = PyDict::new();

    for (checkpoint_id, post_row) in post_rows.items() {
        let Some(pre_row) = pre_rows.get(checkpoint_id)? else {
            outcome.insert(checkpoint_id, "new")?;
            continue;
        };
        let mut row_changed = false;
        for field in c::_RECONCILIATION_ROW_FIELDS {
            let (before, after) = (get(pre_row, field)?, get(post_row, field)?);
            row_changed |= !py_eq(before, after);
        }
        let pre_hash = checkpoint_content_hash(pre_plan_text, checkpoint_id, false)?;
        let post_hash = checkpoint_content_hash(post_plan_text, checkpoint_id, true)?;
        let content_changed = pre_hash.is_none() || pre_hash != post_hash;
        let live = match (&new_checkpoints, py_key(checkpoint_id, Hashing::DictKey)?) {
            (Value::Object(m), PyKey::Str(id)) => m.get(&id).cloned(),
            (Value::Object(_), _) => None,
            (other, _) => return Err(no_attribute(other, "get")),
        };
        if row_changed || content_changed {
            if let Some(entry) = live.as_ref().filter(|e| !e.is_null()) {
                if get(entry, "status")?.as_str() == Some("COMPLETE") {
                    if let (Value::Object(m), Value::String(id)) =
                        (&mut new_checkpoints, checkpoint_id)
                    {
                        m.insert(id.clone(), revalidate(entry));
                    }
                }
            }
            outcome.insert(checkpoint_id, "needs_revalidation")?;
        } else {
            outcome.insert(checkpoint_id, "retained")?;
        }
    }

    let mut dropped: Vec<Value> = Vec::new();
    for (checkpoint_id, _) in pre_rows.items() {
        if post_rows.get(checkpoint_id)?.is_none() {
            dropped.push(checkpoint_id.clone());
        }
    }
    for checkpoint_id in &dropped {
        match &mut new_checkpoints {
            Value::Object(m) => {
                if let Value::String(id) = checkpoint_id {
                    m.shift_remove(id);
                }
            }
            // `list.pop(key, None)` takes one argument; every other type has no `pop`
            Value::Array(_) => {
                return Err(WorkflowError::builtin(
                    "TypeError",
                    "pop expected at most 1 argument, got 2",
                ))
            }
            other => return Err(no_attribute(other, "pop")),
        }
        outcome.insert(checkpoint_id, "dropped")?;
    }

    let mut complete_ids: HashSet<String> = HashSet::new();
    for (id, entry) in py_items(&new_checkpoints)? {
        if get(entry, "status")?.as_str() == Some("COMPLETE") {
            complete_ids.insert(id.clone());
        }
    }
    for row in py_iter(&checkpoints_or_empty(post_registry)?)? {
        let checkpoint_id = py_subscript(&row, "id")?;
        let PyKey::Str(id) = py_key(checkpoint_id, Hashing::SetElement)? else {
            continue;
        };
        if !complete_ids.contains(&id) {
            continue;
        }
        let no_deps = Value::Array(Vec::new());
        let mut any_missing = false;
        for dep in py_iter(py_get(&row, "depends_on")?.unwrap_or(&no_deps))? {
            let key = py_key(&dep, Hashing::SetElement)?;
            if !matches!(&key, PyKey::Str(d) if complete_ids.contains(d)) {
                any_missing = true;
                break;
            }
        }
        if any_missing {
            if let Value::Object(m) = &mut new_checkpoints {
                let demoted = revalidate(&m[&id]);
                m.insert(id.clone(), demoted);
            }
            complete_ids.remove(&id);
            outcome.insert(checkpoint_id, "needs_revalidation_dependency")?;
        }
    }

    let mut outcome_map = Map::new();
    for (id, token) in outcome.items() {
        outcome_map.insert(json_key(id), Value::from(*token));
    }
    let mut result = Map::new();
    result.insert("checkpoints".to_owned(), new_checkpoints);
    result.insert("outcome".to_owned(), Value::Object(outcome_map));
    result.insert("dropped".to_owned(), Value::Array(dropped));
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(
        pre: Value,
        post: Value,
        pre_t: &str,
        post_t: &str,
        cps: Value,
    ) -> Result<Value, String> {
        reconcile_checkpoints_after_amendment(&pre, &post, pre_t, post_t, &cps)
            .map_err(|e| e.frame_text())
    }

    fn done(ids: &[&str]) -> Value {
        let mut m = Map::new();
        for id in ids {
            m.insert((*id).to_owned(), json!({"status": "COMPLETE", "n": 1}));
        }
        Value::Object(m)
    }

    #[test]
    fn unchanged_rows_are_retained_and_dependents_of_a_changed_one_are_demoted() {
        let text = "<!-- CP1 -->a<!-- /CP1 --><!-- CP2 -->b<!-- /CP2 -->";
        let changed = "<!-- CP1 -->A<!-- /CP1 --><!-- CP2 -->b<!-- /CP2 -->";
        let reg = json!({"checkpoints": [{"id": "CP1"}, {"id": "CP2", "depends_on": ["CP1"]}]});
        let out = run(reg.clone(), reg.clone(), text, text, done(&["CP1", "CP2"])).unwrap();
        assert_eq!(
            out["outcome"],
            json!({"CP1": "retained", "CP2": "retained"})
        );
        let out = run(reg.clone(), reg, text, changed, done(&["CP1", "CP2"])).unwrap();
        assert_eq!(
            out["outcome"],
            json!({"CP1": "needs_revalidation", "CP2": "needs_revalidation_dependency"})
        );
        assert_eq!(
            out["checkpoints"]["CP2"],
            json!({"status": "NEEDS_REVALIDATION", "n": 1})
        );
        assert_eq!(out["dropped"], json!([]));
    }

    #[test]
    fn new_and_dropped_ids() {
        let pre = json!({"checkpoints": [{"id": "CP1"}, {"id": "CP9"}]});
        let post = json!({"checkpoints": [{"id": "CP1"}, {"id": "CP2"}]});
        let t = "<!-- CP1 -->a<!-- /CP1 --><!-- CP2 -->b<!-- /CP2 -->";
        let out = run(pre, post, t, t, done(&["CP1", "CP9"])).unwrap();
        assert_eq!(
            out["outcome"],
            json!({"CP1": "retained", "CP2": "new", "CP9": "dropped"})
        );
        assert_eq!(out["dropped"], json!(["CP9"]));
        assert_eq!(out["checkpoints"], done(&["CP1"]));
    }

    #[test]
    fn dropping_keeps_the_order_of_the_other_entries() {
        let pre = json!({"checkpoints": [{"id": "CP9"}]});
        let post = json!({"checkpoints": []});
        let out = run(
            pre,
            post,
            "",
            "",
            json!({"CP9": {"status": "X"}, "a": {}, "b": {}, "c": {}}),
        )
        .unwrap();
        let keys: Vec<&str> = out["checkpoints"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["a", "b", "c"]);
    }

    #[test]
    fn a_non_dict_map_fails_where_python_does() {
        let reg = json!({"checkpoints": [{"id": "CP1"}]});
        let t = "<!-- CP1 -->a<!-- /CP1 -->";
        assert_eq!(
            run(reg.clone(), reg, t, t, json!([])),
            Err("AttributeError: 'list' object has no attribute 'get'".to_owned())
        );
    }
}
