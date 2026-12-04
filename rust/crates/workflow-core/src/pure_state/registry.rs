//! The registry JSON's checkpoint order and its coverage by the requirement mapping
//! (`validate_registry_topological_order`, line 10430; `validate_registry_mapping_coverage`,
//! line 10446).

use serde_json::Value;

use super::raise;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_sorted, py_subscript, PySet};
use crate::pyfmt::py_repr_value;

/// `repr(list)` of decoded values.
fn repr_list(values: &[Value]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(py_repr_value)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// D-Selection point 3: the registry's `checkpoints` array is a valid topological order of its
/// `depends_on` column. `NonTopologicalRegistryOrderError` names the first dependency that does
/// not appear earlier.
pub fn validate_registry_topological_order(registry: &Value) -> Result<(), WorkflowError> {
    let mut seen = PySet::new();
    for entry in py_iter(py_subscript(registry, "checkpoints")?)? {
        let checkpoint_id = py_subscript(&entry, "id")?.clone();
        let deps = match py_get(&entry, "depends_on")? {
            Some(v) => v.clone(),
            None => Value::Array(Vec::new()),
        };
        for dependency in py_iter(&deps)? {
            if !seen.contains(&dependency)? {
                return Err(raise(
                    "NonTopologicalRegistryOrderError",
                    format!(
                        "checkpoint {} depends on {}, which does not appear earlier in the \
                         registry's checkpoints array",
                        py_repr_value(&checkpoint_id),
                        py_repr_value(&dependency)
                    ),
                ));
            }
        }
        seen.add(&checkpoint_id)?;
    }
    Ok(())
}

/// D3's validator-reject rule: every requirement names only checkpoints of the registry
/// (`UnmappedRequirementError`), and every checkpoint is owned by at least one requirement
/// (`UnownedCheckpointError`, naming the unowned ones sorted).
pub fn validate_registry_mapping_coverage(
    registry: &Value,
    mapping: &Value,
) -> Result<(), WorkflowError> {
    let mut checkpoint_ids = PySet::new();
    for entry in py_iter(py_subscript(registry, "checkpoints")?)? {
        checkpoint_ids.add(py_subscript(&entry, "id")?)?;
    }
    let mut owned = PySet::new();
    let empty = Value::Object(serde_json::Map::new());
    let requirements = py_get(mapping, "requirements")?.unwrap_or(&empty);
    for (requirement_id, requirement) in py_items(requirements)? {
        let ids = match py_get(requirement, "checkpoint_ids")? {
            Some(v) => v.clone(),
            None => Value::Array(Vec::new()),
        };
        for checkpoint_id in py_iter(&ids)? {
            if !checkpoint_ids.contains(&checkpoint_id)? {
                return Err(raise(
                    "UnmappedRequirementError",
                    format!(
                        "{requirement_id} names checkpoint {}, absent from the registry",
                        py_repr_value(&checkpoint_id)
                    ),
                ));
            }
            owned.add(&checkpoint_id)?;
        }
    }
    let mut unowned = Vec::new();
    for id in checkpoint_ids.items() {
        if !owned.contains(id)? {
            unowned.push(id.clone());
        }
    }
    if !unowned.is_empty() {
        return Err(raise(
            "UnownedCheckpointError",
            format!(
                "checkpoints owned by no requirement: {}",
                repr_list(&py_sorted(&unowned)?)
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
    fn order_and_coverage() {
        let reg = json!({"checkpoints": [{"id": "a"}, {"id": "b", "depends_on": ["a"]}]});
        validate_registry_topological_order(&reg).unwrap();
        let bad = json!({"checkpoints": [{"id": "b", "depends_on": ["a"]}, {"id": "a"}]});
        assert_eq!(
            validate_registry_topological_order(&bad)
                .unwrap_err()
                .message(),
            "checkpoint 'b' depends on 'a', which does not appear earlier in the registry's \
             checkpoints array"
        );
        let map = json!({"requirements": {"R1": {"checkpoint_ids": ["a"]}}});
        assert_eq!(
            validate_registry_mapping_coverage(&reg, &map)
                .unwrap_err()
                .message(),
            "checkpoints owned by no requirement: ['b']"
        );
    }
}
