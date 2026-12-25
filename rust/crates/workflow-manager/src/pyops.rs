//! What Python's operators do with a JSON value of an unexpected type. The Manager reads its
//! documents without checking them first, so these exceptions are part of its behaviour.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::py_repr_str;
use workflow_pyvalue::pynum::Num;
use workflow_pyvalue::value::{dict_from_pairs, Value};

pub(crate) fn type_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("TypeError", message)
}

/// `value[key]`.
pub(crate) fn subscript<'a>(value: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    match value {
        Value::Dict(_) => value.get(key).ok_or_else(|| key_error(key)),
        Value::List(_) => Err(type_error(
            "list indices must be integers or slices, not str",
        )),
        Value::Str(_) => Err(type_error("string indices must be integers, not 'str'")),
        _ => Err(type_error(format!(
            "'{}' object is not subscriptable",
            value.type_name()
        ))),
    }
}

/// `str()` of a `KeyError` is the repr of the key.
pub(crate) fn key_error(key: &str) -> WorkflowError {
    WorkflowError::builtin("KeyError", py_repr_str(key))
}

/// The items `for item in value` gives, or `None` when the value is not iterable.
fn items(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::List(items) => Some(items.clone()),
        Value::Str(text) => Some(text.chars().map(|c| Value::Str(c.to_string())).collect()),
        Value::Dict(items) => Some(items.iter().map(|(k, _)| Value::Str(k.clone())).collect()),
        _ => None,
    }
}

/// `list(value)`.
pub(crate) fn iterate(value: &Value) -> Result<Vec<Value>, WorkflowError> {
    items(value).ok_or_else(|| not_iterable(value.type_name()))
}

fn not_iterable(type_name: &str) -> WorkflowError {
    type_error(format!("'{type_name}' object is not iterable"))
}

/// Refuses what cannot be a dict key.
pub(crate) fn require_hashable(key: &Value) -> Result<(), WorkflowError> {
    match key {
        Value::List(_) | Value::Dict(_) => {
            let name = key.type_name();
            Err(type_error(format!(
                "cannot use '{name}' as a dict key (unhashable type: '{name}')"
            )))
        }
        _ => Ok(()),
    }
}

/// `bool(value)`.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::None => false,
        Value::Bool(b) => *b,
        Value::Int(digits) => digits != "0",
        Value::Float(number) => *number != 0.0,
        Value::Str(text) => !text.is_empty(),
        Value::List(items) => !items.is_empty(),
        Value::Dict(items) => !items.is_empty(),
        Value::Temporal(_) => true,
    }
}

/// `str(value)`.
pub(crate) fn text(value: &Value) -> Result<String, WorkflowError> {
    match value {
        Value::Str(text) => Ok(text.clone()),
        _ => value.py_repr(),
    }
}

/// `list(a + b)`.
pub(crate) fn concatenated(a: &Value, b: &Value) -> Result<Vec<Value>, WorkflowError> {
    match (a, b) {
        (Value::List(_), Value::List(_)) | (Value::Str(_), Value::Str(_)) => {
            let mut joined = iterate(a)?;
            joined.extend(iterate(b)?);
            return Ok(joined);
        }
        (Value::List(_) | Value::Str(_), _) => {
            let name = a.type_name();
            return Err(type_error(format!(
                "can only concatenate {name} (not \"{}\") to {name}",
                b.type_name()
            )));
        }
        _ => {}
    }
    match (Num::from_value(a), Num::from_value(b)) {
        (Some(x), Some(y)) => {
            x.add(&y)?;
            let float = matches!((a, b), (Value::Float(_), _) | (_, Value::Float(_)));
            Err(not_iterable(if float { "float" } else { "int" }))
        }
        _ => Err(type_error(format!(
            "unsupported operand type(s) for +: '{}' and '{}'",
            a.type_name(),
            b.type_name()
        ))),
    }
}

/// `dict(value)`: a copy of a dict, or a dict of the pairs in a list. Python also takes a number,
/// a boolean or null as a key; a [`Value`] has no such key, so that is refused (D-007).
pub(crate) fn dict_of(value: &Value) -> Result<Vec<(String, Value)>, WorkflowError> {
    if let Value::Dict(items) = value {
        return Ok(items.clone());
    }
    let mut pairs = Vec::new();
    for (index, element) in iterate(value)?.iter().enumerate() {
        let parts = items(element).ok_or_else(|| type_error("object is not iterable"))?;
        let [key, item] = parts.as_slice() else {
            return Err(WorkflowError::builtin(
                "ValueError",
                format!(
                    "dictionary update sequence element #{index} has length {}; 2 is required",
                    parts.len()
                ),
            ));
        };
        require_hashable(key)?;
        let Value::Str(key) = key else {
            return Err(WorkflowError::domain_refusal(
                "D-007",
                format!("a key of type {} is not supported", key.type_name()),
            ));
        };
        pairs.push((key.clone(), item.clone()));
    }
    match dict_from_pairs(pairs) {
        Value::Dict(items) => Ok(items),
        _ => unreachable!("dict_from_pairs makes a dict"),
    }
}

/// `shlex.quote(text)`
pub(crate) fn shell_quoted(text: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"%+,-./:=@_".contains(&b);
    if !text.is_empty() && text.bytes().all(safe) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// `Popen.returncode`: the exit status, or minus the signal that ended the program.
pub(crate) fn returncode(status: ExitStatus) -> i32 {
    let signal = || -status.signal().unwrap_or(1);
    status.code().unwrap_or_else(signal)
}
