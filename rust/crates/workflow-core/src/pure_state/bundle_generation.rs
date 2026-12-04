//! The generation-record helpers (workflow-2.5.0 CP3, lines 15135, 15167 and 15432).

use serde_json::Value;

use super::raise;
use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_iter, PySet};
use crate::pyfmt::py_repr_value;

const EXTERNAL: &str = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW";
const LOCAL: &str = "AWAITING_LOCAL_IMPLEMENTATION_REVIEW";
const MANUAL: &str = "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW";

/// `bundle_generation_target_phase(stage, governing_workflow_version)`: the phase a generation
/// record re-enters; `"2.2"` items go to local review, everything else (a missing version
/// included) to external review. `InvalidBundleGenerationStageError` for any other `stage`.
pub fn bundle_generation_target_phase(
    stage: &Value,
    governing_workflow_version: &Value,
) -> Result<&'static str, WorkflowError> {
    if !matches!(stage.as_str(), Some("implementation" | "post-fix")) {
        return Err(raise(
            "InvalidBundleGenerationStageError",
            format!(
                "reviewed_implementation_head is written only at the \"implementation\"/\"post-fix\" \
                 bundle-generation stage, got {}",
                py_repr_value(stage)
            ),
        ));
    }
    Ok(if governing_workflow_version.as_str() == Some("2.2") {
        LOCAL
    } else {
        EXTERNAL
    })
}

/// `bundle_generation_recovered_role_legal_committed_phases(governing_workflow_version)`: the
/// three review phases for `"2.2"`, the external one alone otherwise (a `frozenset` in Python;
/// the members here are in a fixed order).
pub fn bundle_generation_recovered_role_legal_committed_phases(
    governing_workflow_version: &Value,
) -> &'static [&'static str] {
    if governing_workflow_version.as_str() == Some("2.2") {
        &[LOCAL, MANUAL, EXTERNAL]
    } else {
        &[EXTERNAL]
    }
}

/// `_bundle_generation_record_role(trailers)`: `"ordinary"` for exactly the two trailers
/// `Workflow-Bundle-Generation-Record` and `Workflow-Work-Item`, `"recovered"` for those two plus
/// `Workflow-Supersedes`, `None` for any other set. `set(trailers)` runs on the value as given:
/// a dict gives its keys, a list its (hashable) elements.
pub fn bundle_generation_record_role(
    trailers: &Value,
) -> Result<Option<&'static str>, WorkflowError> {
    let keys = PySet::of(&py_iter(trailers)?)?;
    let has = |name: &str| keys.items().iter().any(|v| v.as_str() == Some(name));
    let base = has("Workflow-Bundle-Generation-Record") && has("Workflow-Work-Item");
    Ok(match keys.len() {
        2 if base => Some("ordinary"),
        3 if base && has("Workflow-Supersedes") => Some("recovered"),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roles() {
        let r = |v: Value| bundle_generation_record_role(&v).unwrap();
        assert_eq!(
            r(json!({"Workflow-Bundle-Generation-Record": "x", "Workflow-Work-Item": "w"})),
            Some("ordinary")
        );
        assert_eq!(
            r(json!([
                "Workflow-Work-Item",
                "Workflow-Supersedes",
                "Workflow-Bundle-Generation-Record",
                "Workflow-Work-Item"
            ])),
            Some("recovered")
        );
        assert_eq!(r(json!({"Workflow-Work-Item": "w"})), None);
        assert_eq!(
            bundle_generation_record_role(&json!([[1]]))
                .unwrap_err()
                .message(),
            "cannot use 'list' as a set element (unhashable type: 'list')"
        );
    }

    #[test]
    fn target_phase() {
        assert_eq!(
            bundle_generation_target_phase(&json!("post-fix"), &json!("2.2")).unwrap(),
            LOCAL
        );
        assert_eq!(
            bundle_generation_target_phase(&json!("x"), &json!(null))
                .unwrap_err()
                .frame_text(),
            "InvalidBundleGenerationStageError: reviewed_implementation_head is written only at \
             the \"implementation\"/\"post-fix\" bundle-generation stage, got 'x'"
        );
    }
}
