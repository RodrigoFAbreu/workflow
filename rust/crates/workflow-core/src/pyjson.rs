//! `json.loads(str)` as the frozen Python reads committed state: the exact
//! `JSONDecodeError` text, then the value.
//!
//! Python's decoder is permissive where the state reader ([`crate::json::parse_state`])
//! is strict, and the committed-state readers of `workflow_state.py` print the
//! decoder's message (`CheckpointOwnershipStateMismatchError(... ({exc}) ...)`,
//! `CorruptJsonError`), so this module first validates the text the way
//! CPython's C scanner does, error text and position included, and only then
//! builds the value with the state reader. A text that Python accepts but the
//! state reader refuses (a float, a lone surrogate escape, nesting beyond 127,
//! `NaN`) is [`LoadsError::OutOfDomain`]: outside the parity domain (D-007).

use serde_json::Value;

use crate::json::{parse_state, JsonError, MAX_INT_DIGITS};

/// Why `json.loads` did not produce a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadsError {
    /// `json.JSONDecodeError`; the text is `str(exc)`.
    Decode(String),
    /// `ValueError` (an integer over the 4300-digit limit); the text is `str(exc)`.
    Value(String),
    /// Valid for Python, refused by the state reader (D-007); the text is the reader's.
    OutOfDomain(String),
}

impl LoadsError {
    /// The Python class name.
    pub fn class_name(&self) -> &'static str {
        match self {
            LoadsError::Decode(_) => "JSONDecodeError",
            LoadsError::Value(_) => "ValueError",
            LoadsError::OutOfDomain(_) => "ValueError",
        }
    }
    /// `str(exc)`.
    pub fn message(&self) -> &str {
        match self {
            LoadsError::Decode(m) | LoadsError::Value(m) | LoadsError::OutOfDomain(m) => m,
        }
    }
}

impl std::fmt::Display for LoadsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// `json.loads(text)` for a `str`.
pub fn loads(text: &str) -> Result<Value, LoadsError> {
    loads_checked(text, true)
}

/// `check_bom` is the `str` entry's own refusal of a leading U+FEFF; the bytes
/// entry decodes first and has no such check (`json.loads` only tests it for `str`).
fn loads_checked(text: &str, check_bom: bool) -> Result<Value, LoadsError> {
    Scanner::new(text, check_bom).validate()?;
    parse_state(text.as_bytes()).map_err(|e| match e {
        JsonError::IntegerTooLarge(_) => LoadsError::Value(e.to_string()),
        other => LoadsError::OutOfDomain(other.to_string()),
    })
}

/// `json.loads(bytes)`: Python detects the encoding first. Only UTF-8, with or
/// without a byte-order mark, is supported; a text that `json.detect_encoding`
/// takes for UTF-16/32 is outside the parity domain ([`LoadsError::OutOfDomain`]).
pub fn loads_bytes(bytes: &[u8]) -> Result<Value, LoadsBytesError> {
    if let Some(name) = non_utf8_encoding(bytes) {
        return Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(format!(
            "JSON text detected as {name} by json.detect_encoding, outside the parity domain (D-007)"
        ))));
    }
    // `utf-8-sig` strips ONE byte-order mark; a second one stays in the text.
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let text = match crate::pyfmt::decode_utf8_strict(body) {
        Ok(t) => t,
        Err(e) => {
            // Python decodes with `surrogatepass`: an encoded surrogate (ED A0..BF xx)
            // is accepted there (DIV-LONE-SURROGATE); everything else is an error.
            let at = e.start;
            if body.get(at) == Some(&0xed) && matches!(body.get(at + 1), Some(0xa0..=0xbf)) {
                return Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(
                    "an encoded UTF-16 surrogate in JSON bytes (Python decodes it with surrogatepass), outside the parity domain (D-006, DIV-LONE-SURROGATE)".into(),
                )));
            }
            return Err(LoadsBytesError::Unicode(e));
        }
    };
    loads_checked(&text, false).map_err(LoadsBytesError::Loads)
}

/// `json.detect_encoding(b)` for the encodings other than UTF-8 / UTF-8-with-BOM.
fn non_utf8_encoding(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xff, 0xfe, 0, 0]) || b.starts_with(&[0, 0, 0xfe, 0xff]) {
        return Some("utf-32");
    }
    if b.starts_with(&[0xfe, 0xff]) || b.starts_with(&[0xff, 0xfe]) {
        return Some("utf-16");
    }
    if b.starts_with(b"\xef\xbb\xbf") {
        return None;
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return Some(if b[1] != 0 { "utf-16-be" } else { "utf-32-be" });
        }
        if b[1] == 0 {
            return Some(if b[2] != 0 || b[3] != 0 {
                "utf-16-le"
            } else {
                "utf-32-le"
            });
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return Some("utf-16-be");
        }
        if b[1] == 0 {
            return Some("utf-16-le");
        }
    }
    None
}

/// `json.loads(bytes)` failure: a decode error before parsing, or a parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadsBytesError {
    Unicode(crate::pyfmt::Utf8DecodeError),
    Loads(LoadsError),
}

struct Scanner<'a> {
    text: &'a str,
    b: &'a [u8],
    check_bom: bool,
}

/// The failure of one scan step: a decoder error at a byte offset, or a `ValueError`.
enum Fail {
    At(&'static str, usize),
    Value(String),
    /// Deeper than [`MAX_SCAN_DEPTH`]: outside the domain.
    Depth,
}

/// How deep the scanner recurses before giving up (Python's own limit is about 1000).
const MAX_SCAN_DEPTH: usize = 2000;

const WS: [u8; 4] = *b" \t\n\r";

impl<'a> Scanner<'a> {
    fn new(text: &'a str, check_bom: bool) -> Self {
        Scanner {
            text,
            b: text.as_bytes(),
            check_bom,
        }
    }

    fn validate(&self) -> Result<(), LoadsError> {
        match self.run() {
            Ok(()) => Ok(()),
            Err(Fail::Value(m)) => Err(LoadsError::Value(m)),
            Err(Fail::Depth) => Err(LoadsError::OutOfDomain(
                JsonError::NestingTooDeep.to_string(),
            )),
            Err(Fail::At(msg, pos)) => Err(LoadsError::Decode(self.format(msg, pos))),
        }
    }

    /// `JSONDecodeError.__str__`: `"{msg}: line {l} column {c} (char {pos})"`, in code points.
    fn format(&self, msg: &str, byte_pos: usize) -> String {
        let prefix = &self.text[..byte_pos];
        let pos = prefix.chars().count();
        let newlines = prefix.bytes().filter(|&c| c == b'\n').count();
        let colno = match prefix.rfind('\n') {
            Some(i) => prefix[i + 1..].chars().count() + 1,
            None => pos + 1,
        };
        format!("{msg}: line {} column {colno} (char {pos})", newlines + 1)
    }

    fn skip_ws(&self, mut i: usize) -> usize {
        while i < self.b.len() && WS.contains(&self.b[i]) {
            i += 1;
        }
        i
    }

    fn run(&self) -> Result<(), Fail> {
        if self.check_bom && self.text.starts_with('\u{feff}') {
            return Err(Fail::At("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
        }
        let start = self.skip_ws(0);
        let end = self.value(start, 0)?;
        let end = self.skip_ws(end);
        if end != self.b.len() {
            return Err(Fail::At("Extra data", end));
        }
        Ok(())
    }

    /// `scan_once` at `i`: returns the end offset. A value that cannot start
    /// is `StopIteration(i)`, reported by `raw_decode` as "Expecting value".
    fn value(&self, i: usize, depth: usize) -> Result<usize, Fail> {
        let expecting = Fail::At("Expecting value", i);
        let Some(&c) = self.b.get(i) else {
            return Err(expecting);
        };
        match c {
            b'"' => self.string(i + 1),
            b'{' => self.object(i + 1, depth + 1),
            b'[' => self.array(i + 1, depth + 1),
            b'n' if self.b[i..].starts_with(b"null") => Ok(i + 4),
            b't' if self.b[i..].starts_with(b"true") => Ok(i + 4),
            b'f' if self.b[i..].starts_with(b"false") => Ok(i + 5),
            b'N' if self.b[i..].starts_with(b"NaN") => Ok(i + 3),
            b'I' if self.b[i..].starts_with(b"Infinity") => Ok(i + 8),
            b'-' if self.b[i..].starts_with(b"-Infinity") => Ok(i + 9),
            _ => self.number(i).ok_or(expecting).and_then(|r| r),
        }
    }

    /// `_match_number_unicode`; `None` when no number starts at `start`.
    fn number(&self, start: usize) -> Option<Result<usize, Fail>> {
        let b = self.b;
        let mut i = start;
        if b.get(i) == Some(&b'-') {
            i += 1;
        }
        match b.get(i) {
            Some(b'1'..=b'9') => {
                while matches!(b.get(i), Some(b'0'..=b'9')) {
                    i += 1;
                }
            }
            Some(b'0') => i += 1,
            _ => return None,
        }
        let int_end = i;
        let mut is_float = false;
        if b.get(i) == Some(&b'.') && matches!(b.get(i + 1), Some(b'0'..=b'9')) {
            i += 1;
            while matches!(b.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
            is_float = true;
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if matches!(b.get(j), Some(b'0'..=b'9')) {
                while matches!(b.get(j), Some(b'0'..=b'9')) {
                    j += 1;
                }
                i = j;
                is_float = true;
            }
        }
        if !is_float {
            let digits = int_end - start - usize::from(b[start] == b'-');
            if digits > MAX_INT_DIGITS {
                return Some(Err(Fail::Value(
                    JsonError::IntegerTooLarge(digits).to_string(),
                )));
            }
        }
        Some(Ok(i))
    }

    /// `scanstring_unicode` after the opening quote at `i - 1`; returns the offset past the closing quote.
    fn string(&self, mut i: usize) -> Result<usize, Fail> {
        let b = self.b;
        let begin = i - 1;
        loop {
            let Some(&c) = b.get(i) else {
                return Err(Fail::At("Unterminated string starting at", begin));
            };
            match c {
                b'"' => return Ok(i + 1),
                b'\\' => {
                    i += 1;
                    let Some(&e) = b.get(i) else {
                        return Err(Fail::At("Unterminated string starting at", begin));
                    };
                    if e != b'u' {
                        if !matches!(e, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                            // `end - 2`: the backslash.
                            return Err(Fail::At("Invalid \\escape", i - 1));
                        }
                        i += 1;
                        continue;
                    }
                    i += 1;
                    let end = i + 4;
                    if end > b.len() {
                        return Err(Fail::At("Invalid \\uXXXX escape", i - 1));
                    }
                    let hi = self
                        .hex4(i)
                        .ok_or(Fail::At("Invalid \\uXXXX escape", i - 1))?;
                    i = end;
                    if (0xd800..=0xdbff).contains(&hi)
                        && i + 6 < b.len()
                        && b[i] == b'\\'
                        && b[i + 1] == b'u'
                    {
                        let lo = self
                            .hex4(i + 2)
                            .ok_or(Fail::At("Invalid \\uXXXX escape", i + 1))?;
                        if (0xdc00..=0xdfff).contains(&lo) {
                            i += 6;
                        }
                    }
                }
                0..=0x1f => return Err(Fail::At("Invalid control character at", i)),
                _ => i += 1,
            }
        }
    }

    fn hex4(&self, i: usize) -> Option<u32> {
        let h = self.b.get(i..i + 4)?;
        if !h.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()
    }

    fn object(&self, mut i: usize, depth: usize) -> Result<usize, Fail> {
        self.too_deep(depth)?;
        i = self.skip_ws(i);
        if self.b.get(i) == Some(&b'}') {
            return Ok(i + 1);
        }
        loop {
            if self.b.get(i) != Some(&b'"') {
                return Err(Fail::At(
                    "Expecting property name enclosed in double quotes",
                    i,
                ));
            }
            i = self.string(i + 1)?;
            i = self.skip_ws(i);
            if self.b.get(i) != Some(&b':') {
                return Err(Fail::At("Expecting ':' delimiter", i));
            }
            i = self.skip_ws(i + 1);
            i = self.value(i, depth)?;
            i = self.skip_ws(i);
            match self.b.get(i) {
                Some(b'}') => return Ok(i + 1),
                Some(b',') => {}
                _ => return Err(Fail::At("Expecting ',' delimiter", i)),
            }
            let comma = i;
            i = self.skip_ws(i + 1);
            if self.b.get(i) == Some(&b'}') {
                return Err(Fail::At(
                    "Illegal trailing comma before end of object",
                    comma,
                ));
            }
        }
    }

    fn array(&self, mut i: usize, depth: usize) -> Result<usize, Fail> {
        self.too_deep(depth)?;
        i = self.skip_ws(i);
        if self.b.get(i) == Some(&b']') {
            return Ok(i + 1);
        }
        loop {
            i = self.value(i, depth)?;
            i = self.skip_ws(i);
            match self.b.get(i) {
                Some(b']') => return Ok(i + 1),
                Some(b',') => {}
                _ => return Err(Fail::At("Expecting ',' delimiter", i)),
            }
            let comma = i;
            i = self.skip_ws(i + 1);
            if self.b.get(i) == Some(&b']') {
                return Err(Fail::At(
                    "Illegal trailing comma before end of array",
                    comma,
                ));
            }
        }
    }

    /// Python scans on past any depth its recursion limit allows (about 1000),
    /// so a syntax error after a deep prefix is still a `JSONDecodeError`. The
    /// scan therefore keeps going; a text that is deeper than the state
    /// reader's limit (127) and otherwise valid is refused afterwards by
    /// `parse_state` (`OutOfDomain`). Only this bound keeps the recursion
    /// itself from overflowing the stack.
    fn too_deep(&self, depth: usize) -> Result<(), Fail> {
        if depth > MAX_SCAN_DEPTH {
            return Err(Fail::Depth);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(text: &str) -> String {
        loads(text).unwrap_err().to_string()
    }

    #[test]
    fn messages() {
        assert_eq!(err(""), "Expecting value: line 1 column 1 (char 0)");
        assert_eq!(
            err("{"),
            "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"
        );
        assert_eq!(
            err("[1,]"),
            "Illegal trailing comma before end of array: line 1 column 3 (char 2)"
        );
        assert_eq!(err("{} x"), "Extra data: line 1 column 4 (char 3)");
        assert_eq!(
            err("\"a\nb\""),
            "Invalid control character at: line 1 column 3 (char 2)"
        );
    }

    #[test]
    fn values() {
        assert_eq!(
            loads(" {\"a\": [1, -3, null]} ").unwrap().to_string(),
            "{\"a\":[1,-3,null]}"
        );
        assert!(matches!(loads("1.5"), Err(LoadsError::OutOfDomain(_))));
        assert!(matches!(loads("NaN"), Err(LoadsError::OutOfDomain(_))));
    }
}
