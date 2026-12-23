//! `json.dumps` for the forms the Controller uses.

use workflow_core::errors::WorkflowError;

use super::Value;
use crate::pynum;

/// The keyword arguments of `json.dumps`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DumpOptions {
    /// `sort_keys=True`: by code point.
    pub sort_keys: bool,
    /// `indent=N`.
    pub indent: Option<usize>,
    /// `separators=(",", ":")` instead of the default.
    pub compact: bool,
    /// `ensure_ascii`, true by default.
    pub ensure_ascii: bool,
}

impl DumpOptions {
    /// `json.dumps(value)`
    pub const DEFAULT: Self = DumpOptions {
        sort_keys: false,
        indent: None,
        compact: false,
        ensure_ascii: true,
    };
    /// `json.dumps(value, sort_keys=True)`
    pub const SORTED: Self = DumpOptions {
        sort_keys: true,
        ..Self::DEFAULT
    };
    /// `json.dumps(value, sort_keys=True, separators=(",", ":"))`
    pub const COMPACT_SORTED: Self = DumpOptions {
        compact: true,
        ..Self::SORTED
    };
    /// `json.dumps(value, indent=2)`
    pub const INDENT2: Self = DumpOptions {
        indent: Some(2),
        ..Self::DEFAULT
    };
    /// `json.dumps(value, indent=2, sort_keys=True)`
    pub const INDENT2_SORTED: Self = DumpOptions {
        indent: Some(2),
        ..Self::SORTED
    };
}

impl Default for DumpOptions {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// `json.dumps(value)`.
pub fn dumps(value: &Value) -> Result<String, WorkflowError> {
    dumps_with(value, &DumpOptions::DEFAULT)
}

/// `json.dumps(value, **options)`. A `ValueError` for an integer over the 4300-digit limit, a
/// `TypeError` for a TOML date or time.
pub fn dumps_with(value: &Value, options: &DumpOptions) -> Result<String, WorkflowError> {
    let mut out = String::new();
    write(&mut out, value, options, 0)?;
    Ok(out)
}

fn write(
    out: &mut String,
    value: &Value,
    options: &DumpOptions,
    level: usize,
) -> Result<(), WorkflowError> {
    match value {
        Value::None => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Int(n) => out.push_str(pynum::int_text(n)?),
        Value::Float(x) if x.is_nan() => out.push_str("NaN"),
        Value::Float(x) if x.is_infinite() => {
            out.push_str(if *x > 0.0 { "Infinity" } else { "-Infinity" })
        }
        Value::Float(x) => out.push_str(&pynum::float_repr(*x)),
        Value::Str(s) => write_str(out, s, options.ensure_ascii),
        Value::List(items) if items.is_empty() => out.push_str("[]"),
        Value::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                separate(out, i, options, level + 1);
                write(out, item, options, level + 1)?;
            }
            newline(out, options, level);
            out.push(']');
        }
        Value::Dict(items) if items.is_empty() => out.push_str("{}"),
        Value::Dict(items) => {
            let mut order: Vec<&(String, Value)> = items.iter().collect();
            if options.sort_keys {
                // The byte order of UTF-8 is the code point order.
                order.sort_by(|a, b| a.0.cmp(&b.0));
            }
            out.push('{');
            for (i, (key, item)) in order.into_iter().enumerate() {
                separate(out, i, options, level + 1);
                write_str(out, key, options.ensure_ascii);
                out.push_str(if options.compact { ":" } else { ": " });
                write(out, item, options, level + 1)?;
            }
            newline(out, options, level);
            out.push('}');
        }
        Value::Temporal(_) => {
            return Err(WorkflowError::builtin(
                "TypeError",
                format!(
                    "Object of type {} is not JSON serializable",
                    value.type_name()
                ),
            ))
        }
    }
    Ok(())
}

/// What stands before item `index`: the separator (but for the first) and the line break.
fn separate(out: &mut String, index: usize, options: &DumpOptions, level: usize) {
    if index > 0 {
        // With an indent, Python's default item separator has no blank.
        out.push_str(if options.compact || options.indent.is_some() {
            ","
        } else {
            ", "
        });
    }
    newline(out, options, level);
}

fn newline(out: &mut String, options: &DumpOptions, level: usize) {
    if let Some(indent) = options.indent {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', indent * level));
    }
}

fn write_str(out: &mut String, text: &str, ensure_ascii: bool) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c < ' ' || (ensure_ascii && c > '~') => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::super::{loads, Temporal};
    use super::*;

    #[test]
    fn the_forms() {
        let v = loads(r#"{"b": [1, -0.0, 1e16, NaN, -Infinity], "a": {}, "é": "\u007f"}"#).unwrap();
        assert_eq!(
            dumps(&v).unwrap(),
            r#"{"b": [1, -0.0, 1e+16, NaN, -Infinity], "a": {}, "\u00e9": "\u007f"}"#
        );
        let raw = DumpOptions {
            ensure_ascii: false,
            ..DumpOptions::COMPACT_SORTED
        };
        assert_eq!(
            dumps_with(&v, &raw).unwrap(),
            "{\"a\":{},\"b\":[1,-0.0,1e+16,NaN,-Infinity],\"é\":\"\u{7f}\"}"
        );
        let small = loads(r#"{"b": [1, []], "a": 2}"#).unwrap();
        assert_eq!(
            dumps_with(&small, &DumpOptions::INDENT2_SORTED).unwrap(),
            "{\n  \"a\": 2,\n  \"b\": [\n    1,\n    []\n  ]\n}"
        );
    }

    #[test]
    fn refusals() {
        let e = dumps(&Value::Int("9".repeat(4301))).unwrap_err();
        assert_eq!(e.class(), "ValueError");
        let date = Value::Temporal(Temporal::Date {
            year: 2024,
            month: 1,
            day: 2,
        });
        let e = dumps(&date).unwrap_err();
        assert_eq!(
            (e.class(), e.message()),
            ("TypeError", "Object of type date is not JSON serializable")
        );
    }
}
