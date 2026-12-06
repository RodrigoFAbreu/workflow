//! Slice P1 of the protocol port: the lookups over the catalogue tables of
//! `workflow_protocol.py` (`protocol_catalogue.rs`, generated from the live module).
//!
//! `phase_legal_for_version`, `edge_is_legal`, `render_action`, `Row.covers`,
//! `Row.remedy_commands_for` and `op_describe`, with Python's behaviour on the decoded-JSON
//! arguments a hand-edited decision file can carry: a list or a dict where a name belongs is the
//! `TypeError` of CPython 3.14 (`pyfmt::ops::py_key`), an unknown id the `KeyError` of its `repr`.
//! No function here reads the repository, runs git or touches the file system.

use serde_json::{json, Map, Value};

use crate::errors::WorkflowError;
use crate::protocol_catalogue::{
    ActionSpec, EdgeSet, Remedy, RowMeta, ACTIONS, ACTION_IDS, ARTIFACT_KIND_NAMES, CATALOGUE,
    EDGES, EXTERNAL_RESULT_KINDS, OPERATION_NAMES,
};
use crate::protocol_constants as k;
use crate::pyconst::Lit;
use crate::pyfmt::ops::{py_key, py_sort_by_key, Hashing, PyDict, PyKey};
use crate::pyfmt::{py_eq, py_repr_value, py_str_value, py_truthy, py_type_name};

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `KeyError(key)`: its text is the `repr` of the key.
fn key_error(key: &Value) -> WorkflowError {
    builtin("KeyError", py_repr_value(key))
}

/// The `str` a dict lookup by `key` can match: the key is hashed first (a list or a dict is the
/// `TypeError` of a dict key); a hashable value that is not a `str` matches nothing.
fn dict_key_str(key: &Value) -> Result<Option<&str>, WorkflowError> {
    py_key(key, Hashing::DictKey)?;
    Ok(key.as_str())
}

/// Membership of `needle` in a frozenset of `str`: the needle is hashed first (a list or a dict
/// is the `TypeError` of a set element); only a `str` can be a member.
fn in_str_set(needle: &Value, set: &[&str]) -> Result<bool, WorkflowError> {
    Ok(match py_key(needle, Hashing::SetElement)? {
        PyKey::Str(s) => set.contains(&s.as_str()),
        _ => false,
    })
}

/// `ILLEGAL_PHASE_VERSIONS[phase]` as the versions of a `str` phase (`None` when the phase is
/// not a key).
fn illegal_versions(phase: &str) -> Option<Vec<&'static str>> {
    let Lit::Map(entries) = k::ILLEGAL_PHASE_VERSIONS else {
        unreachable!("ILLEGAL_PHASE_VERSIONS is a dict")
    };
    entries.iter().find_map(|(key, value)| match (key, value) {
        (Lit::Str(name), Lit::Seq(versions)) if *name == phase => Some(
            versions
                .iter()
                .map(|v| match v {
                    Lit::Str(s) => *s,
                    _ => unreachable!("the versions are str"),
                })
                .collect(),
        ),
        _ => None,
    })
}

/// `phase_legal_for_version(phase, governing_workflow_version)`: false exactly for row 4's pairs.
///
/// `governing_workflow_version not in ILLEGAL_PHASE_VERSIONS.get(phase, frozenset())`: the phase
/// is hashed as a dict key first, then the version as a set element.
pub fn phase_legal_for_version(phase: &Value, version: &Value) -> Result<bool, WorkflowError> {
    let versions = dict_key_str(phase)?
        .and_then(illegal_versions)
        .unwrap_or_default();
    Ok(!in_str_set(version, &versions)?)
}

/// `ACTIONS[action_id]`.
pub fn action_spec(action_id: &Value) -> Result<&'static ActionSpec, WorkflowError> {
    dict_key_str(action_id)?
        .and_then(|id| ACTIONS.iter().find(|a| a.id == id))
        .ok_or_else(|| key_error(action_id))
}

/// `EDGES[action_id]`.
pub fn edge_set(action_id: &Value) -> Result<&'static EdgeSet, WorkflowError> {
    dict_key_str(action_id)?
        .and_then(|id| EDGES.iter().find(|e| e.action_id == id))
        .ok_or_else(|| key_error(action_id))
}

/// `ROWS_BY_ID[row_id]`.
pub fn row_meta(row_id: &Value) -> Result<&'static RowMeta, WorkflowError> {
    dict_key_str(row_id)?
        .and_then(|id| CATALOGUE.iter().find(|r| r.row_id == id))
        .ok_or_else(|| key_error(row_id))
}

/// `edge["from"] != source` negated: `None` is "no item".
fn same_phase(edge_side: Option<&str>, value: &Value) -> bool {
    match edge_side {
        None => value.is_null(),
        Some(s) => value.as_str() == Some(s),
    }
}

/// `edge_is_legal(action_id, source, target, version)`: the first edge with this source and
/// target is legal when the target is `None` ("no item") or its versions hold `version` (`in` on
/// a list: `==`, nothing hashed).
pub fn edge_is_legal(
    action_id: &Value,
    source: &Value,
    target: &Value,
    version: &Value,
) -> Result<bool, WorkflowError> {
    for edge in edge_set(action_id)?.edges {
        if !same_phase(edge.from, source) || !same_phase(edge.to, target) {
            continue;
        }
        if target.is_null() || edge.versions.iter().any(|v| py_eq(&json!(v), version)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The `repr` of a dict key as `json.dumps` writes it: a `str` as it is, `1` as `"1"`, `None` as
/// `"null"`, `True` as `"true"` (the held form of `DIV-NONSTR-KEYS`).
fn dumps_key(key: &Value) -> String {
    match key {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => py_repr_value(other),
    }
}

/// `render_action(action_id, work_item_id, arguments=arguments)`.
///
/// `arguments` is Python's `arguments or {}` fed to `dict.update`: a dict, or any iterable of
/// pairs, with the `TypeError`/`ValueError` of CPython 3.14 for anything else. A key that is not
/// a `str` is held as its `json.dumps` text (`DIV-NONSTR-KEYS`; the predicates never pass one).
pub fn render_action(
    action_id: &Value,
    work_item_id: &Value,
    arguments: &Value,
) -> Result<Value, WorkflowError> {
    let spec = action_spec(action_id)?;
    let mut rendered: PyDict<Value> = PyDict::new();
    if !work_item_id.is_null() {
        rendered.insert(&json!("work_item_id"), work_item_id.clone())?;
    }
    if py_truthy(arguments) {
        for (key, value) in PyDict::of(arguments)?.items() {
            rendered.insert(key, value.clone())?;
        }
    }
    // `json.dumps(sort_keys=True)` orders the original keys, then writes their text: a list that
    // cannot be ordered is its `TypeError`.
    let ordered = py_sort_by_key(rendered.items().to_vec())?;
    let mut arguments_out = Map::new();
    for (key, value) in ordered {
        arguments_out.insert(dumps_key(&key), value);
    }
    let invocation = match spec.invocation {
        Some(text) => Value::String(text.replace("{id}", &py_str_value(work_item_id))),
        None => Value::Null,
    };
    let allowed: Vec<&str> = match edge_set(action_id) {
        Ok(set) => set.allowed_results.to_vec(),
        Err(_) => Vec::new(),
    };
    Ok(json!({
        "id": action_id,
        "arguments": Value::Object(arguments_out),
        "invocation": invocation,
        "worker": {
            "role": spec.role,
            "fresh_session": spec.fresh_session,
            "independent_of": spec.independent_of,
            "user_only": spec.user_only,
        },
        "allowed_results": allowed,
    }))
}

/// `Row.covers(phase, version)`: `(phase, version) in self.pairs`. The tuple is hashed element by
/// element, so the first unhashable one is named in the `TypeError` of a tuple as a set element.
pub fn row_covers(row: &RowMeta, phase: &Value, version: &Value) -> Result<bool, WorkflowError> {
    for element in [phase, version] {
        if py_key(element, Hashing::SetElement).is_err() {
            let t = py_type_name(element);
            return Err(builtin(
                "TypeError",
                format!("cannot use 'tuple' as a set element (unhashable type: '{t}')"),
            ));
        }
    }
    Ok(match (phase.as_str(), version.as_str()) {
        (Some(p), Some(v)) => row.pairs.contains(&(p, v)),
        _ => false,
    })
}

/// The sha256 of the source text of each Python lambda `callable_remedy` copies, as it was when
/// the copy was written. The generated `CALLABLE_REMEDY_FINGERPRINTS` must equal these (test
/// `callable_remedy_pins_equal_the_generated_fingerprints`): a changed lambda fails there until
/// its copy below is rewritten and its digest updated here.
pub const CALLABLE_REMEDY_PINS: &[(&str, &str)] = &[
    (
        "5",
        "dd1405f527c2969dede5dfb3ee81e5c628f19231e95e26a35fb1090cd251c7eb",
    ),
    (
        "6",
        "a81877617010b91ad7beeb25f6d07a23d60745fc3bc39b14c35719b92209bb6a",
    ),
    (
        "6a",
        "45d5393ef82173bc78212822be7d1daf039bae24bee5cc972a85f153f085e4c4",
    ),
];

/// The lambdas of the catalogue rows whose `remedy_commands` is callable (rows 5, 6 and 6a);
/// `remedy_by_pair` in the generated table holds their value at every pair the row covers.
fn callable_remedy(
    row_id: &str,
    phase: &Value,
    version: &Value,
) -> Result<Vec<&'static str>, WorkflowError> {
    Ok(match row_id {
        // ("milestone-plan",) if phase in PLAN_READY_PHASES else ("none_exists",)
        "5" => {
            if in_str_set(phase, k::PLAN_READY_PHASES)? {
                vec!["milestone-plan"]
            } else {
                vec!["none_exists"]
            }
        }
        // ("milestone-plan",) if version in TWO_STAGE_VERSIONS and phase in TWO_STAGE_PLAN_PHASES
        // else (): `and` stops at a version outside the set, so the phase is not hashed then.
        "6" => {
            if in_str_set(version, k::TWO_STAGE_VERSIONS)?
                && in_str_set(phase, k::TWO_STAGE_PLAN_PHASES)?
            {
                vec!["milestone-plan"]
            } else {
                Vec::new()
            }
        }
        // ("milestone-implement",) if phase == "IMPLEMENTING" else ("none_exists",)
        "6a" => {
            if phase.as_str() == Some("IMPLEMENTING") {
                vec!["milestone-implement"]
            } else {
                vec!["none_exists"]
            }
        }
        other => unreachable!("row {other} has no callable remedy"),
    })
}

/// `Row.remedy_commands_for(phase, version)`: the commands this row's remedy and alternatives
/// name at `(phase, version)`.
pub fn remedy_commands_for(
    row: &RowMeta,
    phase: &Value,
    version: &Value,
) -> Result<Vec<&'static str>, WorkflowError> {
    match row.remedy {
        Remedy::Static(commands) => Ok(commands.to_vec()),
        Remedy::Callable => callable_remedy(row.row_id, phase, version),
    }
}

fn sorted_strs(items: &[&str]) -> Value {
    let mut v: Vec<&str> = items.to_vec();
    v.sort_unstable();
    json!(v)
}

/// `op_describe(repo_root, args)`: the `describe` operation's result. Neither argument is read.
pub fn op_describe() -> Value {
    let Lit::Seq(items) = k::SUPPORTED_PROTOCOL_MAJORS else {
        unreachable!("SUPPORTED_PROTOCOL_MAJORS is a frozenset")
    };
    let mut majors: Vec<i64> = items
        .iter()
        .map(|m| match m {
            Lit::Int(n) => *n,
            _ => unreachable!("the supported majors are int"),
        })
        .collect();
    majors.sort_unstable();
    json!({
        "workflow_release": k::WORKFLOW_RELEASE,
        "protocol_version": k::PROTOCOL_VERSION,
        "supported_protocol_majors": majors,
        "supported_governing_versions": sorted_strs(k::SUPPORTED_GOVERNING_VERSIONS),
        "capabilities": {
            "operations": sorted_strs(OPERATION_NAMES),
            "dispositions": sorted_strs(k::DISPOSITIONS),
            "action_ids": sorted_strs(ACTION_IDS),
            "artifact_kinds": sorted_strs(ARTIFACT_KIND_NAMES),
            "external_result_kinds": sorted_strs(EXTERNAL_RESULT_KINDS),
            "reserved_result_kinds": sorted_strs(k::RESERVED_RESULT_KINDS),
            "error_codes": sorted_strs(&error_code_names()),
        },
    })
}

/// The keys of `ERROR_CODES`.
fn error_code_names() -> Vec<&'static str> {
    let Lit::Map(entries) = k::ERROR_CODES else {
        unreachable!("ERROR_CODES is a dict")
    };
    entries
        .iter()
        .map(|(key, _)| match key {
            Lit::Str(s) => *s,
            _ => unreachable!("the error codes are str"),
        })
        .collect()
}
