//! Port of `workflow_manager/retention.py`: the retention report of a repository.

use workflow_pyvalue::value::Value;

pub const PROGRAM: &str = "workflow-manager";
/// Characters of a refused value echoed.
pub const SHOWN_LIMIT: usize = 40;

/// A value echoed in a refusal: its `repr`, which escapes every control character, cut to
/// [`SHOWN_LIMIT`] characters with the value's own length. A string counts its characters, any
/// other value those of its printed form.
pub fn shown(value: &Value) -> String {
    // The one error is an integer over the digit limit, which no reader lets through.
    let Ok(text) = value.py_repr() else {
        return "<value>".to_owned();
    };
    let Some((cut, _)) = text.char_indices().nth(SHOWN_LIMIT) else {
        return text;
    };
    let counted = match value {
        Value::Str(own) => own,
        _ => &text,
    };
    format!(
        "{}... ({} characters)",
        &text[..cut],
        counted.chars().count()
    )
}
