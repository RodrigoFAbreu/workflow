//! The config transforms and the registry and mapping generators of `workflow_state.py`
//! (slice 5j): `build_activated_config` (line 10250), `build_rolled_back_config` (10287),
//! `render_registry_markdown` (10464), `generate_registry` (10479) and `generate_mapping`
//! (10494).
//!
//! The arguments are decoded JSON values an agent may have mistyped (D-011), so each failure is
//! the exception CPython raises first, with its text: an unhashable `target_version` is a
//! `TypeError` of the dict lookup, a non-dict `config` an `AttributeError` of `.get`, a
//! `supported_versions` that is not iterable a `TypeError` of `list()`.

use serde_json::{json, Map, Value};

use super::raise;
use super::registry::{validate_registry_mapping_coverage, validate_registry_topological_order};
use crate::constants::{ACTIVATION_ROLLBACK_PREDECESSOR, SCHEMA_VERSION};
use crate::errors::WorkflowError;
use crate::fingerprint::validate_work_item_id;
use crate::pyfmt::ops::{py_get, py_in, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::{py_eq, py_repr_list, py_repr_value, py_str_value, py_type_name};

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `ACTIVATION_ROLLBACK_PREDECESSOR` as a decoded dict (`"2.1"` to `"1"`, `"2.2"` to `"2.1"`).
fn predecessors() -> Map<String, Value> {
    match ACTIVATION_ROLLBACK_PREDECESSOR.to_value() {
        Value::Object(map) => map,
        _ => unreachable!("ACTIVATION_ROLLBACK_PREDECESSOR is a dict literal"),
    }
}

/// `repr(sorted(ACTIVATION_ROLLBACK_PREDECESSOR))`, the tail of both unsupported-version messages.
fn expected_versions() -> String {
    let mut keys: Vec<String> = predecessors().keys().cloned().collect();
    keys.sort();
    py_repr_list(&keys)
}

fn unsupported(function: &str, target_version: &Value) -> WorkflowError {
    builtin(
        "ValueError",
        format!(
            "{function}: unsupported target_version {}, expected one of {}",
            py_repr_value(target_version),
            expected_versions()
        ),
    )
}

/// `{**config, key: value, ...}` for a `config` that is a dict (`.get` has already proved it):
/// a key that is already there keeps its position and takes the new value.
fn spread(config: &Value, updates: Vec<(&str, Value)>) -> Value {
    let mut map = match config {
        Value::Object(map) => map.clone(),
        _ => unreachable!("config.get succeeded, so config is a dict"),
    };
    for (key, value) in updates {
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

/// `build_activated_config(config, target_version)`: `default_workflow_version` set to
/// `target_version`, which is appended to `supported_versions` when absent; every other field
/// untouched. `AlreadyActivatedError` when the config is already at `target_version`.
pub fn build_activated_config(
    config: &Value,
    target_version: &Value,
) -> Result<Value, WorkflowError> {
    if !py_in(target_version, &Value::Object(predecessors()))? {
        return Err(unsupported("build_activated_config", target_version));
    }
    let current = py_get(config, "default_workflow_version")?;
    if current.is_some_and(|v| py_eq(v, target_version)) {
        return Err(raise(
            "AlreadyActivatedError",
            format!(
                "config.default_workflow_version is already {} -- WF-Activate is a one-time \
                 boundary, not an idempotent call",
                py_repr_value(target_version)
            ),
        ));
    }
    let listed = match py_get(config, "supported_versions")? {
        Some(v) => v.clone(),
        None => Value::Array(Vec::new()),
    };
    let mut supported_versions = py_iter(&listed)?;
    if !supported_versions.iter().any(|v| py_eq(v, target_version)) {
        supported_versions.push(target_version.clone());
    }
    Ok(spread(
        config,
        vec![
            ("default_workflow_version", target_version.clone()),
            ("supported_versions", Value::Array(supported_versions)),
        ],
    ))
}

/// `build_rolled_back_config(config, target_version)`: `default_workflow_version` rolled back from
/// `target_version` to its predecessor; `supported_versions` is left alone. `NotActivatedError`
/// when the config is not at `target_version`.
pub fn build_rolled_back_config(
    config: &Value,
    target_version: &Value,
) -> Result<Value, WorkflowError> {
    let current = py_get(config, "default_workflow_version")?.unwrap_or(&Value::Null);
    if !py_eq(current, target_version) {
        return Err(raise(
            "NotActivatedError",
            format!(
                "config.default_workflow_version is {}, not {} -- nothing to roll back",
                py_repr_value(current),
                py_repr_value(target_version)
            ),
        ));
    }
    let predecessor = match py_key(target_version, Hashing::DictKey)? {
        PyKey::Str(version) => predecessors().get(&version).cloned(),
        _ => None,
    };
    let Some(predecessor) = predecessor else {
        return Err(unsupported("build_rolled_back_config", target_version));
    };
    Ok(spread(
        config,
        vec![("default_workflow_version", predecessor)],
    ))
}

/// `", ".join(value)`: the elements of a list must be `str`, a dict joins its keys, a `str` its
/// characters; any other value is not an iterable.
fn join_with_comma(value: &Value) -> Result<String, WorkflowError> {
    let items = match value {
        Value::Array(_) | Value::Object(_) | Value::String(_) => py_iter(value)?,
        _ => return Err(builtin("TypeError", "can only join an iterable")),
    };
    let mut parts = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::String(s) => parts.push(s.as_str()),
            other => {
                return Err(builtin(
                    "TypeError",
                    format!(
                        "sequence item {index}: expected str instance, {} found",
                        py_type_name(other)
                    ),
                ))
            }
        }
    }
    Ok(parts.join(", "))
}

/// `render_registry_markdown(registry)`: the generated, human-readable view of the registry JSON,
/// one row per checkpoint, `-` for an empty `depends_on`.
pub fn render_registry_markdown(registry: &Value) -> Result<String, WorkflowError> {
    let mut out = String::from(
        "| id | name | depends_on | complexity | session_target |\n| --- | --- | --- | --- | --- |",
    );
    let no_deps = Value::Array(Vec::new());
    for entry in py_iter(py_subscript(registry, "checkpoints")?)? {
        let joined = join_with_comma(py_get(&entry, "depends_on")?.unwrap_or(&no_deps))?;
        let deps = if joined.is_empty() { "-" } else { &joined };
        let id = py_str_value(py_subscript(&entry, "id")?);
        let name = py_str_value(py_subscript(&entry, "name")?);
        let complexity = py_str_value(py_subscript(&entry, "complexity")?);
        let session_target = py_str_value(py_subscript(&entry, "session_target")?);
        out.push_str(&format!(
            "\n| {id} | {name} | {deps} | {complexity} | {session_target} |"
        ));
    }
    out.push('\n');
    Ok(out)
}

/// `generate_registry(work_item_id, plan_revision, checkpoints)`: the registry structure, after
/// D-Selection point 3 (topological order) has been checked.
pub fn generate_registry(
    work_item_id: &Value,
    plan_revision: &Value,
    checkpoints: &Value,
) -> Result<Value, WorkflowError> {
    validate_work_item_id(work_item_id)?;
    let registry = json!({
        "schema_version": SCHEMA_VERSION,
        "work_item_id": work_item_id,
        "plan_revision": plan_revision,
        "checkpoints": checkpoints,
    });
    validate_registry_topological_order(&registry)?;
    Ok(registry)
}

/// `generate_mapping(work_item_id, requirements, registry=registry)`: the requirements mapping,
/// after the registry x mapping coverage has been checked in both directions.
pub fn generate_mapping(
    work_item_id: &Value,
    requirements: &Value,
    registry: &Value,
) -> Result<Value, WorkflowError> {
    validate_work_item_id(work_item_id)?;
    let mapping = json!({
        "schema_version": SCHEMA_VERSION,
        "work_item_id": work_item_id,
        "requirements": requirements,
    });
    validate_registry_mapping_coverage(registry, &mapping)?;
    Ok(mapping)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(r: Result<Value, WorkflowError>) -> String {
        match r {
            Ok(v) => v.to_string(),
            Err(e) => e.frame_text(),
        }
    }

    #[test]
    fn activation_appends_the_version_and_keeps_the_key_order() {
        let config = json!({"supported_versions": ["1"], "default_workflow_version": "1", "x": 1});
        let out = build_activated_config(&config, &json!("2.1")).unwrap();
        assert_eq!(
            out.to_string(),
            r#"{"supported_versions":["1","2.1"],"default_workflow_version":"2.1","x":1}"#
        );
        let bare = build_activated_config(&json!({}), &json!("2.2")).unwrap();
        assert_eq!(
            bare.to_string(),
            r#"{"default_workflow_version":"2.2","supported_versions":["2.2"]}"#
        );
    }

    #[test]
    fn activation_refusals_carry_pythons_text() {
        let at = |c: Value, t: Value| text(build_activated_config(&c, &t));
        assert_eq!(
            at(json!({}), json!("3")),
            "ValueError: build_activated_config: unsupported target_version '3', expected one \
             of ['2.1', '2.2']"
        );
        assert_eq!(
            at(json!({}), json!([])),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
        assert_eq!(
            at(json!([]), json!("2.1")),
            "AttributeError: 'list' object has no attribute 'get'"
        );
        assert_eq!(
            at(json!({"default_workflow_version": "2.1"}), json!("2.1")),
            "AlreadyActivatedError: config.default_workflow_version is already '2.1' -- \
             WF-Activate is a one-time boundary, not an idempotent call"
        );
        assert_eq!(
            at(json!({"supported_versions": 5}), json!("2.1")),
            "TypeError: 'int' object is not iterable"
        );
        assert_eq!(
            at(json!({"supported_versions": "ab"}), json!("2.1")),
            r#"{"supported_versions":["a","b","2.1"],"default_workflow_version":"2.1"}"#
        );
    }

    #[test]
    fn rollback_goes_to_the_predecessor_and_refuses_otherwise() {
        let at = |c: Value, t: Value| text(build_rolled_back_config(&c, &t));
        assert_eq!(
            at(
                json!({"default_workflow_version": "2.2", "a": 0}),
                json!("2.2")
            ),
            r#"{"default_workflow_version":"2.1","a":0}"#
        );
        assert_eq!(
            at(json!({"default_workflow_version": "2.1"}), json!("2.2")),
            "NotActivatedError: config.default_workflow_version is '2.1', not '2.2' -- nothing \
             to roll back"
        );
        assert_eq!(
            at(json!({}), json!(null)),
            "ValueError: build_rolled_back_config: unsupported target_version None, expected \
             one of ['2.1', '2.2']"
        );
        assert_eq!(
            at(json!({"default_workflow_version": []}), json!([])),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    #[test]
    fn markdown_rows_and_their_type_errors() {
        let registry = json!({"checkpoints": [
            {"id": "A", "name": "a", "complexity": "S", "session_target": 1},
            {"id": "B", "name": "b", "depends_on": ["A", "C"], "complexity": 2, "session_target": null},
        ]});
        assert_eq!(
            render_registry_markdown(&registry).unwrap(),
            "| id | name | depends_on | complexity | session_target |\n| --- | --- | --- | --- | \
             --- |\n| A | a | - | S | 1 |\n| B | b | A, C | 2 | None |\n"
        );
        let err = |r: Value| render_registry_markdown(&r).unwrap_err().frame_text();
        let row = |deps: Value| {
            json!({"checkpoints": [{"id": 1, "name": 2, "depends_on": deps,
            "complexity": 3, "session_target": 4}]})
        };
        assert_eq!(err(row(json!(5))), "TypeError: can only join an iterable");
        assert_eq!(
            err(row(json!(["a", 1]))),
            "TypeError: sequence item 1: expected str instance, int found"
        );
        assert_eq!(
            err(json!({"checkpoints": [{"id": 1, "depends_on": []}]})),
            "KeyError: 'name'"
        );
        assert_eq!(
            err(json!({"checkpoints": ["ab"]})),
            "AttributeError: 'str' object has no attribute 'get'"
        );
        assert_eq!(
            err(json!([])),
            "TypeError: list indices must be integers or slices, not str"
        );
    }

    #[test]
    fn the_generators_validate_before_they_return() {
        let cps = json!([{"id": "A"}, {"id": "B", "depends_on": ["A"]}]);
        let registry = generate_registry(&json!("wi"), &json!(3), &cps).unwrap();
        assert_eq!(
            registry.to_string(),
            r#"{"schema_version":1,"work_item_id":"wi","plan_revision":3,"checkpoints":[{"id":"A"},{"id":"B","depends_on":["A"]}]}"#
        );
        assert_eq!(
            generate_registry(&json!("Bad"), &json!(3), &cps)
                .unwrap_err()
                .frame_text(),
            "InvalidWorkItemIdError: Bad"
        );
        let reversed = json!([{"id": "B", "depends_on": ["A"]}, {"id": "A"}]);
        assert_eq!(
            generate_registry(&json!("wi"), &json!(3), &reversed)
                .unwrap_err()
                .class(),
            "NonTopologicalRegistryOrderError"
        );
        let reqs = json!({"R1": {"checkpoint_ids": ["A", "B"]}});
        let mapping = generate_mapping(&json!("wi"), &reqs, &registry).unwrap();
        assert_eq!(
            mapping.to_string(),
            r#"{"schema_version":1,"work_item_id":"wi","requirements":{"R1":{"checkpoint_ids":["A","B"]}}}"#
        );
        let missing = json!({"R1": {"checkpoint_ids": ["A", "Z"]}});
        assert_eq!(
            generate_mapping(&json!("wi"), &missing, &registry)
                .unwrap_err()
                .frame_text(),
            "UnmappedRequirementError: R1 names checkpoint 'Z', absent from the registry"
        );
    }
}
