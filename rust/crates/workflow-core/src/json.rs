//! Canonical JSON of the state file (port step 1; decisions D-005 to D-008).
//!
//! The reader is `serde_json` (features `preserve_order`, `arbitrary_precision`)
//! plus a validation walk; the writer is our own and reproduces Python's
//! `json.dumps(value, indent=2, ensure_ascii=False) + "\n"` byte for byte.
//!
//! Deliberate divergences from Python, all outside the parity domain (D-007):
//! - a number with `.`, `e` or `E` (a float) is refused, at read and at write;
//! - a lone UTF-16 surrogate escape is refused at read time (D-006); Python
//!   accepts it on read and fails only on write;
//! - nesting deeper than serde_json's recursion limit (127 containers deep) is refused with
//!   `NestingTooDeep`, where Python's limit is its recursion limit (about 1000).

use std::fmt;

use serde_json::Value;

/// CPython's `sys.get_int_max_str_digits()` default.
pub const MAX_INT_DIGITS: usize = 4300;

/// The deepest container nesting serde_json accepts (its limit of 128 counts
/// the scalar level: 127 nested containers parse, 128 are refused).
pub const MAX_NESTING: usize = 127;

/// Why a state file could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonError {
    /// The input is not valid UTF-8.
    InvalidUtf8(String),
    /// A lone UTF-16 surrogate escape such as `"\ud800"` (D-006).
    LoneSurrogate(String),
    /// Any other syntax error, with serde_json's text.
    Syntax(String),
    /// A number with a fraction or an exponent; the text is serde_json's
    /// normalised spelling of the token (`1e5` is shown as `1e+5`), not the input's.
    FloatRefused(String),
    /// An integer with more digits than CPython's int-string limit.
    IntegerTooLarge(usize),
    /// The write-side counterpart: Python's `str(int)` fails without the digit count.
    IntegerTooLargeToWrite,
    /// Nesting deeper than serde_json's recursion limit.
    NestingTooDeep,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::InvalidUtf8(m) => write!(f, "state is not valid UTF-8: {m}"),
            JsonError::LoneSurrogate(m) => write!(
                f,
                "state holds a lone UTF-16 surrogate escape, refused at read time (D-006): {m}"
            ),
            JsonError::Syntax(m) => write!(f, "invalid JSON: {m}"),
            JsonError::FloatRefused(t) => {
                write!(f, "floating-point number {t} is outside the parity domain (D-007), refused")
            }
            // What Python 3.14's `json.dumps`/`str(int)` raises (checked with python3).
            JsonError::IntegerTooLargeToWrite => write!(
                f,
                "Exceeds the limit ({MAX_INT_DIGITS} digits) for integer string conversion; use sys.set_int_max_str_digits() to increase the limit"
            ),
            JsonError::NestingTooDeep => {
                write!(f, "the state nests deeper than {MAX_NESTING} levels, refused")
            }
            // Python 3.14's `ValueError` text, verbatim.
            JsonError::IntegerTooLarge(n) => write!(
                f,
                "Exceeds the limit ({MAX_INT_DIGITS} digits) for integer string conversion: value has {n} digits; use sys.set_int_max_str_digits() to increase the limit"
            ),
        }
    }
}

impl std::error::Error for JsonError {}

/// Read state bytes: UTF-8 check, serde_json parse, then refuse floats and
/// integers over the digit limit anywhere in the tree.
pub fn parse_state(bytes: &[u8]) -> Result<Value, JsonError> {
    let text = std::str::from_utf8(bytes).map_err(|e| JsonError::InvalidUtf8(e.to_string()))?;
    let value: Value = serde_json::from_str(text).map_err(|e| {
        let m = e.to_string();
        if m.contains("recursion limit") {
            return JsonError::NestingTooDeep;
        }
        if (m.contains("surrogate") || m.contains("hex escape")) && has_lone_surrogate(text) {
            JsonError::LoneSurrogate(m)
        } else {
            JsonError::Syntax(m)
        }
    })?;
    validate(&value)?;
    Ok(value)
}

/// Whether the text holds a `\uD800`..`\uDFFF` escape that is not half of a
/// valid pair. Only called after serde_json refused the text over a hex escape.
fn has_lone_surrogate(text: &str) -> bool {
    let b = text.as_bytes();
    let hex = |i: usize| -> Option<u32> {
        let h = std::str::from_utf8(b.get(i..i + 4)?).ok()?;
        u32::from_str_radix(h, 16).ok()
    };
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        if b.get(i + 1) == Some(&b'u') {
            match hex(i + 2) {
                Some(0xD800..=0xDBFF) => {
                    let low = b.get(i + 6) == Some(&b'\\')
                        && b.get(i + 7) == Some(&b'u')
                        && matches!(hex(i + 8), Some(0xDC00..=0xDFFF));
                    if !low {
                        return true;
                    }
                    i += 12;
                    continue;
                }
                Some(0xDC00..=0xDFFF) => return true,
                _ => {}
            }
        }
        i += 2;
    }
    false
}

fn validate(value: &Value) -> Result<(), JsonError> {
    match value {
        Value::Number(n) => canonical_int(&n.to_string(), false).map(|_| ()),
        Value::Array(a) => a.iter().try_for_each(validate),
        Value::Object(o) => o.values().try_for_each(validate),
        _ => Ok(()),
    }
}

/// The canonical decimal text of an integer token: `-0` is `0`.
fn canonical_int(token: &str, writing: bool) -> Result<String, JsonError> {
    if token.contains(['.', 'e', 'E']) {
        return Err(JsonError::FloatRefused(token.to_string()));
    }
    let digits = token.strip_prefix('-').unwrap_or(token);
    if digits.len() > MAX_INT_DIGITS {
        return Err(if writing {
            JsonError::IntegerTooLargeToWrite
        } else {
            JsonError::IntegerTooLarge(digits.len())
        });
    }
    if digits.bytes().all(|b| b == b'0') {
        return Ok("0".to_string());
    }
    Ok(token.to_string())
}

fn write_string(out: &mut String, s: &str) {
    write_string_as(out, s, false);
}

/// `ascii` is Python's `ensure_ascii=True`: everything outside space..`~` is a
/// `\uXXXX` escape (a surrogate pair above the BMP, lowercase hex).
fn write_string_as(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ascii && !(' '..='~').contains(&c) => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_indented(out: &mut String, value: &Value, depth: usize) -> Result<(), JsonError> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => out.push_str(&canonical_int(&n.to_string(), true)?),
        Value::String(s) => write_string(out, s),
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Array(_) | Value::Object(_) if depth >= MAX_NESTING => {
            return Err(JsonError::NestingTooDeep)
        }
        Value::Array(a) => {
            out.push_str("[\n");
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&"  ".repeat(depth + 1));
                write_indented(out, v, depth + 1)?;
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push(']');
        }
        Value::Object(o) if o.is_empty() => out.push_str("{}"),
        Value::Object(o) => {
            out.push_str("{\n");
            for (i, (k, v)) in o.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&"  ".repeat(depth + 1));
                write_string(out, k);
                out.push_str(": ");
                write_indented(out, v, depth + 1)?;
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push('}');
        }
    }
    Ok(())
}

/// `json.dumps(value, indent=2, ensure_ascii=False) + "\n"` as UTF-8 bytes.
pub fn canonical_state_bytes(value: &Value) -> Result<Vec<u8>, JsonError> {
    let mut out = String::new();
    write_indented(&mut out, value, 0)?;
    out.push('\n');
    Ok(out.into_bytes())
}

fn write_compact(out: &mut String, value: &Value, depth: usize) -> Result<(), JsonError> {
    write_compact_as(out, value, depth, false)
}

fn write_compact_as(
    out: &mut String,
    value: &Value,
    depth: usize,
    ascii: bool,
) -> Result<(), JsonError> {
    match value {
        Value::Array(_) | Value::Object(_) if depth >= MAX_NESTING => {
            Err(JsonError::NestingTooDeep)?
        }
        Value::Array(a) => {
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact_as(out, v, depth + 1, ascii)?;
            }
            out.push(']');
        }
        Value::Object(o) => {
            // `sort_keys=True`: code-point order, which is UTF-8 byte order.
            let mut entries: Vec<_> = o.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string_as(out, k, ascii);
                out.push(':');
                write_compact_as(out, v, depth + 1, ascii)?;
            }
            out.push('}');
        }
        Value::String(text) => write_string_as(out, text, ascii),
        scalar => write_indented(out, scalar, 0)?,
    }
    Ok(())
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`
/// as UTF-8 bytes, no trailing newline (the harness's `#json` frame).
pub fn compact_sorted_bytes(value: &Value) -> Result<Vec<u8>, JsonError> {
    let mut out = String::new();
    write_compact(&mut out, value, 0)?;
    Ok(out.into_bytes())
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))` (Python's default
/// `ensure_ascii=True`) as bytes: the digest input of `workflow_fingerprint._canonical_json`.
pub fn compact_sorted_ascii_bytes(value: &Value) -> Result<Vec<u8>, JsonError> {
    let mut out = String::new();
    write_compact_as(&mut out, value, 0, true)?;
    Ok(out.into_bytes())
}
