//! The default `<work_item_id>-artifacts.json` template of `workflow_state.py` (slice 5j):
//! `_implementation_stage_default` (line 10760), `_classify_declared_backlog` (10905) and
//! `generate_artifacts_declarations` (10937), with the classification of the declared backlog
//! files of `workflow-2.17.0` (`backlog-file`, D-Classify).
//!
//! The template is built from the frozen constants of the fingerprint module and of
//! `workflow_state.py` (`crate::fingerprint_constants`, `crate::constants`, generated from the
//! Python), in Python's dict order: a key that is set twice keeps its first position and takes the
//! last value, `setdefault` never replaces.
//!
//! The three artifact paths (`plan_path`, `registry_path`, `mapping_path`) and the declarations
//! file's own path are dict keys and set elements in Python. An unhashable one is Python's
//! `TypeError`, in the place Python raises it. A hashable one that is not a `str` (`None`, an int,
//! a bool) makes Python build a dict with a non-`str` key and a set that `sorted` may refuse in
//! hash order: no Workflow command passes one, the result cannot be a declarations file, and it is
//! refused here with a `TypeError` of its own (`DIV-NONSTR-KEYS`, D-007).

use std::path::Path;

use serde_json::{json, Map, Value};

use super::backlog_decl::{
    conflict_error, declared_paths, protected_conflicts, DETAIL_PREFIX, REPRESENTATIVE_ITEM_PAGE,
};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint::{
    artifacts_path_for_work_item, validate_work_item_id, validate_work_item_type,
};
use crate::fingerprint_constants as fc;
use crate::pyconst::Lit;
use crate::pyfmt::ops::{py_key, py_subscript, Hashing, PyKey, PySet};
use crate::pyfmt::{py_eq, py_repr_value};

const WORKFLOW_MANAGER_IMPLEMENTATION: &str = "workflow_manager's own installation-record \
    bookkeeping (which release is installed, managed/generated/merged file digests) -- tooling \
    identity, never this or any other work item's own implementation-stage deliverable \
    (workflow-2.5.0 CP9, symmetric with the plan-stage exclusion above)";

const OWN_DECLARATIONS_FILE: &str = "this file's own concrete, spelled-out path -- an \
    editable-under-no-approval declarations file would let someone widen an exclusion and \
    re-bless the resulting digest in the same session, with no gate ever having seen the \
    classification change (OPUS-R25-006, OPUS-R26-004)";

const WORKFLOW_MANAGER_PLAN: &str = "workflow_manager's own installation-record bookkeeping \
    (which release is installed, managed/generated/merged file digests) -- tooling identity, \
    never this or any other work item's own plan-stage content";

const ANOTHER_ITEMS_PLAN_CONTENT: &str = "another work item's own plan-stage protected design \
    content, not this item's -- excluded, not unmentioned, so a concurrent edit to it never \
    leaves this item's own plan-stage classification unresolvable (salvage audit B5)";

const PRODUCT_BUILD_CONFIGURATION: &str = "product build configuration and product documentation \
    -- implementation-stage content owned by whichever product work item declares it, never \
    plan-stage design content for this item (salvage audit I8)";

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

fn lit_map(lit: Lit) -> Map<String, Value> {
    match lit.to_value() {
        Value::Object(map) => map,
        _ => unreachable!("a dict literal"),
    }
}

/// `d.setdefault(key, value)` on a dict of `str` values.
fn setdefault(map: &mut Map<String, Value>, key: &str, value: &str) {
    if !map.contains_key(key) {
        map.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

/// `table[key]` of a constant dict: `KeyError` (the key's `repr`) for a key it lacks, `TypeError`
/// for an unhashable one.
fn lookup<'a>(table: &'a Value, key: &Value) -> Result<&'a Value, WorkflowError> {
    match py_key(key, Hashing::DictKey)? {
        PyKey::Str(name) => {
            py_subscript(table, &name).map_err(|_| builtin("KeyError", py_repr_value(key)))
        }
        _ => Err(builtin("KeyError", py_repr_value(key))),
    }
}

/// What `d[key] = value` needs of a path argument: hashable (else `TypeError`, in the order the
/// arguments are used). The `str` it holds, or `None` when it is hashable but not a `str`.
fn path_key(value: &Value, refused: &mut bool) -> Result<Option<String>, WorkflowError> {
    match py_key(value, Hashing::DictKey)? {
        PyKey::Str(s) => Ok(Some(s)),
        _ => {
            *refused = true;
            Ok(None)
        }
    }
}

fn non_str_refusal(which: &str) -> WorkflowError {
    builtin(
        "TypeError",
        format!(
            "{which} must be a str: a non-str path makes Python build a dict with a non-str key, \
             outside the parity domain (DIV-NONSTR-KEYS)"
        ),
    )
}

/// `_implementation_stage_default(work_item_type, own_artifacts_path, plan_path, registry_path,
/// mapping_path)`: the type-appropriate `implementation_stage` half of the template.
pub fn implementation_stage_default(
    work_item_type: &Value,
    own_artifacts_path: &Value,
    plan_path: &Value,
    registry_path: &Value,
    mapping_path: &Value,
) -> Result<Value, WorkflowError> {
    let other_type = if py_eq(work_item_type, &Value::String("process".to_owned())) {
        "product"
    } else {
        "process"
    };
    let prefixes_table = c::IMPLEMENTATION_STAGE_DELIVERABLE_PREFIXES.to_value();
    let paths_table = c::IMPLEMENTATION_STAGE_DELIVERABLE_PATHS.to_value();
    let protected_prefixes = lookup(&prefixes_table, work_item_type)?.clone();

    let mut excluded_paths = Map::new();
    for path in c::_WORKFLOW_MACHINERY_PATHS {
        excluded_paths.insert(
            (*path).to_owned(),
            Value::String(c::_WORKFLOW_MACHINERY_JUSTIFICATION.to_owned()),
        );
    }
    let mut refused = false;
    for path in [plan_path, registry_path, mapping_path] {
        if let Some(path) = path_key(path, &mut refused)? {
            excluded_paths.insert(
                path,
                Value::String(c::_PLAN_GOVERNED_JUSTIFICATION.to_owned()),
            );
        }
    }
    // repository housekeeping and top-level product-brief documents any concurrent work item may
    // write: the same closed set the plan stage names, restated rather than derived from it
    for path in [
        ".gitignore",
        "AGENTS.md",
        "CLAUDE.md",
        "README.md",
        "docs/PROJECT_BRIEF.md",
        "docs/TECHNICAL_DECISIONS.md",
    ] {
        setdefault(&mut excluded_paths, path, c::_OTHER_TYPE_JUSTIFICATION);
    }
    if let Value::Object(other_paths) = lookup(&paths_table, &json!(other_type))? {
        for path in other_paths.keys() {
            setdefault(&mut excluded_paths, path, c::_OTHER_TYPE_JUSTIFICATION);
        }
    }

    let mut excluded_prefixes = Map::new();
    for prefix in c::_WORKFLOW_MACHINERY_PREFIXES {
        excluded_prefixes.insert(
            (*prefix).to_owned(),
            Value::String(c::_WORKFLOW_MACHINERY_JUSTIFICATION.to_owned()),
        );
    }
    if let Value::Object(other_prefixes) = lookup(&prefixes_table, &json!(other_type))? {
        for prefix in other_prefixes.keys() {
            excluded_prefixes.insert(
                prefix.clone(),
                Value::String(c::_OTHER_TYPE_JUSTIFICATION.to_owned()),
            );
        }
    }
    for prefix in c::_SHARED_REPOSITORY_PREFIXES {
        setdefault(
            &mut excluded_prefixes,
            prefix,
            c::_SHARED_TERRITORY_JUSTIFICATION,
        );
    }
    setdefault(
        &mut excluded_prefixes,
        c::WORKFLOW_DOCS_PREFIX,
        c::_SIBLING_WORKFLOW_DOCS_JUSTIFICATION,
    );
    setdefault(
        &mut excluded_prefixes,
        ".workflow-manager/",
        WORKFLOW_MANAGER_IMPLEMENTATION,
    );

    // the declarations file's own path is carved out by exact path and checked first
    let mut protected_paths = Map::new();
    if let Some(own) = path_key(own_artifacts_path, &mut refused)? {
        protected_paths.insert(own, Value::String(OWN_DECLARATIONS_FILE.to_owned()));
    }
    if refused {
        return Err(non_str_refusal(
            "a path argument of _implementation_stage_default",
        ));
    }
    if let Value::Object(own_type_paths) = lookup(&paths_table, work_item_type)? {
        for (path, justification) in own_type_paths {
            if !protected_paths.contains_key(path) {
                protected_paths.insert(path.clone(), justification.clone());
            }
        }
    }
    Ok(json!({
        "protected_paths": protected_paths,
        "protected_prefixes": protected_prefixes,
        "excluded_paths": excluded_paths,
        "excluded_prefixes": excluded_prefixes,
    }))
}

/// `d[key]` where `d` must be a dict, as a mutable entry: `KeyError` / `TypeError` as
/// `py_subscript` raises them.
fn entry_mut<'a>(container: &'a mut Value, key: &str) -> Result<&'a mut Value, WorkflowError> {
    py_subscript(container, key)?;
    match container {
        Value::Object(map) => Ok(map.get_mut(key).expect("py_subscript found the key")),
        _ => unreachable!("py_subscript accepts only a dict for a present key"),
    }
}

/// `value.setdefault(key, justification)` on a decoded value: only a dict has `setdefault`.
fn setdefault_on(value: &mut Value, key: &str, justification: &str) -> Result<(), WorkflowError> {
    match value {
        Value::Object(map) => {
            setdefault(map, key, justification);
            Ok(())
        }
        other => Err(builtin(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'setdefault'",
                crate::pyfmt::py_type_name(other)
            ),
        )),
    }
}

/// `_classify_declared_backlog(declarations, repo_root)`: when `repo_root` declares a valid
/// backlog, refuse a declared path the declaration protects (`BacklogError`,
/// `declaration_conflict`), then classify the declared `file`, `roadmap` and `docs/items/` as
/// excluded at both stages. Undeclared or invalid: `declarations` unchanged.
///
/// `import_error` is the text of the `ImportError` that `import workflow_backlog` raised
/// (`BacklogScriptUnavailableError`, `declaration_invalid`); in the Rust program the code is part
/// of the crate and the import cannot fail, so the argument only exists for the parity cases.
/// `repo_root` is `None` for a value `Path()` cannot be built from.
pub fn classify_declared_backlog(
    mut declarations: Value,
    repo_root: Option<&Path>,
    import_error: Option<&str>,
) -> Result<Value, WorkflowError> {
    if let Some(exc) = import_error {
        return Err(WorkflowError::backlog_script_unavailable(format!(
            "declaration_invalid: scripts/workflow_backlog.py cannot be imported ({exc}); \
             restore the script or remove the `backlog` key"
        )));
    }
    let paths = declared_paths(repo_root)?;
    if paths.is_empty() {
        return Ok(declarations);
    }
    let mut probed = paths.clone();
    probed.push(REPRESENTATIVE_ITEM_PAGE.to_owned());
    let conflicts = protected_conflicts(&probed, &declarations)?;
    if !conflicts.is_empty() {
        return Err(conflict_error(&conflicts));
    }
    for stage in ["plan_stage", "implementation_stage"] {
        let half = entry_mut(&mut declarations, stage)?;
        for path in &paths {
            let excluded = entry_mut(half, "excluded_paths")?;
            setdefault_on(excluded, path, c::_BACKLOG_PATHS_JUSTIFICATION)?;
        }
        let excluded = entry_mut(half, "excluded_prefixes")?;
        setdefault_on(
            excluded,
            DETAIL_PREFIX,
            c::_BACKLOG_ITEM_PAGES_JUSTIFICATION,
        )?;
    }
    Ok(declarations)
}

/// `generate_artifacts_declarations(work_item_id, plan_path, registry_path, mapping_path, *,
/// work_item_type, repo_root=None)`. `repo_root` is `None` when the argument is absent or `None`.
#[allow(clippy::too_many_arguments)]
pub fn generate_artifacts_declarations(
    work_item_id: &Value,
    plan_path: &Value,
    registry_path: &Value,
    mapping_path: &Value,
    work_item_type: &Value,
    repo_root: Option<&Value>,
    import_error: Option<&str>,
) -> Result<Value, WorkflowError> {
    validate_work_item_id(work_item_id)?;
    validate_work_item_type(work_item_type)?;
    let own_artifacts_path = artifacts_path_for_work_item(
        work_item_id
            .as_str()
            .expect("validate_work_item_id accepts only a str"),
    )?;
    let own_declaration_values = [plan_path, registry_path, mapping_path];
    let own_set = PySet::of(&[
        plan_path.clone(),
        registry_path.clone(),
        mapping_path.clone(),
    ])?;
    if own_declaration_values.iter().any(|v| !v.is_string()) {
        return Err(non_str_refusal("plan_path, registry_path and mapping_path"));
    }
    let own_declaration_paths: Vec<&str> = {
        let mut paths: Vec<&str> = own_set
            .items()
            .iter()
            .map(|v| v.as_str().expect("every member is a str"))
            .collect();
        paths.sort_unstable();
        paths
    };
    let is_own = |path: &str| own_declaration_paths.binary_search(&path).is_ok();

    let mut plan_stage_excluded_paths = lit_map(fc::PLAN_STAGE_EXCLUDED_PATHS);
    let mut plan_stage_excluded_prefixes = lit_map(fc::PLAN_STAGE_EXCLUDED_PREFIXES);
    setdefault(
        &mut plan_stage_excluded_prefixes,
        c::WORKFLOW_DOCS_PREFIX,
        c::_SIBLING_WORKFLOW_DOCS_JUSTIFICATION,
    );
    setdefault(
        &mut plan_stage_excluded_prefixes,
        ".workflow-manager/",
        WORKFLOW_MANAGER_PLAN,
    );
    let mut plan_stage_protected: Vec<&str> = fc::PLAN_STAGE_PROTECTED.to_vec();
    plan_stage_protected.sort_unstable();
    for path in &plan_stage_protected {
        if is_own(path) {
            continue;
        }
        setdefault(
            &mut plan_stage_excluded_paths,
            path,
            ANOTHER_ITEMS_PLAN_CONTENT,
        );
    }
    // the repository-root build files (salvage audit I8)
    if let Value::Object(product) = lit_map(c::IMPLEMENTATION_STAGE_DELIVERABLE_PATHS)
        .remove("product")
        .unwrap_or(Value::Null)
    {
        let mut product_paths: Vec<&String> = product.keys().collect();
        product_paths.sort_unstable();
        for path in product_paths {
            if is_own(path) || fc::PLAN_STAGE_PROTECTED.contains(&path.as_str()) {
                continue;
            }
            setdefault(
                &mut plan_stage_excluded_paths,
                path,
                PRODUCT_BUILD_CONFIGURATION,
            );
        }
    }

    let implementation_stage = implementation_stage_default(
        work_item_type,
        &Value::String(own_artifacts_path),
        plan_path,
        registry_path,
        mapping_path,
    )?;
    let mut declarations = json!({
        "schema_version": 2,
        "work_item_id": work_item_id,
        "plan_stage": {
            "protected_paths": own_declaration_paths,
            "excluded_paths": plan_stage_excluded_paths,
            "excluded_prefixes": plan_stage_excluded_prefixes,
        },
        "implementation_stage": implementation_stage,
    });
    if let Some(root) = repo_root {
        let root = root.as_str().map(Path::new);
        declarations = classify_declared_backlog(declarations, root, import_error)?;
    }
    Ok(declarations)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declare(kind: &str) -> Value {
        generate_artifacts_declarations(
            &json!("wi"),
            &json!("docs/plan.md"),
            &json!("docs/registry.json"),
            &json!("docs/mapping.json"),
            &json!(kind),
            None,
            None,
        )
        .unwrap()
    }

    #[test]
    fn the_template_has_python_s_shape_and_order() {
        let d = declare("process");
        let keys = |v: &Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
        assert_eq!(
            keys(&d),
            [
                "schema_version",
                "work_item_id",
                "plan_stage",
                "implementation_stage"
            ]
        );
        assert_eq!(
            d["plan_stage"]["protected_paths"],
            json!(["docs/mapping.json", "docs/plan.md", "docs/registry.json"])
        );
        assert_eq!(
            keys(&d["implementation_stage"]),
            [
                "protected_paths",
                "protected_prefixes",
                "excluded_paths",
                "excluded_prefixes"
            ]
        );
        assert_eq!(
            keys(&d["implementation_stage"]["protected_paths"]),
            ["docs/ai-workflow/registry/wi-artifacts.json"]
        );
        // the item's own plan, registry and mapping paths replace their machinery entries in place
        let excluded = keys(&d["implementation_stage"]["excluded_paths"]);
        assert_eq!(excluded[..4], c::_WORKFLOW_MACHINERY_PATHS[..4]);
        assert_eq!(excluded[4], "docs/plan.md");
    }

    #[test]
    fn a_product_item_protects_its_own_build_files_and_the_plan_stage_excludes_them() {
        let d = declare("product");
        assert!(d["implementation_stage"]["protected_paths"]
            .as_object()
            .unwrap()
            .contains_key("build.gradle.kts"));
        assert!(d["plan_stage"]["excluded_paths"]
            .as_object()
            .unwrap()
            .contains_key("build.gradle.kts"));
        // the plan stage does not depend on the type: a process item excludes them too
        assert_eq!(
            declare("process")["plan_stage"],
            declare("product")["plan_stage"]
        );
        assert!(
            !declare("process")["implementation_stage"]["protected_paths"]
                .as_object()
                .unwrap()
                .contains_key("build.gradle.kts")
        );
    }

    #[test]
    fn a_path_that_names_a_protected_plan_document_stays_protected() {
        let d = generate_artifacts_declarations(
            &json!("wi"),
            &json!("docs/TECHNICAL_DECISIONS.md"),
            &json!("r.json"),
            &json!("m.json"),
            &json!("process"),
            None,
            None,
        )
        .unwrap();
        let excluded = d["plan_stage"]["excluded_paths"].as_object().unwrap();
        assert!(!excluded.contains_key("docs/TECHNICAL_DECISIONS.md"));
        assert!(excluded.contains_key("docs/ai-workflow/WORKFLOW_V2_PLAN.md"));
    }

    #[test]
    fn bad_arguments_are_the_exception_python_raises_first() {
        let call = |id: Value, plan: Value, kind: Value| {
            generate_artifacts_declarations(&id, &plan, &json!("r"), &json!("m"), &kind, None, None)
                .unwrap_err()
                .frame_text()
        };
        assert_eq!(
            call(json!("Bad"), json!("p"), json!("process")),
            "InvalidWorkItemIdError: Bad"
        );
        assert_eq!(
            call(json!("wi"), json!("p"), json!("other")),
            "InvalidWorkItemTypeError: other"
        );
        assert_eq!(
            call(json!("wi"), json!([]), json!("process")),
            "TypeError: cannot use 'list' as a set element (unhashable type: 'list')"
        );
        assert!(call(json!("wi"), json!(null), json!("process")).starts_with("TypeError: "));
        let default = |kind: Value| {
            implementation_stage_default(&kind, &json!("a"), &json!("p"), &json!("r"), &json!("m"))
                .unwrap_err()
                .frame_text()
        };
        assert_eq!(default(json!("x")), "KeyError: 'x'");
        assert_eq!(default(json!(5)), "KeyError: 5");
        assert_eq!(
            default(json!([])),
            "TypeError: cannot use 'list' as a dict key (unhashable type: 'list')"
        );
    }

    #[test]
    fn a_declared_backlog_is_excluded_at_both_stages() {
        let root = crate::testdir::TestDir::new("declarations-backlog");
        std::fs::create_dir_all(root.join("docs/ai-workflow")).unwrap();
        std::fs::write(
            root.join("docs/ai-workflow/WORKFLOW_CONFIG.json"),
            r#"{"backlog": {"file": "docs/backlog.yaml"}}"#,
        )
        .unwrap();
        let d = classify_declared_backlog(declare("process"), Some(&root), None).unwrap();
        for stage in ["plan_stage", "implementation_stage"] {
            let half = &d[stage];
            assert_eq!(
                half["excluded_paths"]["docs/backlog.yaml"],
                c::_BACKLOG_PATHS_JUSTIFICATION
            );
            assert_eq!(
                half["excluded_prefixes"]["docs/items/"],
                c::_BACKLOG_ITEM_PAGES_JUSTIFICATION
            );
        }
        let mut protecting = declare("process");
        protecting["plan_stage"]["protected_paths"] = json!(["docs/backlog.yaml"]);
        let e = classify_declared_backlog(protecting, Some(&root), None).unwrap_err();
        assert_eq!(e.class(), "BacklogError");
        let blocked = classify_declared_backlog(declare("process"), Some(&root), Some("x"));
        assert_eq!(
            blocked.unwrap_err().class(),
            "BacklogScriptUnavailableError"
        );
    }
}
