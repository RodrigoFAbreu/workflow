//! The finding-disposition helpers of slice 3c-4b: `_finding_label`,
//! `assert_finding_dispositions_recorded`, `finding_dispositions_skeleton` and the
//! `--finding-dispositions` command, `_finding_dispositions_cli`.
//!
//! The report rows come from `finding_dispositions_report` (slice 3c-2); a row's `text` and
//! `raised` are whatever the hand-edited ledger holds, so the label reads them with CPython's
//! own errors.

use std::path::Path;

use serde_json::{Map, Value};

use super::dispositions::{finding_dispositions_path, finding_dispositions_report};
use super::views::plain_command_state;
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::pyfmt::conv::py_getitem;
use crate::pyfmt::dumps::{dumps_compact_sorted, dumps_indent2_sorted};
use crate::pyfmt::ops::{py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::os::path_text;
use crate::pyfmt::{py_repr_value, py_str_value, py_type_name};

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// `_finding_label(item)` (line 16740): the first line of the stored text, cut to
/// `FINDING_LABEL_LIMIT` characters (239 plus `…`).
pub fn finding_label(item: &Value) -> Result<String, WorkflowError> {
    let raised = py_subscript(item, "raised")?;
    let reference = py_getitem(raised, &Value::from(0))?;
    let text = py_subscript(item, "text")?;
    let Value::String(text) = text else {
        return Err(builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'split'", py_type_name(text)),
        ));
    };
    let mut first = text.split('\n').next().unwrap_or("").to_string();
    if first.chars().count() as i64 > c::FINDING_LABEL_LIMIT {
        let keep = (c::FINDING_LABEL_LIMIT - 1) as usize;
        first = first.chars().take(keep).collect::<String>() + "\u{2026}";
    }
    Ok(format!(
        "{} ({} {} round {}): {first}",
        py_str_value(py_subscript(item, "key")?),
        py_str_value(py_subscript(&reference, "stage")?),
        py_str_value(py_subscript(&reference, "role")?),
        py_str_value(py_subscript(&reference, "round")?),
    ))
}

/// `assert_finding_dispositions_recorded(repo_root, state, work_item_id)` (line 16752):
/// `UndispositionedFindingsError` listing every recorded finding without a disposition.
pub fn assert_finding_dispositions_recorded(
    repo_root: &str,
    state: &Value,
    work_item_id: &Value,
) -> Result<(), WorkflowError> {
    let report = finding_dispositions_report(repo_root, state, work_item_id)?;
    let missing: Vec<&Value> = report
        .iter()
        .filter(|item| matches!(item.get("disposition"), Some(Value::Null)))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut labels = Vec::new();
    for item in &missing {
        labels.push(finding_label(item)?);
    }
    let listing = labels.join("; ");
    let path = path_text(&finding_dispositions_path(work_item_id));
    Err(WorkflowError::new(
        "UndispositionedFindingsError",
        format!(
            "{} cannot be accepted -- {} recorded Optional finding(s) have no disposition: \
             {listing}. Record a disposition for each in {path} (fixed, dropped with a reason, \
             or follow-up with a link; `python3 scripts/workflow_state.py --finding-dispositions \
             {}` lists them and prints a skeleton), save the file, then run the command again",
            py_repr_value(work_item_id),
            missing.len(),
            py_str_value(work_item_id),
        ),
    ))
}

/// `finding_dispositions_skeleton(report, work_item_id)` (line 16770). A non-`str` key is
/// coerced to the text `json.dumps` writes (`DIV-NONSTR-KEYS`).
pub fn finding_dispositions_skeleton(
    report: &Value,
    work_item_id: &Value,
) -> Result<Value, WorkflowError> {
    let mut dispositions = Map::new();
    for item in py_iter(report)? {
        if !matches!(py_getitem(&item, &Value::from("disposition"))?, Value::Null) {
            continue;
        }
        let key = py_getitem(&item, &Value::from("key"))?;
        let text = match py_key(&key, Hashing::DictKey)? {
            PyKey::Str(s) => s,
            _ => match &key {
                Value::Null => "null".to_string(),
                Value::Bool(b) => b.to_string(),
                other => other.to_string(),
            },
        };
        let mut mark = Map::new();
        mark.insert("disposition".into(), Value::from("?"));
        dispositions.insert(text, Value::Object(mark));
    }
    let mut out = Map::new();
    out.insert(
        "schema_version".into(),
        Value::from(c::FINDING_DISPOSITIONS_SCHEMA_VERSION),
    );
    out.insert("work_item_id".into(), work_item_id.clone());
    out.insert("dispositions".into(), Value::Object(dispositions));
    Ok(Value::Object(out))
}

/// `_finding_dispositions_cli(repo_root, work_item_id)` (line 20288): the exit code and what the
/// command prints. Any failure is a one-line JSON error, never a traceback.
pub fn finding_dispositions_cli(repo_root: &Path, work_item_id: &Value) -> (i32, String) {
    // Python runs the skeleton and the final `json.dumps` after its `try`, so an error there is a
    // traceback; here they run inside the catch-all and would print the JSON error instead. That is
    // unobservable: the skeleton cannot raise on a report `finding_dispositions_report` built (its
    // rows hold a `str` key and a `None` or dict disposition), and the dump can only fail on a
    // nesting deeper than 127 levels, which `DIV-NESTING` already refuses on this side.
    let attempt = (|| -> Result<String, WorkflowError> {
        let state = plain_command_state(repo_root, work_item_id)?;
        let report = finding_dispositions_report(&path_text(repo_root), &state, work_item_id)?;
        let skeleton = finding_dispositions_skeleton(&Value::Array(report.clone()), work_item_id)?;
        let mut out = Map::new();
        out.insert("findings".into(), Value::Array(report));
        out.insert("skeleton".into(), skeleton);
        dumps_indent2_sorted(&Value::Object(out))
    })();
    match attempt {
        Ok(text) => (0, format!("{text}\n")),
        Err(e) => {
            let name = match e.attr("name") {
                Some(crate::errors::Attr::Str(n)) if e.class() == "_AcceptanceCliRefusal" => {
                    n.clone()
                }
                _ => e.class().to_string(),
            };
            let quote = |s: &str| dumps_compact_sorted(&Value::from(s)).unwrap_or_default();
            (
                1,
                format!(
                    "{{\"error\": {}, \"message\": {}}}\n",
                    quote(&name),
                    quote(e.message())
                ),
            )
        }
    }
}
