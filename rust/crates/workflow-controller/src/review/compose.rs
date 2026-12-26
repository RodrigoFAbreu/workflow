//! The exchange with the Codex command that composes a configuration: what it is asked, how long its
//! input stays open, and its answer.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::pyfmt::{py_strip, splitlines};
use workflow_platform::process::Interrupts;

use super::command::json_path;
use super::effective::refused;
use super::process::{answered, run_conversation, Bounds};
use super::{Result, RunResult};
use crate::functional_review::cut;
use crate::usage::{read_text_line, Line};
use crate::value::{dumps, Value};

/// The id of the request for the composed configuration.
pub(crate) const ANSWER_ID: i64 = 2;
/// How much of an output a message or a detail shows, in characters.
pub(super) const SHOWN: usize = 400;

/// `text.strip()[-400:]`
pub(crate) fn tail(text: &str) -> &str {
    let text = py_strip(text);
    let start = text.char_indices().rev().nth(SHOWN - 1);
    start.map_or(text, |(start, _)| &text[start..])
}

/// The input of the composing command, for a launch in `cwd`.
pub(crate) fn compose_requests(cwd: &Path) -> Result<String> {
    Ok(format!(
        r#"{{"id": 1, "method": "initialize", "params": {{"clientInfo": {{"name": "workflow-controller", "version": "1"}}}}}}
{{"method": "initialized"}}
{{"id": {ANSWER_ID}, "method": "config/read", "params": {{"includeLayers": true, "cwd": {}}}}}
"#,
        json_path(cwd)?
    ))
}

/// The run of the composing command, whose input stays open until it answered `config/read`.
pub fn composing_run(
    interrupts: &Interrupts,
) -> impl Fn(&[OsString], &Bounds) -> Result<RunResult> + '_ {
    |command, bounds| {
        let mut accepts = |output: &[u8]| answered(output, ANSWER_ID);
        run_conversation(command, bounds, &mut accepts, interrupts)
    }
}

/// The answer to `config/read` in the output of the composing command.
pub(crate) fn read_composed(done: &RunResult) -> Result<Value> {
    let refused = |message: &str, value: &str| {
        let evidence = vec![("value", Value::Str(value.to_owned()))];
        Err(refused(message.to_owned(), evidence))
    };
    let stderr = String::from_utf8_lossy(&done.stderr);
    if done.timed_out || done.exit_code != Some(0) {
        return refused("the composing command did not run", tail(&stderr));
    }
    let wanted = Value::int(ANSWER_ID);
    for line in splitlines(&String::from_utf8_lossy(&done.stdout), false) {
        let (message, is_exact) = match read_text_line(line) {
            Line::Json(message) => (message, true),
            Line::Repaired(message) => (message, false),
            Line::TooDeep | Line::NotJson => continue,
        };
        if message.get("id") != Some(&wanted) {
            continue;
        }
        return match message.get("result") {
            Some(composed @ Value::Dict(_)) if is_exact => Ok(composed.clone()),
            // Two of its names could have become one.
            Some(Value::Dict(_)) => {
                refused("the composed configuration holds a lone surrogate", "")
            }
            _ => {
                let error = dumps(message.get("error").unwrap_or(&Value::None))?;
                let message = "the composing command answered config/read with an error";
                refused(message, cut(&error, SHOWN))
            }
        };
    }
    let message = "the composing command printed no config/read answer";
    refused(message, tail(&stderr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_counts_characters_after_the_strip() {
        assert_eq!(tail(" \n a \u{3000}"), "a");
        let long = format!("x{}", "é".repeat(400));
        assert_eq!(tail(&long), "é".repeat(400));
        assert_eq!(tail(&long[1..]), &long[1..]);
        assert_eq!(tail(""), "");
    }
}
