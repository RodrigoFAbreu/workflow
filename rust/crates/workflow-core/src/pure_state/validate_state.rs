//! `validate_state(state, *, registry=None, repo_root=None)` (line 19445): D3's "validator
//! rejects" list, to the extent checkable from the schema, the optional registry and, with
//! `repo_root`, each item's registry file.
//!
//! The function has no production caller (it is the write-time and test-harness backstop). With
//! `repo_root` it reaches the file system and git (`_validate_plan_stage_metadata_path`, one
//! `git ls-files --error-unmatch` per registry path, through the [`GitRunner`] seam) and reads
//! each registry file with `Path.read_text`.

use std::path::Path;

use serde_json::{json, Map, Value};

use super::validate_gate::GatePolicyChecks;
use super::validate_item::{validate_gate_policy_state_fields, validate_work_item};
use super::validate_leaf::{get, in_frozenset, is_plain_int};
use crate::constants as c;
use crate::git::GitRunner;
use crate::git_fingerprint::validate_plan_stage_metadata_path;
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_key, py_subscript, Hashing, PyDict, PyKey};
use crate::pyfmt::os::{path_text, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_eq, py_int, py_repr_str, py_repr_value, py_str_value, py_type_name};
use crate::pyjson::{loads, LoadsError};
use crate::wferr::Error;

fn raise(class: &str, message: String) -> Error {
    Error::workflow(class, message)
}

/// The `str` of a work item's registry path as `value.startswith("/")` reads it: any other type
/// is the `AttributeError` of the first method the grammar check calls.
pub(crate) fn registry_path_text(value: &Value) -> Result<&str, Error> {
    value.as_str().ok_or_else(|| {
        Error::builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'startswith'",
                py_type_name(value)
            ),
        )
    })
}

/// One work item's registry file against its state mirror (the `repo_root` block).
fn check_registry_file(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    work_item: &Value,
    registry_path: &Value,
) -> Result<(), Error> {
    let id_repr = py_repr_str(work_item_id);
    let path_repr = py_repr_value(registry_path);
    let missing = |m: String| raise("MissingRegistryForPlanRevisionMirrorCheckError", m);
    let rel = registry_path_text(registry_path)?;
    if let Err(exc) = validate_plan_stage_metadata_path(git, repo_root, "registry_path", rel, None)
    {
        if matches!(&exc, Error::Workflow(w) if w.is_a("InvalidPlanStageMetadataPathError")) {
            return Err(missing(format!(
                "work_items[{id_repr}].registry_path {path_repr} failed safe-path resolution: {}",
                exc.message()
            )));
        }
        return Err(exc);
    }
    let full = py_join(repo_root, Path::new(rel));
    let text = match read_text(&full) {
        Ok(t) => t,
        Err(ReadTextFail::Os(_)) => {
            return Err(missing(format!(
            "work_items[{id_repr}].registry_path {path_repr} does not exist or is unreadable at {}",
            path_text(&full)
        )))
        }
        Err(ReadTextFail::Decode(e)) => {
            return Err(Error::builtin("UnicodeDecodeError", e.to_string()))
        }
    };
    let data = match loads(&text) {
        Ok(v) => v,
        Err(LoadsError::Decode(m)) => {
            return Err(missing(format!(
                "work_items[{id_repr}].registry_path {path_repr} is not valid JSON: {m}"
            )))
        }
        Err(other) => return Err(Error::from(other)),
    };
    if !data.is_object() {
        return Err(missing(format!(
            "work_items[{id_repr}].registry_path {path_repr} does not contain a JSON object \
             (found {})",
            py_type_name(&data)
        )));
    }
    let registry_id = get(&data, "work_item_id")?;
    if registry_id.as_str() != Some(work_item_id) {
        return Err(raise(
            "RegistryWorkItemIdMismatchError",
            format!(
                "work_items[{id_repr}].registry_path {path_repr} declares work_item_id {}, \
                 expected {id_repr}",
                py_repr_value(registry_id)
            ),
        ));
    }
    let revision = get(&data, "plan_revision")?;
    let revision_ok =
        is_plain_int(revision) && !py_int(revision).is_some_and(|(neg, d)| neg || d == "0");
    if !revision_ok {
        return Err(raise(
            "InvalidRegistryPlanRevisionError",
            format!(
                "work_items[{id_repr}].registry_path {path_repr} has no valid 'plan_revision' \
                 (an integer >= 1): found {}",
                py_repr_value(revision)
            ),
        ));
    }
    let mirrored = get(work_item, "plan_revision")?;
    if !py_eq(mirrored, revision) {
        return Err(raise(
            "PlanRevisionMirrorMismatchError",
            format!(
                "work_items[{id_repr}].plan_revision (state mirror) == {}, but registry \
                 {path_repr} declares plan_revision == {}",
                py_repr_value(mirrored),
                py_repr_value(revision)
            ),
        ));
    }
    Ok(())
}

/// The checkpoint dependencies of a caller-supplied registry against each item's checkpoints
/// (the last block of the function).
fn check_registry(state_work_items: &Map<String, Value>, registry: &Value) -> Result<(), Error> {
    let registry_id = get(registry, "work_item_id")?;
    let registry_revision = get(registry, "plan_revision")?;
    if !registry_id.is_null() && !registry_revision.is_null() {
        py_key(registry_id, Hashing::DictKey)?;
        let mirrored = registry_id.as_str().and_then(|s| state_work_items.get(s));
        if let Some(item) = mirrored {
            let state_revision = get(item, "plan_revision")?;
            if !py_eq(state_revision, registry_revision) {
                return Err(raise(
                    "PlanRevisionMirrorMismatchError",
                    format!(
                        "work_items[{}].plan_revision (state mirror) == {}, but registry \
                         declares plan_revision == {}",
                        py_repr_value(registry_id),
                        py_repr_value(state_revision),
                        py_repr_value(registry_revision)
                    ),
                ));
            }
        }
    }
    let mut depends_on_by_id = PyDict::new();
    for entry in py_iter(py_subscript(registry, "checkpoints")?)? {
        let id = py_subscript(&entry, "id")?.clone();
        let depends = py_get(&entry, "depends_on")?
            .cloned()
            .unwrap_or_else(|| json!([]));
        depends_on_by_id.insert(&id, depends)?;
    }
    for work_item in state_work_items.values() {
        let empty = Value::Object(Map::new());
        let checkpoints = py_get(work_item, "checkpoints")?.unwrap_or(&empty);
        for (checkpoint_id, entry) in py_items(checkpoints)? {
            if py_subscript(entry, "status")?.as_str() != Some("COMPLETE") {
                continue;
            }
            let dependencies = depends_on_by_id
                .items()
                .iter()
                .find(|(k, _)| k.as_str() == Some(checkpoint_id.as_str()))
                .map_or_else(|| json!([]), |(_, v)| v.clone());
            for dependency in py_iter(&dependencies)? {
                py_key(&dependency, Hashing::DictKey)?;
                let dep_entry = dependency.as_str().and_then(|s| match checkpoints {
                    Value::Object(m) => m.get(s),
                    _ => None,
                });
                let dep_status = match dep_entry {
                    Some(e) => get(e, "status")?.clone(),
                    None => Value::Null,
                };
                if dep_status.as_str() != Some("COMPLETE") {
                    return Err(raise(
                        "CheckpointDependencyNotCompleteError",
                        format!(
                            "{}/{} is COMPLETE but its dependency {} is {}",
                            py_str_value(py_subscript(work_item, "work_item_id")?),
                            checkpoint_id,
                            py_repr_value(&dependency),
                            py_repr_value(&dep_status)
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// `validate_state(state, registry=registry, repo_root=repo_root)`.
pub fn validate_state(
    state: &Value,
    registry: Option<&Value>,
    repo_root: Option<&Path>,
    git: &dyn GitRunner,
    gate: &dyn GatePolicyChecks,
) -> Result<(), Error> {
    let schema = get(state, "schema_version")?;
    if !py_eq(schema, &Value::from(c::SCHEMA_VERSION)) {
        return Err(raise(
            "CorruptJsonError",
            format!("unknown state schema_version: {}", py_repr_value(schema)),
        ));
    }
    let empty = Value::Object(Map::new());
    let work_items = py_get(state, "work_items")?.unwrap_or(&empty);
    let items = py_items(work_items)?;
    for (work_item_id, work_item) in &items {
        validate_work_item(&Value::String((*work_item_id).clone()), work_item, gate)?;
        let parent_id = get(work_item, "parent_work_item_id")?;
        if !parent_id.is_null() {
            py_key(parent_id, Hashing::DictKey)?;
            let known = parent_id
                .as_str()
                .is_some_and(|p| items.iter().any(|(k, _)| k.as_str() == p));
            if !known {
                return Err(raise(
                    "DanglingParentWorkItemError",
                    format!(
                        "work_items[{}].parent_work_item_id names {}, which is not a known work item",
                        py_repr_str(work_item_id),
                        py_repr_value(parent_id)
                    ),
                ));
            }
        }
    }

    for field_name in ["plan_path", "registry_path", "mapping_path"] {
        let mut seen: Vec<(PyKey, &str)> = Vec::new();
        for (work_item_id, work_item) in &items {
            let value = get(work_item, field_name)?;
            if value.is_null() {
                continue;
            }
            let key = py_key(value, Hashing::DictKey)?;
            if let Some((_, first)) = seen.iter().find(|(k, _)| *k == key) {
                return Err(raise(
                    "DuplicateWorkItemArtifactPathError",
                    format!(
                        "{field_name} {} is claimed by both {} and {}",
                        py_repr_value(value),
                        py_repr_str(first),
                        py_repr_str(work_item_id)
                    ),
                ));
            }
            seen.push((key, work_item_id.as_str()));
        }
    }

    if let Some(root) = repo_root {
        for (work_item_id, work_item) in &items {
            let registry_path = get(work_item, "registry_path")?;
            if registry_path.is_null() {
                continue;
            }
            check_registry_file(git, root, work_item_id, work_item, registry_path)?;
        }
    }

    validate_gate_policy_state_fields(state, gate)?;

    let active_id = get(state, "active_work_item_id")?;
    if !active_id.is_null() {
        py_key(active_id, Hashing::DictKey)?;
        let active = active_id
            .as_str()
            .and_then(|a| items.iter().find(|(k, _)| k.as_str() == a))
            .map(|(_, v)| *v);
        let invalid = match active {
            None => true,
            Some(item) => in_frozenset(get(item, "phase")?, c::TERMINAL_PHASES)?,
        };
        if invalid {
            return Err(raise(
                "ActiveWorkItemInvalidError",
                format!(
                    "active_work_item_id {} names a nonexistent or terminal-phase entry",
                    py_repr_value(active_id)
                ),
            ));
        }
    }

    if let Some(registry) = registry {
        let Value::Object(map) = work_items else {
            unreachable!("py_items accepted the work items")
        };
        check_registry(map, registry)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate_policy::GatePolicy;
    use crate::git::{FakeGit, GitOutput};
    use crate::testdir::TestDir;

    fn item(id: &str) -> Value {
        json!({"work_item_id": id, "work_item_type": "process", "phase": "IMPLEMENTING"})
    }

    fn run(state: &Value, registry: Option<&Value>) -> String {
        match validate_state(
            state,
            registry,
            None,
            &FakeGit::new(),
            &GatePolicy::new(&FakeGit::new()),
        ) {
            Ok(()) => "ok".to_string(),
            Err(e) => format!("{}: {}", e.class_name(), e.message()),
        }
    }

    #[test]
    fn the_whole_state_checks_run_in_order() {
        let ok = json!({"schema_version": 1, "work_items": {"a": item("a")}});
        assert_eq!(run(&ok, None), "ok");
        assert_eq!(
            run(&json!({"schema_version": true, "work_items": {}}), None),
            "ok"
        );
        assert_eq!(
            run(&json!({"schema_version": 2}), None),
            "CorruptJsonError: unknown state schema_version: 2"
        );
        let mut child = item("b");
        child["parent_work_item_id"] = json!("nope");
        let dangling = json!({"schema_version": 1, "work_items": {"a": item("a"), "b": child}});
        assert_eq!(
            run(&dangling, None),
            "DanglingParentWorkItemError: work_items['b'].parent_work_item_id names 'nope', \
             which is not a known work item"
        );
        let mut s = ok.clone();
        s["active_work_item_id"] = json!("zz");
        assert_eq!(
            run(&s, None),
            "ActiveWorkItemInvalidError: active_work_item_id 'zz' names a nonexistent or \
             terminal-phase entry"
        );
    }

    #[test]
    fn gate_evidence_reaches_the_native_gate_policy_check() {
        let mut a = item("a");
        a["gate_evidence"] = json!({});
        let s = json!({"schema_version": 1, "work_items": {"a": a}});
        assert_eq!(run(&s, None), "ok");
        let mut a = item("a");
        a["gate_evidence"] = json!({"x": 1});
        let s = json!({"schema_version": 1, "work_items": {"a": a}});
        assert_eq!(
            run(&s, None),
            "InvalidGateEvidenceError: work_items['a']: gate_evidence key 'x' is unknown"
        );
    }

    #[test]
    fn a_path_claimed_twice_names_both_items() {
        let mut a = item("a");
        let mut b = item("b");
        a["plan_path"] = json!(1);
        b["plan_path"] = json!(true);
        let s = json!({"schema_version": 1, "work_items": {"a": a, "b": b}});
        assert_eq!(
            run(&s, None),
            "DuplicateWorkItemArtifactPathError: plan_path True is claimed by both 'a' and 'b'"
        );
    }

    #[test]
    fn a_registry_checks_the_mirror_then_the_dependencies() {
        let mut a = item("a");
        a["plan_revision"] = json!(1);
        a["checkpoints"] = json!({"CP2": {"status": "COMPLETE"}});
        let s = json!({"schema_version": 1, "work_items": {"a": a}});
        let registry = |rev: i64| {
            json!({"work_item_id": "a", "plan_revision": rev,
                   "checkpoints": [{"id": "CP2", "depends_on": ["CP1"]}]})
        };
        assert_eq!(
            run(&s, Some(&registry(2))),
            "PlanRevisionMirrorMismatchError: work_items['a'].plan_revision (state mirror) == 1, \
             but registry declares plan_revision == 2"
        );
        assert_eq!(
            run(&s, Some(&registry(1))),
            "CheckpointDependencyNotCompleteError: a/CP2 is COMPLETE but its dependency 'CP1' is None"
        );
    }

    #[test]
    fn a_registry_file_is_read_through_git_and_the_file_system() {
        let dir = TestDir::new("validate-state-registry");
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(
            dir.join("docs/r.json"),
            r#"{"work_item_id": "a", "plan_revision": 1}"#,
        )
        .unwrap();
        let mut a = item("a");
        a["registry_path"] = json!("docs/r.json");
        a["plan_revision"] = json!(1);
        let s = json!({"schema_version": 1, "work_items": {"a": a}});
        let git = FakeGit::new();
        git.push(Ok(GitOutput::ok(b"docs/r.json\n")));
        assert!(validate_state(
            &s,
            None,
            Some(&dir),
            &git,
            &GatePolicy::new(&FakeGit::new())
        )
        .is_ok());
        // an untracked file: `git ls-files --error-unmatch` fails
        let git = FakeGit::new();
        git.push(Ok(GitOutput::failed(1, b"error")));
        let e = validate_state(
            &s,
            None,
            Some(&dir),
            &git,
            &GatePolicy::new(&FakeGit::new()),
        )
        .unwrap_err();
        assert_eq!(
            e.class_name(),
            "MissingRegistryForPlanRevisionMirrorCheckError"
        );
        assert!(e.message().ends_with(
            "failed safe-path resolution: registry_path 'docs/r.json' is not a tracked path"
        ));
        // a non-string path is the grammar's `startswith`
        let mut bad = s.clone();
        bad["work_items"]["a"]["registry_path"] = json!(5);
        let e = validate_state(
            &bad,
            None,
            Some(&dir),
            &FakeGit::new(),
            &GatePolicy::new(&FakeGit::new()),
        )
        .unwrap_err();
        assert_eq!(
            format!("{}: {}", e.class_name(), e.message()),
            "AttributeError: 'int' object has no attribute 'startswith'"
        );
    }
}
