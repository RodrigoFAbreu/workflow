//! Canonical JSON of the state file (port step 1; decisions D-005 to D-008).
//!
//! The reader is [`crate::pyjson`], the one Python-exact JSON reader (D-011); the
//! writer is our own and reproduces Python's
//! `json.dumps(value, indent=2, ensure_ascii=False) + "\n"` byte for byte.
//!
//! Deliberate divergences from Python, all outside the parity domain (D-007):
//! - a number with `.`, `e` or `E` (a float, `NaN`, `Infinity`) is refused, at read and at write;
//! - a lone UTF-16 surrogate escape is refused at read time (D-006); Python
//!   accepts it on read and fails only on write;
//! - the writers refuse nesting deeper than 127 containers (`NestingTooDeep`, D-008),
//!   and the reader builds at most [`crate::pyjson::MAX_READ_DEPTH`] levels
//!   (`ReadNestingTooDeep`); Python's limit is a stack-dependent `RecursionError`.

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
    /// A lone UTF-16 surrogate escape such as `"\ud800"` (D-006); the text names it and its position.
    LoneSurrogate(String),
    /// Any other syntax error, with Python's `JSONDecodeError` text.
    Syntax(String),
    /// A number with a fraction or an exponent, or `NaN`/`Infinity`; the text is the token as written.
    FloatRefused(String),
    /// An integer with more digits than CPython's int-string limit.
    IntegerTooLarge(usize),
    /// The write-side counterpart: Python's `str(int)` fails without the digit count.
    IntegerTooLargeToWrite,
    /// The writers' nesting limit (D-008).
    NestingTooDeep,
    /// A document nested deeper than the reader builds ([`crate::pyjson::MAX_READ_DEPTH`]).
    ReadNestingTooDeep,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::InvalidUtf8(m) => write!(f, "state is not valid UTF-8: {m}"),
            JsonError::LoneSurrogate(m) => write!(
                f,
                "the document holds a lone UTF-16 surrogate escape, refused at read time (D-006): {m}"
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
            JsonError::ReadNestingTooDeep => write!(
                f,
                "the document nests deeper than {} levels, outside the parity domain (D-011), refused",
                crate::pyjson::MAX_READ_DEPTH
            ),
            // Python 3.14's `ValueError` text, verbatim.
            JsonError::IntegerTooLarge(n) => write!(
                f,
                "Exceeds the limit ({MAX_INT_DIGITS} digits) for integer string conversion: value has {n} digits; use sys.set_int_max_str_digits() to increase the limit"
            ),
        }
    }
}

impl std::error::Error for JsonError {}

impl JsonError {
    /// The decision a refusal of the parity domain falls under (D-006, D-007, D-008, D-011),
    /// `None` for an error Python also raises.
    pub fn domain_refusal(&self) -> Option<&'static str> {
        match self {
            JsonError::LoneSurrogate(_) => Some("D-006"),
            JsonError::FloatRefused(_) => Some("D-007"),
            JsonError::NestingTooDeep => Some("D-008"),
            JsonError::ReadNestingTooDeep => Some("D-011"),
            JsonError::InvalidUtf8(_)
            | JsonError::Syntax(_)
            | JsonError::IntegerTooLarge(_)
            | JsonError::IntegerTooLargeToWrite => None,
        }
    }
}

/// Read state bytes: the one Python-exact reader ([`crate::pyjson`], D-011) over
/// UTF-8 text, then the state rules it applies: a float or `NaN` is refused
/// (`DIV-FLOAT`), a lone surrogate escape is refused (`DIV-LONE-SURROGATE`), an
/// integer over the digit limit is [`JsonError::IntegerTooLarge`], and a syntax
/// error carries Python's `JSONDecodeError` text.
pub fn parse_state(bytes: &[u8]) -> Result<Value, JsonError> {
    let text = match std::str::from_utf8(bytes) {
        Ok(t) => t,
        Err(_) => {
            let e = crate::pyfmt::decode_utf8_strict(bytes).expect_err("not UTF-8");
            return Err(JsonError::InvalidUtf8(e.to_string()));
        }
    };
    crate::pyjson::read(text, true).map_err(JsonError::from)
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
        push_escaped_char(out, c, ascii);
    }
    out.push('"');
}

/// One character of a JSON string, escaped as `json.dumps` escapes it.
fn push_escaped_char(out: &mut String, c: char, ascii: bool) {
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

/// `json.dumps(s)` (`ensure_ascii=True`) of a `str` given as its code points, lone surrogates
/// included (what `os.fsdecode` makes of a byte that is not UTF-8, U+DC80..U+DCFF): every
/// character as [`write_string_as`] writes it, and a lone surrogate as its own `\uXXXX` escape,
/// which is how Python's ASCII encoder writes one.
///
/// # Panics
///
/// On a value past U+10FFFF, which no Python `str` holds (the callers build the code points
/// with `pyfmt::os::str_units` or from a Rust `str`).
pub fn ascii_string_of_code_points(units: &[u32]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    for &u in units {
        match char::from_u32(u) {
            Some(c) => push_escaped_char(&mut out, c, true),
            None if (0xd800..=0xdfff).contains(&u) => out.push_str(&format!("\\u{u:04x}")),
            None => panic!("{u:#x} is not the code point of a Python str"),
        }
    }
    out.push('"');
    out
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
    write_compact_with(out, value, depth, ascii, true)
}

fn write_compact_with(
    out: &mut String,
    value: &Value,
    depth: usize,
    ascii: bool,
    sort: bool,
) -> Result<(), JsonError> {
    write_separated(out, value, depth, ascii, sort, (",", ":"))
}

/// One line of JSON with the item and key separators `seps` (`json.dumps(separators=...)`).
fn write_separated(
    out: &mut String,
    value: &Value,
    depth: usize,
    ascii: bool,
    sort: bool,
    seps: (&str, &str),
) -> Result<(), JsonError> {
    match value {
        Value::Array(_) | Value::Object(_) if depth >= MAX_NESTING => {
            Err(JsonError::NestingTooDeep)?
        }
        Value::Array(a) => {
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(seps.0);
                }
                write_separated(out, v, depth + 1, ascii, sort, seps)?;
            }
            out.push(']');
        }
        Value::Object(o) => {
            // `sort_keys=True`: code-point order, which is UTF-8 byte order.
            let mut entries: Vec<_> = o.iter().collect();
            if sort {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            out.push('{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(seps.0);
                }
                write_string_as(out, k, ascii);
                out.push_str(seps.1);
                write_separated(out, v, depth + 1, ascii, sort, seps)?;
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

/// `json.dumps(value, sort_keys=True, ensure_ascii=False)` as UTF-8 bytes, no trailing newline:
/// Python's DEFAULT separators `", "` and `": "` on one line (`workflow_protocol.main`'s
/// envelope).
pub fn default_sorted_bytes(value: &Value) -> Result<Vec<u8>, JsonError> {
    let mut out = String::new();
    write_separated(&mut out, value, 0, false, true, (", ", ": "))?;
    Ok(out.into_bytes())
}

/// `json.dumps(value, separators=(",", ":"), ensure_ascii=False)` as UTF-8 bytes: keys in
/// insertion order (`workflow_gate_policy.key_string`).
pub fn compact_bytes(value: &Value) -> Result<Vec<u8>, JsonError> {
    let mut out = String::new();
    write_compact_with(&mut out, value, 0, false, false)?;
    Ok(out.into_bytes())
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))` (Python's default
/// `ensure_ascii=True`) as bytes: the digest input of `workflow_fingerprint._canonical_json`.
pub fn compact_sorted_ascii_bytes(value: &Value) -> Result<Vec<u8>, JsonError> {
    let mut out = String::new();
    write_compact_as(&mut out, value, 0, true)?;
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_points_are_written_as_the_ascii_encoder_writes_them() {
        // json.dumps('a\udcff\\\U0001f600\x7f"\n\x01\xe9')
        let units = [0x61, 0xdcff, 0x5c, 0x1f600, 0x7f, 0x22, 0x0a, 0x01, 0xe9];
        assert_eq!(
            ascii_string_of_code_points(&units),
            r#""a\udcff\\\ud83d\ude00\u007f\"\n\u0001\u00e9""#
        );
        for text in [
            "",
            "plain",
            "\u{e9}\u{1f600}\u{ffff}\u{d7ff}",
            "q\"\\\t\u{8}\u{c}\r~\u{7f}",
        ] {
            let units: Vec<u32> = text.chars().map(u32::from).collect();
            let mut direct = String::new();
            write_string_as(&mut direct, text, true);
            assert_eq!(ascii_string_of_code_points(&units), direct);
        }
    }
}
