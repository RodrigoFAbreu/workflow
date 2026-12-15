use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use crate::errors::WorkflowError;
use crate::pure_state::backlog_decl::{path_problem, DETAIL_PREFIX};
use crate::pyfmt::ops::{py_get, py_iter, py_subscript, PyDict, PySet};
use crate::pyfmt::{py_eq, py_str_value, py_type_name};

use super::{
    dependencies, matches_name, parser::line_number, valid_release, BacklogError, Violation,
    STATUSES,
};

fn detail_problem(root: &Path, rel: Option<&str>) -> Option<String> {
    let Some(rel) = rel.filter(|rel| !rel.is_empty()) else {
        return Some("`detail` is empty".into());
    };
    if !rel
        .strip_suffix('\n')
        .unwrap_or(rel)
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
        || rel == "\n"
    {
        return Some("`detail` may contain only letters, digits and `. _ / -`".into());
    }
    if let Some(problem) = path_problem(root, Some(rel)) {
        return Some(format!("`detail`: {problem}"));
    }
    if !rel.starts_with(DETAIL_PREFIX) || rel.len() == DETAIL_PREFIX.len() {
        return Some(format!("`detail` must be a file under `{DETAIL_PREFIX}`"));
    }
    match fs::symlink_metadata(root.join(rel)) {
        Err(_) => Some(format!("`detail` file `{rel}` does not exist")),
        Ok(meta) if !meta.is_file() => Some(format!("`detail` `{rel}` is not a regular file")),
        Ok(_) => None,
    }
}

/// Iterative DFS, with roots in document order and edges in dependency order.
/// Later occurrences of the same ID replace its edges.
fn find_cycle(items: &[Value]) -> Result<Option<Vec<String>>, WorkflowError> {
    let mut graph = serde_json::Map::new();
    for item in items {
        if let Some(id) = py_get(item, "id")?.and_then(Value::as_str) {
            let deps = dependencies(item)?;
            graph.insert(id.to_owned(), Value::Array(deps));
        }
    }

    let mut state = HashMap::new();
    let mut frames = Vec::new();
    for root in graph.keys().map(String::as_str) {
        if state.contains_key(root) {
            continue;
        }
        state.insert(root, true);
        frames.push((root, super::array(&graph[root]).iter()));
        while let Some((node, deps)) = frames.last_mut() {
            if let Some(dep) = deps.next() {
                let Some(dep) = dep.as_str().filter(|dep| graph.contains_key(*dep)) else {
                    continue;
                };
                match state.get(dep) {
                    Some(true) => {
                        let start = frames
                            .iter()
                            .position(|(id, _)| *id == dep)
                            .expect("active node is in the stack");
                        let mut cycle: Vec<_> = frames[start..]
                            .iter()
                            .map(|(id, _)| (*id).to_owned())
                            .collect();
                        cycle.push(dep.to_owned());
                        return Ok(Some(cycle));
                    }
                    Some(false) => {}
                    None => {
                        state.insert(dep, true);
                        frames.push((dep, super::array(&graph[dep]).iter()));
                    }
                }
            } else {
                state.insert(*node, false);
                frames.pop();
            }
        }
    }
    Ok(None)
}

fn regex_arg(value: &Value) -> Result<&str, WorkflowError> {
    value.as_str().ok_or_else(|| {
        WorkflowError::builtin(
            "TypeError",
            format!(
                "expected string or bytes-like object, got '{}'",
                py_type_name(value)
            ),
        )
    })
}

fn title_len(value: &Value) -> Result<usize, WorkflowError> {
    match value {
        Value::String(s) => Ok(s.chars().count()),
        Value::Array(a) => Ok(a.len()),
        Value::Object(o) => Ok(o.len()),
        _ => Err(WorkflowError::builtin(
            "TypeError",
            format!("object of type '{}' has no len()", py_type_name(value)),
        )),
    }
}

fn number_in_range(value: &Value, max: u64) -> Result<bool, WorkflowError> {
    // The JSON reader rejects floats before this point (DIV-FLOAT).
    match crate::pyfmt::py_int(value) {
        Some((negative, digits)) => {
            Ok(!negative && digits.parse::<u64>().is_ok_and(|n| (1..=max).contains(&n)))
        }
        None => Err(WorkflowError::builtin(
            "TypeError",
            format!(
                "'<=' not supported between instances of 'int' and '{}'",
                py_type_name(value)
            ),
        )),
    }
}

fn default_list(value: &Value, key: &str) -> Result<Vec<Value>, WorkflowError> {
    py_get(value, key)?
        .map(py_iter)
        .unwrap_or_else(|| Ok(Vec::new()))
}

pub(super) fn violations(
    data: &Value,
    lines: &Value,
    root: &Path,
) -> Result<Vec<Violation>, WorkflowError> {
    let mut found = Vec::new();
    let mut add = |line, what| found.push((line, what));
    let item_lines = default_list(lines, "item")?;
    if !py_eq(py_get(data, "version")?.unwrap_or(&Value::Null), &json!(1)) {
        add(line_number(&lines["version"]), "`version` must be 1".into());
    }
    let items = default_list(data, "items")?;
    let mut ids = HashMap::new();
    let mut orders = PyDict::new();
    for (item, il) in items.iter().zip(&item_lines) {
        let start = line_number(py_subscript(il, "_item")?);
        let at = |key| il.get(key).map_or(start, line_number);
        for required in ["id", "title", "status", "order"] {
            if !crate::pyfmt::ops::py_contains_str(item, required)? {
                add(start, format!("the item has no `{required}`"));
            }
        }
        if let Some(value) = py_get(item, "id")?.filter(|v| !v.is_null()) {
            let id = regex_arg(value)?;
            if !matches_name(
                id,
                64,
                |b| b.is_ascii_lowercase() || b.is_ascii_digit(),
                |b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'),
            ) {
                add(
                    at("id"),
                    format!("`id` `{id}` must match ^[a-z0-9][a-z0-9_-]{{0,63}}$"),
                );
            } else if let Some(first) = ids.get(id) {
                add(at("id"), format!("`id` `{id}` repeats line {first}"));
            } else {
                ids.insert(id, at("id"));
            }
        }
        if let Some(title) = item.get("title").filter(|v| !v.is_null()) {
            if !(1..=200).contains(&title_len(title)?) {
                add(at("title"), "`title` must be 1 to 200 characters".into());
            }
        }
        let status = &item["status"];
        if !status.is_null() && !status.as_str().is_some_and(|s| STATUSES.contains(&s)) {
            add(
                at("status"),
                format!("`status` must be one of {}", STATUSES.join(", ")),
            );
        }
        if let Some(order) = item.get("order").filter(|v| !v.is_null()) {
            if !number_in_range(order, 999999)? {
                add(at("order"), "`order` must be 1 to 999999".into());
            } else if let Some(first) = orders.get(order)? {
                add(
                    at("order"),
                    format!("`order` {} repeats line {first}", py_str_value(order)),
                );
            } else {
                orders.insert(order, at("order"))?;
            }
        }
        if let Some(size) = item.get("size").filter(|v| !v.is_null()) {
            if !number_in_range(size, 99)? {
                add(at("size"), "`size` must be 1 to 99".into());
            }
        }
        if let Some(detail) = item.get("detail") {
            if let Some(problem) = detail_problem(root, detail.as_str()) {
                add(at("detail"), problem);
            }
        }
        if let Some(release) = item.get("release") {
            if status != "done" {
                add(
                    at("release"),
                    "`release` is only allowed on a `done` item".into(),
                );
            }
            if !valid_release(regex_arg(release)?) {
                add(at("release"), "`release` must be 1 to 40 characters from [A-Za-z0-9._+-], starting alphanumeric".into());
            }
        }
    }

    for (item, il) in items.iter().zip(&item_lines) {
        let mut seen = PySet::new();
        for dep in dependencies(item)? {
            let start = py_subscript(il, "_item")?;
            let line = line_number(il.get("depends_on").unwrap_or(start));
            let label = py_str_value(&dep);
            if py_eq(&dep, &item["id"]) {
                add(line, format!("`{label}` depends on itself"));
            } else {
                crate::pyfmt::ops::py_key(&dep, crate::pyfmt::ops::Hashing::DictKey)?;
                if !dep.as_str().is_some_and(|id| ids.contains_key(id)) {
                    add(
                        line,
                        format!("`depends_on` names `{label}`, which is not an item"),
                    );
                }
            }
            if !seen.add(&dep)? {
                add(line, format!("`depends_on` lists `{label}` twice"));
            }
        }
    }

    if let Some(cycle) = find_cycle(&items)? {
        let first = items
            .iter()
            .zip(&item_lines)
            .find(|(it, _)| it["id"] == cycle[0])
            .map(|(_, il)| il);
        let line = first
            .and_then(|il| il.get("depends_on").or_else(|| il.get("_item")))
            .map_or(1, line_number);
        add(line, format!("dependency cycle: {}", cycle.join(" -> ")));
    }
    found.sort_by_key(|(line, _)| *line);
    Ok(found)
}

pub fn validate_backlog(data: &Value, lines: &Value, root: &Path) -> Result<(), WorkflowError> {
    let found = violations(data, lines, root)?;
    if found.is_empty() {
        return Ok(());
    }
    Err(BacklogError::from_violations(found, None).into())
}
