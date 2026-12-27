//! The events that `claude --output-format stream-json` prints, one JSON object in each line.

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::splitlines;

use crate::value::{loads, LoadsError, Value};

/// The objects among the lines. A line that is no JSON is skipped. One that only this port's reader
/// refuses is an error with the reader's text: it may hold a call that must be seen.
pub(crate) fn events(stdout: &[u8]) -> Result<Vec<Value>, String> {
    let text = String::from_utf8_lossy(stdout);
    let mut events = Vec::new();
    for line in splitlines(&text, false) {
        match loads(line) {
            Ok(event @ Value::Dict(_)) => events.push(event),
            Ok(_) | Err(LoadsError::Decode(_) | LoadsError::Value(_)) => {}
            Err(LoadsError::OutOfDomain(problem)) => return Err(problem),
        }
    }
    Ok(events)
}

fn is(value: &Value, key: &str, text: &str) -> bool {
    matches!(value.get(key), Some(Value::Str(found)) if found == text)
}

fn or_none(value: Option<&Value>) -> &Value {
    value.unwrap_or(&Value::None)
}

/// The blocks of this type in the messages of these events. A content that cannot be iterated is a
/// `TypeError`.
pub(super) fn blocks<'a>(
    events: &'a [Value],
    event_type: &'a str,
    block_type: &'a str,
) -> impl Iterator<Item = Result<&'a Value, WorkflowError>> {
    let of_type = events
        .iter()
        .filter(move |event| is(event, "type", event_type));
    let messages = of_type.filter_map(|event| event.get("message"));
    let contents = messages.filter(|message| matches!(message, Value::Dict(_)));
    contents.flat_map(move |message| {
        let (blocks, error) = match or_none(message.get("content")) {
            Value::List(blocks) => (&blocks[..], None),
            // Neither a character nor a key is a block.
            Value::Str(_) | Value::Dict(_) => (&[][..], None),
            other if !other.truthy() => (&[][..], None),
            other => {
                let message = format!("'{}' object is not iterable", other.type_name());
                (&[][..], Some(WorkflowError::builtin("TypeError", message)))
            }
        };
        let blocks = blocks.iter().filter(|block| is(block, "type", block_type));
        blocks.map(Ok).chain(error.map(Err))
    })
}

/// A call of the `Bash` tool.
#[derive(Clone, Debug, PartialEq)]
pub struct BashCall {
    pub id: Value,
    /// An empty object for one that is missing or empty.
    pub input: Value,
}

impl BashCall {
    /// `input.get(key)`. An input that is no object is an `AttributeError`.
    pub(super) fn argument(&self, key: &str) -> Result<Option<&Value>, WorkflowError> {
        if !matches!(self.input, Value::Dict(_)) {
            let message = format!("'{}' object has no attribute 'get'", self.input.type_name());
            return Err(WorkflowError::builtin("AttributeError", message));
        }
        Ok(self.input.get(key))
    }

    /// `str(input.get("command", ""))`
    pub(super) fn command(&self) -> Result<String, WorkflowError> {
        self.argument("command")?
            .map_or(Ok(String::new()), Value::py_str)
    }
}

/// The calls of the `Bash` tool in a stream, in order.
pub fn bash_calls(events: &[Value]) -> Result<Vec<BashCall>, WorkflowError> {
    let mut calls = Vec::new();
    for block in blocks(events, "assistant", "tool_use") {
        let block = block?;
        if is(block, "name", "Bash") {
            let input = block.get("input").filter(|input| input.truthy());
            calls.push(BashCall {
                id: or_none(block.get("id")).clone(),
                input: input.cloned().unwrap_or(Value::Dict(Vec::new())),
            });
        }
    }
    Ok(calls)
}

/// The text of the tool result that answers the call `id`.
pub fn tool_result_text(events: &[Value], id: &Value) -> Result<Option<String>, WorkflowError> {
    for block in blocks(events, "user", "tool_result") {
        let block = block?;
        if or_none(block.get("tool_use_id")) != id {
            continue;
        }
        return Ok(Some(match block.get("content") {
            Some(Value::Str(text)) => text.clone(),
            Some(Value::List(items)) => {
                let items = items.iter().filter(|item| matches!(item, Value::Dict(_)));
                let texts =
                    items.map(|item| item.get("text").map_or(Ok(String::new()), Value::py_str));
                texts.collect::<Result<Vec<_>, _>>()?.join("\n")
            }
            _ => String::new(),
        }));
    }
    Ok(None)
}

/// The tools that the first `init` event lists.
pub fn init_tools(events: &[Value]) -> Option<&Value> {
    let mut events = events.iter();
    let init = events.find(|event| is(event, "type", "system") && is(event, "subtype", "init"))?;
    init.get("tools")
        .filter(|tools| matches!(tools, Value::List(_)))
}

/// The last `result` event.
pub(super) fn last_result(events: &[Value]) -> Option<&Value> {
    events.iter().rfind(|event| is(event, "type", "result"))
}
