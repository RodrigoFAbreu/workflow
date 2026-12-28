//! `json.loads(str)` as the frozen Python reads JSON: the exact
//! `JSONDecodeError` text and position, then the value. This is the one JSON
//! reader of `workflow-core` (D-011): [`crate::json::parse_state`] and the
//! state reader ([`crate::state_reader::load_json`]) sit on it.
//!
//! The reader is one pass over the text that follows CPython's C scanner
//! (`_json.c`) step by step, so the error class, text and position are
//! Python's, and builds the D-008 ordered [`Value`] directly: numbers keep
//! their literal text (`arbitrary_precision`), a duplicate key keeps its first
//! position with the last value, as Python's `dict` does. It is iterative (an
//! explicit stack), so no input can overflow the Rust stack.
//!
//! What Python reads but a [`Value`] cannot represent faithfully is refused
//! only after the whole text scanned cleanly (Python would have raised a later
//! syntax error first): a float, `NaN`/`Infinity` (D-007, `DIV-FLOAT`), a lone
//! surrogate escape (D-006, `DIV-LONE-SURROGATE`) and a document nested deeper
//! than [`MAX_READ_DEPTH`] (D-011, `DIV-NESTING`). These are
//! [`LoadsError::OutOfDomain`].

use serde_json::{Map, Number, Value};

use crate::json::{JsonError, MAX_INT_DIGITS};

/// The deepest container nesting the reader builds into a [`Value`]; a deeper
/// document is scanned to the end (so its syntax errors are still Python's) and
/// then refused. Python's own boundary is a `RecursionError` that depends on the
/// stack size (about 52,150 levels at 8 MB, 25,900 at 4 MB), so the reader is
/// exact up to a depth under both; the limit also keeps a recursive drop, clone
/// or compare of the built value within a test thread's stack.
pub const MAX_READ_DEPTH: usize = 1000;

/// Why `json.loads` did not produce a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadsError {
    /// `json.JSONDecodeError`; the text is `str(exc)`.
    Decode(String),
    /// `ValueError` (an integer over the 4300-digit limit); the text is `str(exc)`.
    Value(String),
    /// Valid for Python, refused by the reader (D-007); the text is the reader's.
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

/// The structured failure of one read; [`LoadsError`] and [`JsonError`] are views of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// `JSONDecodeError`, `str(exc)`.
    Decode(String),
    /// `ValueError`: an integer with this many digits (over the limit).
    TooManyDigits(usize),
    /// Python reads it, the reader refuses it.
    Refused(JsonError),
}

impl From<Failure> for LoadsError {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Decode(m) => LoadsError::Decode(m),
            Failure::TooManyDigits(n) => {
                LoadsError::Value(JsonError::IntegerTooLarge(n).to_string())
            }
            Failure::Refused(e) => LoadsError::OutOfDomain(e.to_string()),
        }
    }
}

impl From<Failure> for JsonError {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Decode(m) => JsonError::Syntax(m),
            Failure::TooManyDigits(n) => JsonError::IntegerTooLarge(n),
            Failure::Refused(e) => e,
        }
    }
}

/// `json.loads(text)` for a `str`.
pub fn loads(text: &str) -> Result<Value, LoadsError> {
    read(text, true).map_err(LoadsError::from)
}

/// The reader itself. `check_bom` is the `str` entry's own refusal of a leading
/// U+FEFF; the bytes entry decodes first and has no such check (`json.loads`
/// only tests it for `str`).
pub(crate) fn read(text: &str, check_bom: bool) -> Result<Value, Failure> {
    Parser::new(text, check_bom).run()
}

/// The codec `json.detect_encoding` picks, and the byte-order mark it consumes.
#[derive(Clone, Copy)]
enum Detected {
    Utf8,
    Utf16 { skip: usize, big_endian: bool },
    Utf32 { skip: usize, big_endian: bool },
}

/// `json.detect_encoding(b)`: byte-order marks first, then the NUL pattern of
/// the first four bytes (two for a two-byte input), else UTF-8 (with or
/// without a BOM; the caller strips it).
fn detect_encoding(b: &[u8]) -> Detected {
    if b.starts_with(&[0xff, 0xfe, 0, 0]) {
        return Detected::Utf32 {
            skip: 4,
            big_endian: false,
        };
    }
    if b.starts_with(&[0, 0, 0xfe, 0xff]) {
        return Detected::Utf32 {
            skip: 4,
            big_endian: true,
        };
    }
    if b.starts_with(&[0xff, 0xfe]) {
        return Detected::Utf16 {
            skip: 2,
            big_endian: false,
        };
    }
    if b.starts_with(&[0xfe, 0xff]) {
        return Detected::Utf16 {
            skip: 2,
            big_endian: true,
        };
    }
    if b.starts_with(b"\xef\xbb\xbf") {
        return Detected::Utf8;
    }
    if b.len() >= 4 {
        if b[0] == 0 {
            return if b[1] != 0 {
                Detected::Utf16 {
                    skip: 0,
                    big_endian: true,
                }
            } else {
                Detected::Utf32 {
                    skip: 0,
                    big_endian: true,
                }
            };
        }
        if b[1] == 0 {
            return if b[2] != 0 || b[3] != 0 {
                Detected::Utf16 {
                    skip: 0,
                    big_endian: false,
                }
            } else {
                Detected::Utf32 {
                    skip: 0,
                    big_endian: false,
                }
            };
        }
    } else if b.len() == 2 {
        if b[0] == 0 {
            return Detected::Utf16 {
                skip: 0,
                big_endian: true,
            };
        }
        if b[1] == 0 {
            return Detected::Utf16 {
                skip: 0,
                big_endian: false,
            };
        }
    }
    Detected::Utf8
}

/// `json.loads(bytes)`: `json.detect_encoding`, then a decode with
/// `surrogatepass` (UTF-8, UTF-8 with BOM, UTF-16 and UTF-32, each endian), then
/// the text reader. A lone surrogate that `surrogatepass` lets through is
/// refused only when the text otherwise parses (DIV-LONE-SURROGATE): a decode
/// error or a syntax error elsewhere is Python's own.
pub fn loads_bytes(bytes: &[u8]) -> Result<Value, LoadsBytesError> {
    loads_bytes_impl(bytes, false)
}

/// Read an object whose consumers use only its keys and string values.
/// Floating-point and non-finite numbers are represented by null.
/// One line of the archive index: a float is read as null, and a key given twice in one object is
/// an error.
pub(crate) fn loads_index_line(bytes: &[u8]) -> Result<Value, LoadsBytesError> {
    loads_bytes_impl(bytes, true)
}

fn loads_bytes_impl(bytes: &[u8], index_line: bool) -> Result<Value, LoadsBytesError> {
    let (text, lone) = match detect_encoding(bytes) {
        Detected::Utf16 { skip, big_endian } => {
            crate::pyfmt::decode_utf16_surrogatepass(bytes, skip, big_endian)
                .map_err(LoadsBytesError::Codec)?
        }
        Detected::Utf32 { skip, big_endian } => {
            crate::pyfmt::decode_utf32_surrogatepass(bytes, skip, big_endian)
                .map_err(LoadsBytesError::Codec)?
        }
        Detected::Utf8 => decode_utf8_sig(bytes)?,
    };
    let mut parser = Parser::new(&text, false);
    parser.ignore_floats = index_line;
    parser.unique_keys = index_line;
    let value = parser
        .run()
        .map_err(LoadsError::from)
        .map_err(LoadsBytesError::Loads)?;
    if lone {
        return Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(
            "an encoded UTF-16 surrogate in JSON bytes (Python decodes it with surrogatepass), outside the parity domain (D-006, DIV-LONE-SURROGATE)".into(),
        )));
    }
    Ok(value)
}

/// `bytes.decode('utf-8-sig', 'surrogatepass')`: the strict UTF-8 errors,
/// except that `surrogatepass` accepts a whole encoded surrogate (ED A0..BF 80..BF)
/// (a lone one becomes U+FFFD and sets the flag; the error positions stay the
/// offsets of the BOM-stripped bytes).
fn decode_utf8_sig(bytes: &[u8]) -> Result<(String, bool), LoadsBytesError> {
    // `utf-8-sig` strips ONE byte-order mark; a second one stays in the text.
    let skip = if bytes.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    let mut text = String::with_capacity(bytes.len() - skip);
    let mut lone = false;
    let mut at = skip;
    loop {
        match crate::pyfmt::decode_utf8_strict(&bytes[at..]) {
            Ok(t) => {
                text.push_str(&t);
                return Ok((text, lone));
            }
            Err(mut e) => {
                let bad = at + e.start;
                let tail = &bytes[bad..];
                let surrogate = matches!(tail, [0xed, 0xa0..=0xbf, 0x80..=0xbf, ..]);
                if !surrogate {
                    // `utf-8-sig` positions count from after the byte-order mark
                    e.start += at - skip;
                    e.end += at - skip;
                    return Err(LoadsBytesError::Unicode(e));
                }
                // the valid prefix of the failed decode, then the surrogate
                text.push_str(std::str::from_utf8(&bytes[at..bad]).expect("valid up to the error"));
                text.push('\u{fffd}');
                lone = true;
                at = bad + 3;
            }
        }
    }
}

/// `json.loads(bytes)` failure: a decode error before parsing, or a parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadsBytesError {
    Unicode(crate::pyfmt::Utf8DecodeError),
    /// A UTF-16 / UTF-32 decode error (`utf-16-le`...).
    Codec(crate::pyfmt::CodecDecodeError),
    Loads(LoadsError),
}

/// A decoder error at a byte offset: `(msg, pos)`.
type At = (&'static str, usize);

const WS: [u8; 4] = *b" \t\n\r";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Array,
    Object,
}

/// An open container being built.
enum Frame {
    Array(Vec<Value>),
    /// The map and the key whose value is being read.
    Object(Map<String, Value>, Option<String>),
}

struct Parser<'a> {
    text: &'a str,
    b: &'a [u8],
    check_bom: bool,
    ignore_floats: bool,
    unique_keys: bool,
    /// The first refusal of a value Python reads (reported if the scan ends cleanly).
    pending: Option<JsonError>,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, check_bom: bool) -> Self {
        Parser {
            text,
            b: text.as_bytes(),
            check_bom,
            ignore_floats: false,
            unique_keys: false,
            pending: None,
        }
    }

    /// `JSONDecodeError.__str__`: `"{msg}: line {l} column {c} (char {pos})"`, in code points.
    fn decode_error(&self, (msg, byte_pos): At) -> Failure {
        Failure::Decode(format!("{msg}: {}", self.place(byte_pos)))
    }

    /// `line L column C (char K)` of a byte offset.
    fn place(&self, byte_pos: usize) -> String {
        let prefix = &self.text[..byte_pos];
        let pos = prefix.chars().count();
        let newlines = prefix.bytes().filter(|&c| c == b'\n').count();
        let colno = match prefix.rfind('\n') {
            Some(i) => prefix[i + 1..].chars().count() + 1,
            None => pos + 1,
        };
        format!("line {} column {colno} (char {pos})", newlines + 1)
    }

    fn refuse(&mut self, why: impl FnOnce(&Self) -> JsonError) {
        if self.pending.is_none() {
            self.pending = Some(why(self));
        }
    }

    fn skip_ws(&self, mut i: usize) -> usize {
        while i < self.b.len() && WS.contains(&self.b[i]) {
            i += 1;
        }
        i
    }

    fn run(mut self) -> Result<Value, Failure> {
        match self.parse() {
            Ok(v) => match self.pending.take() {
                Some(refusal) => Err(Failure::Refused(refusal)),
                None => Ok(v),
            },
            Err(e) => Err(e),
        }
    }

    /// `JSONDecoder.decode` / `raw_decode` over the C scanner, iteratively.
    fn parse(&mut self) -> Result<Value, Failure> {
        if self.check_bom && self.text.starts_with('\u{feff}') {
            return Err(self.decode_error(("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0)));
        }
        let mut i = self.skip_ws(0);
        // One entry per open container. `frames` mirrors it while the value is
        // built; past MAX_READ_DEPTH the scan goes on without building.
        let mut kinds: Vec<Kind> = Vec::new();
        let mut frames: Vec<Frame> = Vec::new();
        let mut building = true;
        'value: loop {
            // The value starting at `i`.
            let Some(&c) = self.b.get(i) else {
                return Err(self.decode_error(("Expecting value", i)));
            };
            let mut done: Value = match c {
                b'"' => {
                    let (s, end) = self.string(i + 1, building)?;
                    i = end;
                    Value::String(s)
                }
                b'{' | b'[' => {
                    let kind = if c == b'{' { Kind::Object } else { Kind::Array };
                    if building && kinds.len() + 1 > MAX_READ_DEPTH {
                        building = false;
                        frames.clear();
                        self.refuse(|_| JsonError::ReadNestingTooDeep);
                    }
                    i = self.skip_ws(i + 1);
                    let close = if kind == Kind::Object { b'}' } else { b']' };
                    if self.b.get(i) == Some(&close) {
                        i += 1;
                        if kind == Kind::Object {
                            Value::Object(Map::new())
                        } else {
                            Value::Array(Vec::new())
                        }
                    } else {
                        kinds.push(kind);
                        if building {
                            frames.push(match kind {
                                Kind::Object => Frame::Object(Map::new(), None),
                                Kind::Array => Frame::Array(Vec::new()),
                            });
                        }
                        if kind == Kind::Object {
                            i = self.key(i, &mut frames, building)?;
                        }
                        continue 'value;
                    }
                }
                _ => {
                    let (v, end) = self.scalar(i, building)?;
                    i = end;
                    v
                }
            };
            // `done` is complete: attach it, closing containers while they end.
            loop {
                let Some(&kind) = kinds.last() else {
                    let end = self.skip_ws(i);
                    if end != self.b.len() {
                        return Err(self.decode_error(("Extra data", end)));
                    }
                    return Ok(done);
                };
                if building {
                    match frames.last_mut() {
                        Some(Frame::Array(items)) => items.push(done),
                        Some(Frame::Object(map, key)) => {
                            let known = map.insert(key.take().unwrap_or_default(), done);
                            if self.unique_keys && known.is_some() {
                                return Err(self.decode_error(("Duplicate key", i)));
                            }
                        }
                        None => {}
                    }
                }
                i = self.skip_ws(i);
                let close = if kind == Kind::Object { b'}' } else { b']' };
                match self.b.get(i) {
                    Some(&c) if c == close => {
                        i += 1;
                        kinds.pop();
                        done = if building {
                            match frames.pop() {
                                Some(Frame::Array(items)) => Value::Array(items),
                                Some(Frame::Object(map, _)) => Value::Object(map),
                                None => Value::Null,
                            }
                        } else {
                            Value::Null
                        };
                        continue;
                    }
                    Some(b',') => {
                        let comma = i;
                        i = self.skip_ws(i + 1);
                        if self.b.get(i) == Some(&close) {
                            let what = if kind == Kind::Object {
                                "object"
                            } else {
                                "array"
                            };
                            return Err(Failure::Decode(format!(
                                "Illegal trailing comma before end of {what}: {}",
                                self.place(comma)
                            )));
                        }
                        if kind == Kind::Object {
                            i = self.key(i, &mut frames, building)?;
                        }
                        continue 'value;
                    }
                    _ => return Err(self.decode_error(("Expecting ',' delimiter", i))),
                }
            }
        }
    }

    /// An object key, its `:` and the whitespace after it; returns the offset of the value.
    fn key(&mut self, i: usize, frames: &mut [Frame], building: bool) -> Result<usize, Failure> {
        if self.b.get(i) != Some(&b'"') {
            return Err(self.decode_error(("Expecting property name enclosed in double quotes", i)));
        }
        let (name, mut i) = self.string(i + 1, building)?;
        i = self.skip_ws(i);
        if self.b.get(i) != Some(&b':') {
            return Err(self.decode_error(("Expecting ':' delimiter", i)));
        }
        if let Some(Frame::Object(_, key)) = frames.last_mut() {
            *key = Some(name);
        }
        Ok(self.skip_ws(i + 1))
    }

    /// `scan_once` for a scalar at `i`: the value and its end offset. A value
    /// that cannot start is `StopIteration(i)`, reported as "Expecting value".
    fn scalar(&mut self, i: usize, building: bool) -> Result<(Value, usize), Failure> {
        let rest = &self.b[i..];
        match self.b[i] {
            b'n' if rest.starts_with(b"null") => Ok((Value::Null, i + 4)),
            b't' if rest.starts_with(b"true") => Ok((Value::Bool(true), i + 4)),
            b'f' if rest.starts_with(b"false") => Ok((Value::Bool(false), i + 5)),
            b'N' if rest.starts_with(b"NaN") => Ok((self.non_finite("NaN"), i + 3)),
            b'I' if rest.starts_with(b"Infinity") => Ok((self.non_finite("Infinity"), i + 8)),
            b'-' if rest.starts_with(b"-Infinity") => Ok((self.non_finite("-Infinity"), i + 9)),
            _ => self.number(i, building),
        }
    }

    fn non_finite(&mut self, token: &str) -> Value {
        if !self.ignore_floats {
            self.refuse(|_| JsonError::FloatRefused(token.to_string()));
        }
        Value::Null
    }

    /// `_match_number_unicode`; the number is built from its literal text.
    fn number(&mut self, start: usize, building: bool) -> Result<(Value, usize), Failure> {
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
            _ => return Err(self.decode_error(("Expecting value", start))),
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
        let token = &self.text[start..i];
        if is_float {
            return Ok((self.non_finite(token), i));
        }
        let digits = int_end - start - usize::from(b[start] == b'-');
        if digits > MAX_INT_DIGITS {
            return Err(Failure::TooManyDigits(digits));
        }
        if !building {
            return Ok((Value::Null, i));
        }
        let number: Number = token.parse().expect("a JSON integer token parses");
        Ok((Value::Number(number), i))
    }

    /// `scanstring_unicode` after the opening quote at `i - 1`; returns the
    /// decoded text (empty when `build` is false) and the offset past the closing quote.
    fn string(&mut self, mut i: usize, build: bool) -> Result<(String, usize), Failure> {
        let begin = i - 1;
        let mut out = String::new();
        let mut run = i;
        loop {
            let Some(&c) = self.b.get(i) else {
                return Err(self.decode_error(("Unterminated string starting at", begin)));
            };
            match c {
                b'"' => {
                    if build {
                        out.push_str(&self.text[run..i]);
                    }
                    return Ok((out, i + 1));
                }
                b'\\' => {
                    if build {
                        out.push_str(&self.text[run..i]);
                    }
                    let esc = i;
                    i += 1;
                    let Some(&e) = self.b.get(i) else {
                        return Err(self.decode_error(("Unterminated string starting at", begin)));
                    };
                    if e != b'u' {
                        let ch = match e {
                            b'"' => '"',
                            b'\\' => '\\',
                            b'/' => '/',
                            b'b' => '\u{8}',
                            b'f' => '\u{c}',
                            b'n' => '\n',
                            b'r' => '\r',
                            b't' => '\t',
                            // `end - 2`: the backslash.
                            _ => return Err(self.decode_error(("Invalid \\escape", esc))),
                        };
                        out.push(ch);
                        i += 1;
                        run = i;
                        continue;
                    }
                    i += 1;
                    let end = i + 4;
                    if end > self.b.len() {
                        return Err(self.decode_error(("Invalid \\uXXXX escape", i - 1)));
                    }
                    let hi = self
                        .hex4(i)
                        .ok_or_else(|| self.decode_error(("Invalid \\uXXXX escape", i - 1)))?;
                    i = end;
                    let mut code = hi;
                    if (0xd800..=0xdbff).contains(&hi)
                        // CPython compares in code points: more than six remain.
                        && self.text[i..].chars().nth(6).is_some()
                        && self.b[i] == b'\\'
                        && self.b[i + 1] == b'u'
                    {
                        let lo = self
                            .hex4(i + 2)
                            .ok_or_else(|| self.decode_error(("Invalid \\uXXXX escape", i + 1)))?;
                        if (0xdc00..=0xdfff).contains(&lo) {
                            code = 0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00);
                            i += 6;
                        }
                    }
                    match char::from_u32(code) {
                        Some(ch) => out.push(ch),
                        None => self.refuse(|p| {
                            JsonError::LoneSurrogate(format!("\\u{code:04x} at {}", p.place(esc)))
                        }),
                    }
                    run = i;
                }
                0..=0x1f => return Err(self.decode_error(("Invalid control character at", i))),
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

    #[test]
    fn duplicate_keys_keep_the_first_position_and_the_last_value() {
        let v = loads(r#"{"a": 1, "b": 2, "a": 3}"#).unwrap();
        assert_eq!(v.to_string(), r#"{"a":3,"b":2}"#);
    }

    #[test]
    fn big_integers_keep_their_digits() {
        let v = loads("[123456789012345678901234567890, -0]").unwrap();
        assert_eq!(v.to_string(), "[123456789012345678901234567890,-0]");
    }

    #[test]
    fn a_syntax_error_wins_over_an_earlier_refusal() {
        assert_eq!(
            err("[1.5, \"\\ud800\", ]"),
            "Illegal trailing comma before end of array: line 1 column 15 (char 14)"
        );
        assert!(matches!(
            loads("[\"\\ud800\", 1.5]"),
            Err(LoadsError::OutOfDomain(m)) if m.contains("surrogate")
        ));
    }

    #[test]
    fn deep_nesting_never_recurses() {
        // Far past any recursion: scanned iteratively, syntax errors still Python's.
        let n = 200_000;
        let ok = format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(
            matches!(loads(&ok), Err(LoadsError::OutOfDomain(m)) if m.contains("nests deeper"))
        );
        assert_eq!(
            err(&format!("{}x", "{\"a\":".repeat(n))),
            format!(
                "Expecting value: line 1 column {} (char {})",
                5 * n + 1,
                5 * n
            )
        );
        assert_eq!(
            err(&"[".repeat(n)),
            format!("Expecting value: line 1 column {} (char {})", n + 1, n)
        );
    }

    #[test]
    fn a_built_value_of_the_limit_depth_drops_on_a_small_stack() {
        let t = format!(
            "{}1{}",
            "[".repeat(MAX_READ_DEPTH),
            "]".repeat(MAX_READ_DEPTH)
        );
        // Debug builds use the most stack: a 2 MB thread is the default of a test thread.
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let v = loads(&t).unwrap();
                let w = v.clone();
                assert_eq!(v, w);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
