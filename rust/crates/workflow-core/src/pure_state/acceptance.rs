//! The acceptance satisfaction record of slice 3c-4b: `build_acceptance_satisfaction` and
//! `acceptance_satisfied_by_trailer`.
//!
//! `build_acceptance_satisfaction` reads `gate_policy.ACCEPTANCE_TRUST` (a [`GatePolicySeam`]
//! method, D-015) and `workflow_protocol.WORKFLOW_RELEASE`, which changes with every Workflow
//! release and is the caller's argument here.

use serde_json::{Map, Value};

use super::gate_policy_seam::GatePolicySeam;
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::{py_repr_value, py_type_name};

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// The text of a dict key that is not a `str`, as `json.dumps` coerces it (`DIV-NONSTR-KEYS`).
fn key_text(key: &Value) -> Result<String, WorkflowError> {
    Ok(match py_key(key, Hashing::DictKey)? {
        PyKey::Str(s) => s,
        _ => match key {
            Value::Null => "null".to_string(),
            Value::Bool(b) => b.to_string(),
            other => other.to_string(),
        },
    })
}

/// `dict(x)` of a decoded JSON value: a dict is copied, any other iterable must yield pairs.
pub fn py_dict_of(x: &Value) -> Result<Map<String, Value>, WorkflowError> {
    match x {
        Value::Object(o) => Ok(o.clone()),
        Value::Array(_) | Value::String(_) => {
            let mut out = Map::new();
            for (i, element) in py_iter(x)?.into_iter().enumerate() {
                if !matches!(
                    element,
                    Value::Array(_) | Value::String(_) | Value::Object(_)
                ) {
                    return Err(builtin(
                        "TypeError",
                        format!(
                            "cannot convert dictionary update sequence element #{i} to a sequence"
                        ),
                    ));
                }
                let pair = py_iter(&element)?;
                if pair.len() != 2 {
                    return Err(builtin(
                        "ValueError",
                        format!(
                            "dictionary update sequence element #{i} has length {}; 2 is required",
                            pair.len()
                        ),
                    ));
                }
                out.insert(key_text(&pair[0])?, pair[1].clone());
            }
            Ok(out)
        }
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not iterable", py_type_name(other)),
        )),
    }
}

/// `build_acceptance_satisfaction(evaluation, *, now)` (line 21678). `workflow_release` is
/// `workflow_protocol.WORKFLOW_RELEASE`.
pub fn build_acceptance_satisfaction(
    seam: &dyn GatePolicySeam,
    evaluation: &Value,
    now: &Value,
    workflow_release: &str,
) -> Result<Value, WorkflowError> {
    let digests = py_subscript(evaluation, "digests")?;
    let mut out = Map::new();
    out.insert(
        "policy_digest".into(),
        py_subscript(evaluation, "policy_digest")?.clone(),
    );
    out.insert(
        "policy_source".into(),
        py_subscript(evaluation, "source")?.clone(),
    );
    out.insert("file_digest".into(), py_subscript(digests, "file")?.clone());
    out.insert(
        "adopted_digest".into(),
        py_subscript(digests, "adopted")?.clone(),
    );
    out.insert(
        "floor_digest".into(),
        py_subscript(digests, "floor")?.clone(),
    );
    let mut requirements = Vec::new();
    for r in py_iter(py_subscript(evaluation, "requirements")?)? {
        requirements.push(Value::Object(py_dict_of(&r)?));
    }
    out.insert("requirements".into(), Value::Array(requirements));
    out.insert(
        "inputs".into(),
        py_subscript(evaluation, "evidence")?.clone(),
    );
    out.insert(
        "trust".into(),
        Value::Object(py_dict_of(&seam.acceptance_trust()?)?),
    );
    out.insert("evaluated_at".into(), now.clone());
    out.insert(
        "workflow_release".into(),
        Value::String(workflow_release.to_string()),
    );
    Ok(Value::Object(out))
}

/// `acceptance_satisfied_by_trailer(record)` (line 21696): `policy:` plus `str(record
/// ["policy_digest"][:12])`. A list is sliced too, and printed.
pub fn acceptance_satisfied_by_trailer(record: &Value) -> Result<String, WorkflowError> {
    let digest = py_subscript(record, "policy_digest")?;
    let head = match digest {
        Value::String(s) => s.chars().take(12).collect::<String>(),
        Value::Array(a) => py_repr_value(&Value::Array(a.iter().take(12).cloned().collect())),
        Value::Object(_) => return Err(builtin("TypeError", "unhashable type: 'slice'")),
        other => {
            return Err(builtin(
                "TypeError",
                format!("'{}' object is not subscriptable", py_type_name(other)),
            ))
        }
    };
    Ok(format!("{}{}", c::POLICY_CONFIRMATION_PREFIX, head))
}
