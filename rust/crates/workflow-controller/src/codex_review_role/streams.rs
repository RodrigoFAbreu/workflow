//! A worker's result without the final message, which is the verdict: the verdict file is its only copy.

use std::collections::HashSet;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::{py_strip, splitlines};

use crate::codex_worker::SUBTYPE_EXIT;
use crate::review::compose::tail;
use crate::value::Value;
use crate::worker::WorkerResult;
use crate::workflow_contract::set;

fn empty() -> Value {
    Value::Str(String::new())
}

fn without_result(result: &WorkerResult) -> WorkerResult {
    let mut result = result.clone();
    for (name, value) in &mut result.fields {
        if *name == "result" {
            *value = empty();
        }
    }
    result
}

/// `result` without any text that could hold an armoured key.
pub(super) fn emptied(result: &WorkerResult) -> WorkerResult {
    let mut result = without_result(result);
    let mut diagnosis = match result.stream_diagnosis.take() {
        Some(Value::Dict(diagnosis)) => diagnosis,
        _ => Vec::new(),
    };
    set(&mut diagnosis, "detail", empty());
    result.stream_diagnosis = Some(Value::Dict(diagnosis));
    result.stdout.clear();
    result.stderr.clear();
    result
}

/// `result` without its final message, for the job's record.
pub fn without_message(result: &WorkerResult) -> Result<WorkerResult, WorkflowError> {
    let mut kept = without_result(result);
    if let Some(Value::Dict(diagnosis)) = &mut kept.stream_diagnosis {
        let detail = detail_without_message(result, diagnosis)?;
        set(diagnosis, "detail", Value::Str(detail));
    }
    Ok(kept)
}

/// The detail of the diagnosis without the message. The detail of a non-zero exit is the end of the two
/// streams, and the cut can fall inside a line of the message; so it is made again from the streams
/// without the message. Any other detail loses the lines that are lines of the message.
fn detail_without_message(
    result: &WorkerResult,
    diagnosis: &[(String, Value)],
) -> Result<String, WorkflowError> {
    let field = |key: &str| diagnosis.iter().find(|(name, _)| name == key);
    let detail = match field("detail") {
        Some((_, detail)) if detail.truthy() => detail.py_str()?,
        _ => String::new(),
    };
    let is_exit = matches!(field("subtype"), Some((_, Value::Str(name))) if name == SUBTYPE_EXIT);
    let has_failed = result.returncode.is_some_and(|code| code != 0);
    let is_of_streams = || detail == tail(&format!("{}{}", result.stdout, result.stderr));
    if !is_exit && !(has_failed && is_of_streams()) {
        return Ok(without_lines_of(&result.stdout, &detail));
    }
    let (_, stderr) = without_message_streams(result);
    let detail = tail(&stderr);
    if !detail.is_empty() {
        return Ok(detail.to_owned());
    }
    let code = result.returncode;
    let code = code.map_or("None".to_owned(), |code| code.to_string());
    Ok(format!("codex exec exited {code}"))
}

/// `text` without the lines that `message` has too, spaces at the ends aside.
fn without_lines_of(message: &str, text: &str) -> String {
    let message = splitlines(message, false).into_iter().map(py_strip);
    let message: HashSet<&str> = message.filter(|line| !line.is_empty()).collect();
    let mut lines = splitlines(text, true);
    lines.retain(|line| !message.contains(py_strip(line)));
    lines.concat()
}

/// The texts of the job's two stream files. Codex prints the final message alone on standard output and
/// again in what it writes to standard error, so the first is empty and the second loses each line of the
/// message.
pub fn without_message_streams(result: &WorkerResult) -> (String, String) {
    let stderr = without_lines_of(&result.stdout, &result.stderr);
    (String::new(), stderr)
}
