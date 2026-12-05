//! The governing version of a new work item (slice 3c-4a): `validate_governing_version`,
//! `assert_default_admits_new_work_item` and `default_work_item`.
//!
//! The configuration is decoded JSON a hand edit may have broken: a wrong type raises the
//! exception CPython raises (D-011).

use serde_json::{Map, Value};

use super::raise;
use super::review_counts::initial_review_round_counts;
use super::validate_leaf::{in_frozenset, validate_work_item_kind};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint::{validate_work_item_id, validate_work_item_type};
use crate::pyfmt::ops::{py_contains, py_get, py_subscript};
use crate::pyfmt::py_repr_value;

/// `validate_governing_version(governing_workflow_version, config)` (line 10377): the version is
/// one of the configuration's `supported_versions` (`in` of any container; an absent key reads
/// as an empty list), else `UnsupportedGoverningVersionError`.
pub fn validate_governing_version(
    governing_workflow_version: &Value,
    config: &Value,
) -> Result<(), WorkflowError> {
    let empty = Value::Array(Vec::new());
    let supported = py_get(config, "supported_versions")?.unwrap_or(&empty);
    if !py_contains(supported, governing_workflow_version)? {
        return Err(raise(
            "UnsupportedGoverningVersionError",
            format!(
                "governing_workflow_version {} not in supported_versions {}",
                py_repr_value(governing_workflow_version),
                py_repr_value(supported)
            ),
        ));
    }
    Ok(())
}

/// `assert_default_admits_new_work_item(config)` (line 10410): the configuration's
/// `default_workflow_version`, once it is supported and not retired for new work
/// (`DefaultWorkflowVersionRetiredError`); the value is returned as it is.
pub fn assert_default_admits_new_work_item(config: &Value) -> Result<Value, WorkflowError> {
    let default_version = py_subscript(config, "default_workflow_version")?;
    validate_governing_version(default_version, config)?;
    if in_frozenset(default_version, c::NEW_WORK_RETIRED_VERSIONS)? {
        return Err(raise(
            "DefaultWorkflowVersionRetiredError",
            format!(
                "default_workflow_version is {}, and new work items no longer start on it. {}",
                py_repr_value(default_version),
                c::RETIRED_DEFAULT_NEXT_STEP
            ),
        ));
    }
    Ok(default_version.clone())
}

/// The keyword arguments of `default_work_item`.
#[derive(Debug, Clone, Copy)]
pub struct NewWorkItem<'a> {
    pub work_item_id: &'a Value,
    pub work_item_type: &'a Value,
    pub work_item_kind: &'a Value,
    pub plan_path: &'a Value,
    pub registry_path: &'a Value,
    pub governing_workflow_version: &'a Value,
    pub plan_revision: &'a Value,
    pub last_transition: &'a Value,
    pub mapping_path: &'a Value,
    pub base_commit: &'a Value,
}

/// `default_work_item(*, work_item_id, work_item_type, work_item_kind, plan_path, registry_path,
/// governing_workflow_version, plan_revision, last_transition, mapping_path=None,
/// base_commit=None)` (line 11072): D3's full per-item field list, defaulted for a freshly
/// created work item, in the order the state file keeps. The id, the type and the kind are
/// validated first, in that order.
pub fn default_work_item(w: &NewWorkItem) -> Result<Value, WorkflowError> {
    validate_work_item_id(w.work_item_id)?;
    validate_work_item_type(w.work_item_type)?;
    validate_work_item_kind(w.work_item_kind)?;
    let mut m = Map::new();
    let mut put = |key: &str, value: Value| m.insert(key.to_owned(), value);
    put("work_item_type", w.work_item_type.clone());
    put("work_item_kind", w.work_item_kind.clone());
    put("work_item_id", w.work_item_id.clone());
    put("parent_work_item_id", Value::Null);
    put("plan_path", w.plan_path.clone());
    put("registry_path", w.registry_path.clone());
    put("mapping_path", w.mapping_path.clone());
    put(
        "governing_workflow_version",
        w.governing_workflow_version.clone(),
    );
    put("phase", Value::from("PLANNING"));
    put("plan_revision", w.plan_revision.clone());
    put("implementation_revision", Value::Null);
    put("functional_review_round", Value::Null);
    put("base_commit", w.base_commit.clone());
    put("reviewed_implementation_head", Value::Null);
    put("current_checkpoint_id", Value::Null);
    put("last_completed_checkpoint_id", Value::Null);
    put("checkpoints", Value::Object(Map::new()));
    put("current_bundle_id", Value::Null);
    put("plan_approval", Value::Null);
    put("technical_approval", Value::Null);
    put("technical_review_block_pins", Value::Array(Vec::new()));
    put("plan_review_stages", Value::Null);
    put("functional_acceptance_status", Value::Null);
    put("blocking_decisions", Value::Array(Vec::new()));
    put(
        "review_round_counts",
        initial_review_round_counts(w.governing_workflow_version)?,
    );
    put("state_revision", Value::from(1));
    put("last_transition", w.last_transition.clone());
    Ok(Value::Object(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg<T>(r: Result<T, WorkflowError>) -> String {
        r.err().map(|e| e.frame_text()).unwrap_or_default()
    }

    #[test]
    fn the_default_must_be_supported_and_not_retired() {
        let ok = json!({"default_workflow_version": "2.2", "supported_versions": ["2.1", "2.2"]});
        assert_eq!(
            assert_default_admits_new_work_item(&ok).unwrap(),
            json!("2.2")
        );
        let retired =
            json!({"default_workflow_version": "2.1", "supported_versions": ["2.1", "2.2"]});
        assert!(msg(assert_default_admits_new_work_item(&retired))
            .starts_with("DefaultWorkflowVersionRetiredError: default_workflow_version is '2.1'"));
        let unsupported = json!({"default_workflow_version": "9", "supported_versions": "2.2"});
        assert_eq!(
            msg(assert_default_admits_new_work_item(&unsupported)),
            "UnsupportedGoverningVersionError: governing_workflow_version '9' not in \
             supported_versions '2.2'"
        );
    }

    #[test]
    fn the_new_item_keeps_the_state_files_key_order() {
        let n = Value::Null;
        let (id, ty, kind, ver) = (
            json!("wi"),
            json!("process"),
            json!("process"),
            json!("2.2"),
        );
        let item = default_work_item(&NewWorkItem {
            work_item_id: &id,
            work_item_type: &ty,
            work_item_kind: &kind,
            plan_path: &n,
            registry_path: &n,
            governing_workflow_version: &ver,
            plan_revision: &json!(1),
            last_transition: &json!("t"),
            mapping_path: &n,
            base_commit: &n,
        })
        .unwrap();
        let keys: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            &keys[..6],
            [
                "work_item_type",
                "work_item_kind",
                "work_item_id",
                "parent_work_item_id",
                "plan_path",
                "registry_path"
            ]
        );
        assert_eq!(keys.last(), Some(&"last_transition"));
        assert_eq!(keys.len(), 27);
    }

    #[test]
    fn membership_follows_the_container_type() {
        let v = |x: Value, cfg: Value| msg(validate_governing_version(&x, &cfg));
        assert_eq!(
            v(json!(1), json!({"supported_versions": 5})),
            "TypeError: argument of type 'int' is not a container or iterable"
        );
        assert_eq!(
            v(json!(1), json!({"supported_versions": "12"})),
            "TypeError: 'in <string>' requires string as left operand, not int"
        );
        assert_eq!(
            v(json!([]), json!({"supported_versions": {}})),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
        assert_eq!(v(json!(true), json!({"supported_versions": [1]})), "");
    }
}
