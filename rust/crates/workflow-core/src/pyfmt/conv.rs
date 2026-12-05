//! Conversions CPython does on text and on decoded JSON values that the slice 3c-2 helpers
//! need: `int(str)` (Unicode digits, underscores, the 4300-digit limit, the 200-character
//! truncated error text), `base64.b64decode(value)` (the non-strict `binascii` decoder) and a
//! generic `x[key]` on a decoded JSON value. Failures are CPython's exceptions with their exact
//! text (D-011, D-012).

use std::cmp::Ordering;

use serde_json::Value;

use super::ops::{py_int_plus_one, py_key, Hashing, PyKey};
use super::text::py_repr_str;
use super::value::{py_int, py_repr_value, py_type_name};
use crate::errors::WorkflowError;

fn builtin(class: &'static str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

/// What a call raises for a path with a NUL: `ValueError`, not an `OSError` (so `except OSError`
/// does not catch it). `open()`, `read_text` and `read_bytes` say `embedded null byte`
/// (`call` is `None`); the `os` functions say `<call>: embedded null character in path`
/// (`mkdir`, `stat`, `lstat`).
pub fn refuse_nul_path(path: &std::path::Path, call: Option<&str>) -> Result<(), WorkflowError> {
    use std::os::unix::ffi::OsStrExt;
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(builtin(
            "ValueError",
            match call {
                None => "embedded null byte".to_string(),
                Some(c) => format!("{c}: embedded null character in path"),
            },
        ));
    }
    Ok(())
}

/// A Python `int` as sign and canonical decimal digits (no leading zero, zero is not negative).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PyInt {
    pub neg: bool,
    pub digits: String,
}

impl PyInt {
    /// The `int` of a non-negative machine integer.
    pub fn from_u64(n: u64) -> Self {
        PyInt {
            neg: false,
            digits: n.to_string(),
        }
    }

    /// The `int` of a machine integer.
    pub fn from_i64(n: i64) -> Self {
        PyInt {
            neg: n < 0,
            digits: n.unsigned_abs().to_string(),
        }
    }

    /// The JSON number of this `int` (any size: numbers keep their literal text, D-008).
    pub fn to_value(&self) -> Value {
        let text = format!("{}{}", if self.neg { "-" } else { "" }, self.digits);
        serde_json::from_str(&text).expect("an integer literal is JSON")
    }

    /// The `int` of a decoded JSON number or bool; `None` for any other value.
    pub fn from_value(v: &Value) -> Option<Self> {
        py_int(v).map(|(neg, digits)| PyInt { neg, digits })
    }

    /// `self + 1`.
    pub fn plus_one(&self) -> PyInt {
        let (neg, digits) = py_int_plus_one(self.neg, &self.digits);
        PyInt { neg, digits }
    }

    /// `self - other` for `other <= self` when it fits a `u128`, `None` when it does not.
    pub fn diff_u128(&self, other: &PyInt) -> Option<u128> {
        // signed magnitudes: same sign subtracts, opposite signs add
        let (a, b) = (self.digits.as_bytes(), other.digits.as_bytes());
        let digits: Vec<u8> = if self.neg == other.neg {
            let (big, small) = if (a.len(), a) >= (b.len(), b) {
                (a, b)
            } else {
                (b, a)
            };
            let mut out = Vec::with_capacity(big.len());
            let mut borrow = 0i16;
            for i in 0..big.len() {
                let x = (big[big.len() - 1 - i] - b'0') as i16;
                let y = if i < small.len() {
                    (small[small.len() - 1 - i] - b'0') as i16
                } else {
                    0
                };
                let mut d = x - y - borrow;
                borrow = 0;
                if d < 0 {
                    d += 10;
                    borrow = 1;
                }
                out.push(b'0' + d as u8);
            }
            out.reverse();
            out
        } else {
            let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
            let mut carry = 0u8;
            for i in 0..a.len().max(b.len()) {
                let x = if i < a.len() {
                    a[a.len() - 1 - i] - b'0'
                } else {
                    0
                };
                let y = if i < b.len() {
                    b[b.len() - 1 - i] - b'0'
                } else {
                    0
                };
                let d = x + y + carry;
                out.push(b'0' + d % 10);
                carry = d / 10;
            }
            if carry > 0 {
                out.push(b'1');
            }
            out.reverse();
            out
        };
        std::str::from_utf8(&digits)
            .ok()?
            .trim_start_matches('0')
            .parse::<u128>()
            .ok()
            .or_else(|| {
                if digits.iter().all(|c| *c == b'0') {
                    Some(0)
                } else {
                    None
                }
            })
    }

    /// The value when it fits an `i64`.
    pub fn to_i64(&self) -> Option<i64> {
        let n: i64 = self.digits.parse().ok()?;
        Some(if self.neg { -n } else { n })
    }
}

impl PartialOrd for PyInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PyInt {
    fn cmp(&self, other: &Self) -> Ordering {
        let magnitude = self
            .digits
            .len()
            .cmp(&other.digits.len())
            .then_with(|| self.digits.cmp(&other.digits));
        match (self.neg, other.neg) {
            (false, false) => magnitude,
            (true, true) => magnitude.reverse(),
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
        }
    }
}

/// `sys.get_int_max_str_digits()` of a default interpreter.
pub const INT_MAX_STR_DIGITS: usize = 4300;

/// The value of a Unicode decimal digit (`Py_UNICODE_TODECIMAL`): every `Nd` range is a run of
/// complete groups of ten that starts at a zero digit.
fn decimal_value(c: char) -> Option<u32> {
    let n = c as u32;
    let table = crate::pytables::DECIMAL;
    let at = table.binary_search_by(|&(lo, hi)| {
        if n < lo {
            Ordering::Greater
        } else if n > hi {
            Ordering::Less
        } else {
            Ordering::Equal
        }
    });
    at.ok().map(|i| (n - table[i].0) % 10)
}

/// `int(text)` for a `str` (base 10): `_PyUnicode_TransformDecimalAndSpaceToASCII` (Unicode
/// spaces become blanks, Unicode decimal digits ASCII digits, any other non-ASCII character a
/// `?`) then `PyLong_FromString`: surrounding ASCII whitespace, one sign, digits with single
/// underscores between digits. `ValueError` for any other text (the repr of `text`, cut to 200
/// characters) and for more than 4300 digits.
pub fn py_int_from_str(text: &str) -> Result<PyInt, WorkflowError> {
    let invalid = || {
        let repr: String = py_repr_str(text).chars().take(200).collect();
        builtin(
            "ValueError",
            format!("invalid literal for int() with base 10: {repr}"),
        )
    };
    let ascii: Vec<u8> = text
        .chars()
        .map(|c| {
            if !c.is_ascii() && super::text::is_space(c) {
                b' '
            } else if let Some(d) = decimal_value(c) {
                b'0' + d as u8
            } else if c.is_ascii() {
                c as u8
            } else {
                b'?'
            }
        })
        .collect();
    let is_blank = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let mut at = 0;
    while at < ascii.len() && is_blank(ascii[at]) {
        at += 1;
    }
    let mut neg = false;
    if at < ascii.len() && (ascii[at] == b'+' || ascii[at] == b'-') {
        neg = ascii[at] == b'-';
        at += 1;
    }
    if at < ascii.len() && ascii[at] == b'_' {
        return Err(invalid());
    }
    let mut digits = String::new();
    let mut previous = 0u8;
    while at < ascii.len() && (ascii[at].is_ascii_digit() || ascii[at] == b'_') {
        if ascii[at] == b'_' {
            if previous == b'_' {
                return Err(invalid());
            }
        } else {
            digits.push(ascii[at] as char);
        }
        previous = ascii[at];
        at += 1;
    }
    if previous == b'_' || digits.is_empty() {
        return Err(invalid());
    }
    while at < ascii.len() && is_blank(ascii[at]) {
        at += 1;
    }
    if at != ascii.len() {
        return Err(invalid());
    }
    if digits.len() > INT_MAX_STR_DIGITS {
        return Err(builtin(
            "ValueError",
            format!(
                "Exceeds the limit ({INT_MAX_STR_DIGITS} digits) for integer string conversion: \
                 value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
                digits.len()
            ),
        ));
    }
    let trimmed = digits.trim_start_matches('0');
    let zero = trimmed.is_empty();
    Ok(PyInt {
        neg: neg && !zero,
        digits: if zero {
            "0".to_string()
        } else {
            trimmed.to_string()
        },
    })
}

/// `base64.b64decode(value)` (`validate=False`) of a decoded JSON value: a `str` must be ASCII
/// (`ValueError`), any other type is a `TypeError`; the bytes go through `binascii.a2b_base64`
/// in its non-strict mode (CPython 3.14): characters outside the alphabet and every `=` are
/// skipped wherever they stand, and the data characters decode as one stream. A dangling quad
/// is `binascii.Error`: `Incorrect padding` unless the `=` after the last data character
/// complete it, or exactly one extra data character.
pub fn py_b64decode(value: &Value) -> Result<Vec<u8>, WorkflowError> {
    let text = match value {
        Value::String(s) => s,
        other => {
            return Err(builtin(
                "TypeError",
                format!(
                    "argument should be a bytes-like object or ASCII string, not '{}'",
                    py_type_name(other)
                ),
            ))
        }
    };
    if !text.is_ascii() {
        return Err(builtin(
            "ValueError",
            "string argument should contain only ASCII characters",
        ));
    }
    let sextet = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out: Vec<u8> = Vec::new();
    let mut quad_pos = 0;
    let mut left = 0u8;
    let mut pads = 0;
    for &byte in text.as_bytes() {
        if byte == b'=' {
            pads += 1;
            continue;
        }
        let Some(ch) = sextet(byte) else { continue };
        pads = 0;
        match quad_pos {
            0 => {
                quad_pos = 1;
                left = ch;
            }
            1 => {
                quad_pos = 2;
                out.push((left << 2) | (ch >> 4));
                left = ch & 0x0f;
            }
            2 => {
                quad_pos = 3;
                out.push((left << 4) | (ch >> 2));
                left = ch & 0x03;
            }
            _ => {
                quad_pos = 0;
                out.push((left << 6) | ch);
                left = 0;
            }
        }
    }
    if quad_pos != 0 && (quad_pos == 1 || quad_pos + pads < 4) {
        return Err(if quad_pos == 1 {
            WorkflowError::stdlib(
                "Error",
                format!(
                    "Invalid base64-encoded string: number of data characters ({}) cannot be 1 \
                     more than a multiple of 4",
                    out.len() / 3 * 4 + 1
                ),
            )
        } else {
            WorkflowError::stdlib("Error", "Incorrect padding")
        });
    }
    Ok(out)
}

/// `x[key]` for a decoded JSON value `x` and any decoded JSON value `key`: a dict looks up a
/// string key (`KeyError` otherwise, `TypeError` for an unhashable key), a list or a str an
/// integer index (`IndexError`, `TypeError`); any other `x` is not subscriptable.
pub fn py_getitem(x: &Value, key: &Value) -> Result<Value, WorkflowError> {
    match x {
        Value::Object(o) => {
            if let PyKey::Str(s) = py_key(key, Hashing::DictKey)? {
                if let Some(v) = o.get(&s) {
                    return Ok(v.clone());
                }
            }
            Err(builtin("KeyError", py_repr_value(key)))
        }
        Value::Array(_) | Value::String(_) => {
            let is_list = x.is_array();
            let Some(index) = PyInt::from_value(key) else {
                return Err(builtin(
                    "TypeError",
                    if is_list {
                        format!(
                            "list indices must be integers or slices, not {}",
                            py_type_name(key)
                        )
                    } else {
                        format!(
                            "string indices must be integers, not '{}'",
                            py_type_name(key)
                        )
                    },
                ));
            };
            let length = match x {
                Value::Array(a) => a.len(),
                Value::String(s) => s.chars().count(),
                _ => unreachable!(),
            };
            let out_of_range = || {
                builtin(
                    "IndexError",
                    if is_list {
                        "list index out of range"
                    } else {
                        "string index out of range"
                    },
                )
            };
            let Some(n) = index.to_i64() else {
                return Err(builtin(
                    "IndexError",
                    "cannot fit 'int' into an index-sized integer",
                ));
            };
            let at = if n < 0 { n + length as i64 } else { n };
            if at < 0 || at >= length as i64 {
                return Err(out_of_range());
            }
            Ok(match x {
                Value::Array(a) => a[at as usize].clone(),
                Value::String(s) => {
                    Value::String(s.chars().nth(at as usize).expect("in range").to_string())
                }
                _ => unreachable!(),
            })
        }
        other => Err(builtin(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type_name(other)),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn int(s: &str) -> String {
        match py_int_from_str(s) {
            Ok(n) => format!("{}{}", if n.neg { "-" } else { "" }, n.digits),
            Err(e) => e.frame_text(),
        }
    }

    #[test]
    fn int_of_text() {
        assert_eq!(int(" 12 "), "12");
        assert_eq!(int("+007"), "7");
        assert_eq!(int("-0"), "0");
        assert_eq!(int("1_000"), "1000");
        assert_eq!(int("\u{663}\u{661}"), "31");
        assert_eq!(int("\u{1d7ce}\u{1d7d9}"), "1");
        assert_eq!(
            int("1__0"),
            "ValueError: invalid literal for int() with base 10: '1__0'"
        );
        assert_eq!(
            int("_1"),
            "ValueError: invalid literal for int() with base 10: '_1'"
        );
        assert_eq!(
            int("1_"),
            "ValueError: invalid literal for int() with base 10: '1_'"
        );
        assert_eq!(
            int(""),
            "ValueError: invalid literal for int() with base 10: ''"
        );
        assert_eq!(
            int("\u{b2}"),
            "ValueError: invalid literal for int() with base 10: '\u{b2}'"
        );
        let long = "x".repeat(300);
        let shown = int(&long);
        assert_eq!(
            shown.len(),
            "ValueError: invalid literal for int() with base 10: ".len() + 200
        );
    }

    #[test]
    fn differences() {
        let n = |s: &str| py_int_from_str(s).unwrap();
        assert_eq!(n("10").diff_u128(&n("3")), Some(7));
        assert_eq!(n("3").diff_u128(&n("-4")), Some(7));
        assert_eq!(n("-3").diff_u128(&n("-10")), Some(7));
        assert_eq!(n("5").diff_u128(&n("5")), Some(0));
        assert_eq!(n(&format!("1{}", "0".repeat(40))).diff_u128(&n("1")), None);
        assert_eq!(
            n("100000000000000000000").diff_u128(&n("99999999999999999999")),
            Some(1)
        );
    }

    /// `int(c + "7")`, `int("7" + c)` and `int(c + "7" + c)` for each ASCII character `c`, as
    /// CPython 3.14 answers them (bit 0, 1, 2 set when the text converts): only the blanks
    /// `\t\n\v\f\r` and space are whitespace, `\x1c`-`\x1f` are not; a sign leads, an
    /// underscore sits between digits.
    const ASCII_AROUND_A_DIGIT: [u8; 128] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 7, 7, 7, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn ascii_characters_around_a_digit() {
        for (i, want) in ASCII_AROUND_A_DIGIT.iter().enumerate() {
            let c = char::from(i as u8);
            for (k, text) in [format!("{c}7"), format!("7{c}"), format!("{c}7{c}")]
                .iter()
                .enumerate()
            {
                assert_eq!(
                    py_int_from_str(text).is_ok(),
                    want >> k & 1 == 1,
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn int_digit_limit() {
        assert!(int(&"1".repeat(4300)).len() == 4300);
        assert_eq!(
            int(&"1".repeat(4301)),
            "ValueError: Exceeds the limit (4300 digits) for integer string conversion: \
             value has 4301 digits; use sys.set_int_max_str_digits() to increase the limit"
        );
    }

    #[test]
    fn base64_follows_binascii() {
        let dec = |s: &str| py_b64decode(&json!(s)).map_err(|e| e.frame_text());
        assert_eq!(dec("aGk="), Ok(b"hi".to_vec()));
        assert_eq!(dec("aG k\n="), Ok(b"hi".to_vec()));
        assert_eq!(dec("aGk"), Err("Error: Incorrect padding".to_string()));
        assert_eq!(
            dec("a"),
            Err(
                "Error: Invalid base64-encoded string: number of data characters (1) \
                 cannot be 1 more than a multiple of 4"
                    .to_string()
            )
        );
        assert_eq!(dec("QQ==QQ=="), Ok(vec![b'A', 4, 16]));
        assert_eq!(dec("QQ=a="), Ok(vec![b'A', 6]));
        assert_eq!(dec("QQ==a"), Err("Error: Incorrect padding".to_string()));
        assert_eq!(dec("QUJD="), Ok(b"ABC".to_vec()));
        assert_eq!(dec("===="), Ok(Vec::new()));
        assert_eq!(
            py_b64decode(&json!(5)).unwrap_err().frame_text(),
            "TypeError: argument should be a bytes-like object or ASCII string, not 'int'"
        );
    }

    #[test]
    fn getitem_texts() {
        let e = |x: Value, k: Value| py_getitem(&x, &k).map_err(|e| e.frame_text());
        assert_eq!(e(json!({"a": 1}), json!("a")), Ok(json!(1)));
        assert_eq!(e(json!([5, 6]), json!(-1)), Ok(json!(6)));
        assert_eq!(e(json!("é✓"), json!(1)), Ok(json!("✓")));
        assert_eq!(
            e(json!({}), json!([1])),
            Err("TypeError: cannot use 'list' as a dict key (unhashable type: 'list')".into())
        );
        assert_eq!(e(json!({}), json!(1)), Err("KeyError: 1".into()));
        assert_eq!(
            e(json!([1]), json!("a")),
            Err("TypeError: list indices must be integers or slices, not str".into())
        );
        assert_eq!(
            e(json!([1]), json!(1)),
            Err("IndexError: list index out of range".into())
        );
        assert_eq!(
            e(json!(null), json!("a")),
            Err("TypeError: 'NoneType' object is not subscriptable".into())
        );
    }
}
