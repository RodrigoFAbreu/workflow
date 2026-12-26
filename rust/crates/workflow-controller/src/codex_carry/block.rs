//! The `codex_carry` block of a job's record. A record that is read back may hold any value in any field.

use workflow_core::errors::WorkflowError;

use super::{string, CarrySet, CarryStop, Result};
use crate::pynum::Num;
use crate::review;
use crate::usage::index;
use crate::value::Value;

/// The stages of a block, in order.
pub const STAGES_IN_ORDER: [&str; 5] = [PREPARING, CARRIED_IN, WORKER_RAN, OUT, DONE];
pub(super) const PREPARING: &str = "preparing";
pub(super) const CARRIED_IN: &str = "carried_in";
pub(super) const WORKER_RAN: &str = "worker_ran";
pub(super) const OUT: &str = "out";
pub(super) const DONE: &str = "done";

/// Stores the block in the job's record. The block has the new stage already; when this fails, the carry
/// ends.
pub type Persist<'a> = dyn FnMut(&Value) -> review::Result<()> + 'a;

/// The block before anything is made: the set, the commit before the job and the one to clone.
pub fn start_block(set: &CarrySet, pre_step_head: &str, base_commit: &str) -> Value {
    let empty = || Value::Dict(Vec::new());
    let fields = vec![
        ("role", string(set.role.as_str())),
        ("work_item_id", string(set.work_item_id.as_str())),
        ("stage", string(PREPARING)),
        ("pre_step_head", string(pre_step_head)),
        ("base_commit", string(base_commit)),
        ("set", set.to_value()),
        ("members", empty()),
        ("in_digests", empty()),
        ("intent_to_add", Value::List(Vec::new())),
        ("managed", empty()),
        ("writes", empty()),
    ];
    Value::Dict(crate::runtime::evidence(fields))
}

/// `block[key] = value`; a key that is there keeps its place.
pub(super) fn put(block: &mut Value, key: &str, value: Value) {
    if let Value::Dict(items) = block {
        crate::workflow_contract::set(items, key, value);
    }
}

/// Moves the block to a stage and stores it.
pub(super) fn advance(
    block: &mut Value,
    persist: &mut Persist,
    stage: &str,
    fields: Vec<(&str, Value)>,
) -> Result<()> {
    put(block, "stage", string(stage));
    for (key, value) in fields {
        put(block, key, value);
    }
    Ok(persist(block)?)
}

/// Records that the worker has ended. A block that is past that stage, or not yet carried in, is left
/// alone.
pub fn mark_worker_ran(block: &mut Value, persist: &mut Persist) -> Result<()> {
    if is_text(index(block, "stage")?, CARRIED_IN) {
        advance(block, persist, WORKER_RAN, Vec::new())?;
    }
    Ok(())
}

pub(super) fn is_text(value: &Value, wanted: &str) -> bool {
    matches!(value, Value::Str(text) if text == wanted)
}

fn no_attribute(value: &Value, name: &str) -> CarryStop {
    let message = format!("'{}' object has no attribute '{name}'", value.type_name());
    WorkflowError::builtin("AttributeError", message).into()
}

pub(super) fn type_error(message: impl Into<String>) -> CarryStop {
    WorkflowError::builtin("TypeError", message).into()
}

/// `value.get(key)`, `None` when the key is absent.
pub(super) fn get<'a>(value: &'a Value, key: &str) -> Result<&'a Value> {
    match value {
        Value::Dict(_) => Ok(value.get(key).unwrap_or(&Value::None)),
        _ => Err(no_attribute(value, "get")),
    }
}

/// `value.items()`
pub(super) fn items(value: &Value) -> Result<&[(String, Value)]> {
    match value {
        Value::Dict(items) => Ok(items),
        _ => Err(no_attribute(value, "items")),
    }
}

/// `list(value)`
pub(super) fn elements(value: &Value) -> Result<Vec<Value>> {
    match value {
        Value::List(items) => Ok(items.clone()),
        Value::Dict(items) => Ok(items.iter().map(|(key, _)| string(key.as_str())).collect()),
        Value::Str(text) => Ok(text.chars().map(string).collect()),
        _ => {
            let message = format!("'{}' object is not iterable", value.type_name());
            Err(type_error(message))
        }
    }
}

/// The keys of a recorded table of paths.
pub(super) fn paths(value: &Value) -> Result<Vec<String>> {
    let elements = elements(value)?.into_iter();
    let paths = elements.map(|element| match element {
        Value::Str(path) => Ok(path),
        other => Err(no_attribute(&other, "startswith")),
    });
    paths.collect()
}

/// `sorted(value)`
pub(super) fn sorted_elements(value: &Value) -> Result<Vec<Value>> {
    let mut items = elements(value)?;
    let is_str = |value: &Value| matches!(value, Value::Str(_));
    let is_number = |value: &Value| Num::from_value(value).is_some();
    let is_comparable =
        |a: &Value, b: &Value| (is_str(a) && is_str(b)) || (is_number(a) && is_number(b));
    if let Some(pair) = items
        .windows(2)
        .find(|pair| !is_comparable(&pair[0], &pair[1]))
    {
        let message = format!(
            "'<' not supported between instances of '{}' and '{}'",
            pair[1].type_name(),
            pair[0].type_name()
        );
        return Err(type_error(message));
    }
    items.sort_by(|a, b| match (a, b) {
        (Value::Str(a), Value::Str(b)) => a.cmp(b),
        _ => Num::from_value(a)
            .zip(Num::from_value(b))
            .and_then(|(a, b)| a.compare(&b))
            .unwrap_or(std::cmp::Ordering::Equal),
    });
    Ok(items)
}

/// The `clone` part of the block, as the recovery needs it.
pub(super) struct Clone<'a> {
    pub path: std::path::PathBuf,
    pub guard: &'a Value,
}

pub(super) fn recorded_clone(block: &Value) -> Result<Clone<'_>> {
    use workflow_core::pyfmt::os::py_normalize;

    let clone = index(block, "clone")?;
    let path = index(clone, "path")?;
    let Value::Str(path) = path else {
        return Err(type_error(format!(
            "argument should be a str or an os.PathLike object where __fspath__ returns a str, not '{}'",
            path.type_name()
        )));
    };
    index(clone, "branch")?;
    index(clone, "base")?;
    Ok(Clone {
        path: py_normalize(path.as_ref()),
        guard: index(clone, "guard")?,
    })
}
