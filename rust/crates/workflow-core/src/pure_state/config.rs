//! `WORKFLOW_CONFIG.json`: the default and its validation (lines 10326 and 10334).

use serde_json::{json, Value};

use super::raise;
use crate::constants::{PRE_ACTIVATION_FAILSAFE_VERSION, SCHEMA_VERSION};
use crate::errors::WorkflowError;
use crate::pyfmt::ops::py_get;
use crate::pyfmt::{py_eq, py_repr_value};

/// `default_config()`.
pub fn default_config() -> Value {
    json!({
        "schema_version": SCHEMA_VERSION,
        "default_workflow_version": PRE_ACTIVATION_FAILSAFE_VERSION,
        "supported_versions": ["1", "2.1"],
    })
}

/// `validate_config(config)`: `CorruptJsonError` for an unknown schema version, a
/// `supported_versions` that is not a list of strings, or a default outside it.
pub fn validate_config(config: &Value) -> Result<(), WorkflowError> {
    let get = |key| py_get(config, key).map(|v| v.unwrap_or(&Value::Null).clone());
    let schema = get("schema_version")?;
    if !py_eq(&schema, &Value::from(SCHEMA_VERSION)) {
        return Err(raise(
            "CorruptJsonError",
            format!("unknown config schema_version: {}", py_repr_value(&schema)),
        ));
    }
    let supported = get("supported_versions")?;
    let strings = match &supported {
        Value::Array(a) if a.iter().all(Value::is_string) => a,
        _ => {
            return Err(raise(
                "CorruptJsonError",
                format!(
                    "supported_versions must be a list of strings: {}",
                    py_repr_value(&supported)
                ),
            ))
        }
    };
    let default_version = get("default_workflow_version")?;
    if !strings.iter().any(|s| py_eq(s, &default_version)) {
        return Err(raise(
            "CorruptJsonError",
            format!(
                "default_workflow_version {} not in supported_versions {}",
                py_repr_value(&default_version),
                py_repr_value(&supported)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_validates() {
        validate_config(&default_config()).unwrap();
    }

    #[test]
    fn refusals_carry_pythons_text() {
        let e = validate_config(&json!({"schema_version": 2})).unwrap_err();
        assert_eq!(
            e.frame_text(),
            "CorruptJsonError: unknown config schema_version: 2"
        );
        let e = validate_config(&json!({"schema_version": true, "supported_versions": ["1"],
            "default_workflow_version": "2.2"}))
        .unwrap_err();
        assert_eq!(
            e.message(),
            "default_workflow_version '2.2' not in supported_versions ['1']"
        );
        let e = validate_config(&json!([])).unwrap_err();
        assert_eq!(
            e.frame_text(),
            "AttributeError: 'list' object has no attribute 'get'"
        );
    }
}
