//! The final message of the reviewer and the verdict file that is made of it.

use std::collections::HashSet;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_str, py_strip, splitlines};

use crate::review::{LOCAL_VERDICT_SECTIONS, STATUSES};
use crate::value::Value;

/// What `Review scope:` may say.
pub const REVIEW_SCOPES: [&str; 2] = ["changes", "full"];

/// A final message that can be recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verdict {
    pub status: String,
    pub scope: Option<String>,
    /// The text from the first section on.
    pub body: String,
}

/// `value!r` of a header that may be missing.
fn repr(value: Option<&str>) -> String {
    value.map_or("None".to_owned(), py_repr_str)
}

/// Reads the final message; an error is the reason why it cannot be recorded. Before the first section
/// only one `Status:`, one `Review scope:` and blank lines are allowed, and every section of
/// [`LOCAL_VERDICT_SECTIONS`] must be there. The body stays as it is: a verdict that the Workflow would
/// refuse is not repaired.
pub fn parse_verdict(data: &[u8]) -> Result<Verdict, String> {
    let text = decode_utf8_strict(data)
        .map_err(|error| format!("the final message is not valid UTF-8 ({error})"))?;
    let lines = splitlines(&text, true);
    let is_heading = |line: &&str| line.starts_with("## ");
    let first = lines.iter().position(is_heading).unwrap_or(lines.len());
    let (header, body) = lines.split_at(first);
    let (mut status, mut scope) = (None, None);
    for line in header.iter().filter(|line| !py_strip(line).is_empty()) {
        let value = |label: &str| line.strip_prefix(label).map(py_strip);
        match (value("Status:"), value("Review scope:")) {
            (Some(value), _) if status.is_none() => status = Some(value),
            (_, Some(value)) if scope.is_none() => scope = Some(value),
            _ => {
                let start: String = line.chars().take(60).collect();
                let start = py_repr_str(&start);
                return Err(format!(
                    "the final message has {start} before its first section"
                ));
            }
        }
    }
    let Some(status) = status.filter(|status| STATUSES.contains(status)) else {
        return Err(format!(
            "the final message's Status is {}, not one of {}",
            repr(status),
            STATUSES.join(", ")
        ));
    };
    if scope.is_some_and(|scope| !REVIEW_SCOPES.contains(&scope)) {
        return Err(format!(
            "the final message's Review scope is {}, not one of {}",
            repr(scope),
            REVIEW_SCOPES.join(", ")
        ));
    }
    let headings = body.iter().filter(|line| is_heading(line));
    let headings: HashSet<&str> = headings
        .map(|line| line.trim_end_matches(['\r', '\n']))
        .collect();
    let missing: Vec<String> = LOCAL_VERDICT_SECTIONS
        .iter()
        .map(|name| format!("## {name}"))
        .filter(|heading| !headings.contains(heading.as_str()))
        .map(|heading| format!("`{heading}`"))
        .collect();
    if !missing.is_empty() {
        let missing = missing.join(", ");
        return Err(format!("the final message lacks the section(s) {missing}"));
    }
    Ok(Verdict {
        status: status.to_owned(),
        scope: scope.map(str::to_owned),
        body: format!("{}\n", body.concat().trim_end_matches('\n')),
    })
}

/// `values[key]`
pub(super) fn field<'a>(values: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    let missing = || WorkflowError::builtin("KeyError", py_repr_str(key));
    values.get(key).ok_or_else(missing)
}

/// The verdict file: the header from what the recorder's check gave, then the body. The model is named
/// only where the Workflow asks for a reviewer with a model of its own.
pub fn compose_verdict(
    values: &Value,
    verdict: &Verdict,
    model: Option<&str>,
    completed_at: &str,
) -> Result<String, WorkflowError> {
    let text = |key: &str| field(values, key)?.py_str();
    let mut lines = vec![
        "# Review Decision".to_owned(),
        String::new(),
        format!("Status: {}", verdict.status),
        format!("Reviewed bundle ID: {}", text("bundle_id")?),
        format!("Reviewed base commit: {}", text("base_commit")?),
        format!("Work item: {}", text("work_item_id")?),
        format!("Reviewed review_content_id: {}", text("review_content_id")?),
        format!("{} {}", text("revision_label")?, text("revision")?),
        format!("Reviewer role: {}", text("reviewer_role")?),
    ];
    let gate = values.get("gate");
    let distinct = gate.and_then(|gate| gate.get("requires_distinct"));
    if distinct.is_some_and(Value::truthy) {
        // A route may leave the model out, and Python then writes its `None`.
        lines.push(format!(
            "Reviewer model: openai/{}",
            model.unwrap_or("None")
        ));
    }
    lines.push(format!("Review round: {}", text("round")?));
    if let Some(scope) = &verdict.scope {
        lines.push(format!("Review scope: {scope}"));
    }
    lines.push(format!("Completed at: {completed_at}"));
    Ok(format!("{}\n\n{}", lines.join("\n"), verdict.body))
}
