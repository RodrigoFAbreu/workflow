//! `select_next_checkpoint` (D-Selection, rules 1, 2 and 4): the checkpoint to run next.

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::{py_repr_value, py_str_value};

use std::collections::HashSet;

/// The ids of the complete checkpoints (a `set` of the checkpoint keys, which are strings).
struct Complete(HashSet<PyKey>);

impl Complete {
    fn has(&self, id: &Value) -> Result<bool, WorkflowError> {
        Ok(self.0.contains(&py_key(id, Hashing::SetElement)?))
    }
}

/// `select_next_checkpoint(work_item, registry)` (line 5120): `Some(current_checkpoint_id)` when
/// it is set and `IN_PROGRESS` (rule 1); otherwise the first registry checkpoint, in registry
/// order, that is not `COMPLETE` and whose `depends_on` are all `COMPLETE` (rule 2); `None` when
/// every registry checkpoint is `COMPLETE`; `NoCheckpointReadyError` (rule 4) when some remain
/// but none is selectable. The values are decoded JSON: a wrong type raises the
/// `AttributeError`, `TypeError` or `KeyError` CPython raises.
pub fn select_next_checkpoint(
    work_item: &Value,
    registry: &Value,
) -> Result<Option<Value>, WorkflowError> {
    let empty = Value::Object(Default::default());
    let checkpoints = py_get(work_item, "checkpoints")?.unwrap_or(&empty);
    let current_id = py_get(work_item, "current_checkpoint_id")?.unwrap_or(&Value::Null);
    if !current_id.is_null() {
        // `checkpoints.get(current_id, {}).get("status") == "IN_PROGRESS"`: the attribute is
        // looked up before the key is hashed
        py_get(checkpoints, "")?;
        let key = py_key(current_id, Hashing::DictKey)?;
        let found = match (checkpoints, key) {
            (Value::Object(o), PyKey::Str(s)) => o.get(&s),
            _ => None,
        };
        let entry = found.unwrap_or(&empty);
        if py_get(entry, "status")?.and_then(Value::as_str) == Some("IN_PROGRESS") {
            return Ok(Some(current_id.clone()));
        }
    }

    let mut complete = Complete(HashSet::new());
    for (cid, entry) in py_items(checkpoints)? {
        if py_get(entry, "status")?.and_then(Value::as_str) == Some("COMPLETE") {
            complete
                .0
                .insert(py_key(&Value::String(cid.clone()), Hashing::SetElement)?);
        }
    }
    let entries = py_iter(py_subscript(registry, "checkpoints")?)?;
    let no_deps = Value::Array(Vec::new());
    for entry in &entries {
        let checkpoint_id = py_subscript(entry, "id")?;
        if complete.has(checkpoint_id)? {
            continue;
        }
        let depends_on = py_iter(py_get(entry, "depends_on")?.unwrap_or(&no_deps))?;
        let mut all_complete = true;
        for dep in &depends_on {
            if !complete.has(dep)? {
                all_complete = false;
                break;
            }
        }
        if all_complete {
            return Ok(Some(checkpoint_id.clone()));
        }
    }

    let mut blocked: Option<&Value> = None;
    for entry in &entries {
        if !complete.has(py_subscript(entry, "id")?)? {
            blocked = Some(entry);
            break;
        }
    }
    let Some(blocked) = blocked else {
        return Ok(None);
    };
    let mut unmet = Vec::new();
    for dep in py_iter(py_get(blocked, "depends_on")?.unwrap_or(&no_deps))? {
        if !complete.has(&dep)? {
            unmet.push(dep);
        }
    }
    let id = py_subscript(blocked, "id")?;
    Err(WorkflowError::no_checkpoint_ready(
        format!(
            "no checkpoint is currently selectable: {} is the first incomplete entry in \
             registry order, blocked on incomplete dependencies {}",
            py_repr_value(id),
            py_repr_value(&Value::Array(unmet))
        ),
        py_str_value(id),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn select(wi: Value, reg: Value) -> Result<Option<Value>, String> {
        select_next_checkpoint(&wi, &reg).map_err(|e| e.frame_text())
    }

    #[test]
    fn rules() {
        let reg = json!({"checkpoints": [{"id": "a"}, {"id": "b", "depends_on": ["a"]}]});
        assert_eq!(select(json!({}), reg.clone()), Ok(Some(json!("a"))));
        assert_eq!(
            select(
                json!({"checkpoints": {"a": {"status": "COMPLETE"}}}),
                reg.clone()
            ),
            Ok(Some(json!("b")))
        );
        assert_eq!(
            select(
                json!({"current_checkpoint_id": "b", "checkpoints": {"b": {"status": "IN_PROGRESS"}}}),
                reg.clone()
            ),
            Ok(Some(json!("b")))
        );
        assert_eq!(
            select(
                json!({"checkpoints": {"a": {"status": "COMPLETE"}, "b": {"status": "COMPLETE"}}}),
                reg.clone()
            ),
            Ok(None)
        );
        let stuck = json!({"checkpoints": [{"id": "x", "depends_on": ["y", "z"]}]});
        assert_eq!(
            select(json!({}), stuck),
            Err(
                "NoCheckpointReadyError: no checkpoint is currently selectable: 'x' is the first \
                 incomplete entry in registry order, blocked on incomplete dependencies ['y', 'z']"
                    .to_string()
            )
        );
    }

    #[test]
    fn wrong_types() {
        assert_eq!(
            select(json!([]), json!({})),
            Err("AttributeError: 'list' object has no attribute 'get'".to_string())
        );
        assert_eq!(
            select(json!({"checkpoints": [1]}), json!({"checkpoints": []})),
            Err("AttributeError: 'list' object has no attribute 'items'".to_string())
        );
        assert_eq!(
            select(json!({}), json!({})),
            Err("KeyError: 'checkpoints'".to_string())
        );
    }
}
