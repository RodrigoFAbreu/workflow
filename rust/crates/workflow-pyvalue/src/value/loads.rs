//! `json.loads`, floats included.
//!
//! The scanner follows `workflow_core::pyjson`, the Python-exact reader of the Workflow, step by
//! step (it follows CPython's `_json.c`), and shares its error types. It differs in two points: a
//! number with a fraction or an exponent, `NaN` and the infinities are read as Python's floats, and
//! an `object_pairs_hook` can be given.
//!
//! As there, two things Python reads are refused after the whole text scanned cleanly, so an error
//! Python raises for a later part wins: a lone surrogate (D-006) and a document that nests deeper
//! than `MAX_READ_DEPTH` levels (D-011). Both are [`LoadsError::OutOfDomain`]. A lone surrogate is
//! refused even where a repeated key then drops the value that holds it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::convert::Infallible;

use workflow_core::json::{JsonError, MAX_INT_DIGITS};
use workflow_core::pyfmt::{
    decode_utf16_surrogatepass, decode_utf32_surrogatepass, decode_utf8_strict,
};
use workflow_core::pyjson::{LoadsBytesError, LoadsError, MAX_READ_DEPTH};

use super::Value;

/// The `list[tuple[str, Any]]` an `object_pairs_hook` gets: every member as written.
pub type Pairs = Vec<(String, Value)>;

/// Why [`loads_with_pairs_hook`] gave no value: the reader's error or the hook's own.
#[derive(Debug, Clone, PartialEq)]
pub enum HookError<E> {
    Loads(LoadsError),
    Hook(E),
}

impl<E> From<LoadsError> for HookError<E> {
    fn from(e: LoadsError) -> Self {
        HookError::Loads(e)
    }
}

/// `json.loads(text)` for a `str`.
pub fn loads(text: &str) -> Result<Value, LoadsError> {
    if text.starts_with('\u{feff}') {
        return Err(LoadsError::Decode(
            "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".into(),
        ));
    }
    loads_decoded(text)
}

/// [`loads`] for the output of a program that names files: Python reads a byte of a name that is
/// not UTF-8 as one surrogate, U+DC80 to U+DCFF, and prints that as an escape. Such an escape is
/// taken, and the text holds it as it was written, `\udce9` for the byte E9, as
/// [`path_text`](workflow_core::pyfmt::os::path_text) spells it too. Any other lone surrogate
/// stands for no byte and is refused.
pub fn loads_naming_files(text: &str) -> Result<Value, LoadsError> {
    if text.starts_with('\u{feff}') {
        return loads(text);
    }
    let hook = |pairs| Ok::<_, Infallible>(dict_from_pairs(pairs));
    let mut parser = Parser::new(text, hook);
    parser.byte_escapes = true;
    without_hook(parser.run())
}

/// `json.loads(text, object_pairs_hook=hook)` for a `str`.
///
/// Python calls the hook when an object ends, so its error comes before a syntax error further on;
/// so it is here. The hook is not called for an object with a lone surrogate in one of its keys,
/// nor past the depth limit: such a document is refused anyway.
pub fn loads_with_pairs_hook<E>(
    text: &str,
    hook: impl FnMut(Pairs) -> Result<Value, E>,
) -> Result<Value, HookError<E>> {
    if text.starts_with('\u{feff}') {
        return Err(HookError::Loads(loads(text).expect_err("a BOM is refused")));
    }
    Parser::new(text, hook).run()
}

/// `json.loads(data)` for `bytes`: `json.detect_encoding`, a decode with `surrogatepass`, then the
/// reader. Python has no check for a second byte-order mark here; it is a syntax error.
pub fn loads_bytes(bytes: &[u8]) -> Result<Value, LoadsBytesError> {
    let (text, lone) = match detect_encoding(bytes) {
        Encoding::Utf16 { skip, big_endian } => {
            decode_utf16_surrogatepass(bytes, skip, big_endian).map_err(LoadsBytesError::Codec)?
        }
        Encoding::Utf32 { skip, big_endian } => {
            decode_utf32_surrogatepass(bytes, skip, big_endian).map_err(LoadsBytesError::Codec)?
        }
        Encoding::Utf8 => decode_utf8_sig(bytes)?,
    };
    let value = loads_decoded(&text).map_err(LoadsBytesError::Loads)?;
    if lone {
        return Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(
            JsonError::LoneSurrogate("an encoded surrogate in the bytes".into()).to_string(),
        )));
    }
    Ok(value)
}

/// `dict(pairs)`: a repeated key keeps its first position and its last value.
pub fn dict_from_pairs(pairs: Pairs) -> Value {
    let mut at: HashMap<String, usize> = HashMap::with_capacity(pairs.len());
    let mut items: Pairs = Vec::with_capacity(pairs.len());
    for (key, value) in pairs {
        match at.get(&key) {
            Some(&i) => items[i].1 = value,
            None => {
                at.insert(key.clone(), items.len());
                items.push((key, value));
            }
        }
    }
    Value::Dict(items)
}

/// `sorted({key for key in keys if keys.count(key) > 1})`, the check the Controller's hooks make.
pub fn duplicate_keys(pairs: &[(String, Value)]) -> Vec<String> {
    let mut seen = HashSet::new();
    let repeated: BTreeSet<&str> = pairs
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| !seen.insert(*key))
        .collect();
    repeated.into_iter().map(str::to_string).collect()
}

fn loads_decoded(text: &str) -> Result<Value, LoadsError> {
    let hook = |pairs| Ok::<_, Infallible>(dict_from_pairs(pairs));
    without_hook(Parser::new(text, hook).run())
}

fn without_hook(read: Result<Value, HookError<Infallible>>) -> Result<Value, LoadsError> {
    read.map_err(|e| match e {
        HookError::Loads(e) => e,
        HookError::Hook(never) => match never {},
    })
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Utf16 { skip: usize, big_endian: bool },
    Utf32 { skip: usize, big_endian: bool },
}

/// `json.detect_encoding(b)`: the byte-order marks, then the NUL pattern of the first bytes.
fn detect_encoding(b: &[u8]) -> Encoding {
    let utf16 = |skip, big_endian| Encoding::Utf16 { skip, big_endian };
    let utf32 = |skip, big_endian| Encoding::Utf32 { skip, big_endian };
    match b {
        [0xff, 0xfe, 0, 0, ..] => utf32(4, false),
        [0, 0, 0xfe, 0xff, ..] => utf32(4, true),
        [0xff, 0xfe, ..] => utf16(2, false),
        [0xfe, 0xff, ..] => utf16(2, true),
        [0xef, 0xbb, 0xbf, ..] => Encoding::Utf8,
        [0, 0, _, _, ..] => utf32(0, true),
        [0, _, _, _, ..] => utf16(0, true),
        [_, 0, 0, 0, ..] => utf32(0, false),
        [_, 0, _, _, ..] => utf16(0, false),
        [0, _] => utf16(0, true),
        [_, 0] => utf16(0, false),
        _ => Encoding::Utf8,
    }
}

/// `bytes.decode("utf-8-sig", "surrogatepass")`; a lone surrogate becomes U+FFFD and sets the flag.
fn decode_utf8_sig(bytes: &[u8]) -> Result<(String, bool), LoadsBytesError> {
    // One byte-order mark is stripped; error positions count from after it.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut text = String::with_capacity(bytes.len());
    let mut lone = false;
    let mut at = 0;
    loop {
        match std::str::from_utf8(&bytes[at..]) {
            Ok(rest) => {
                text.push_str(rest);
                return Ok((text, lone));
            }
            Err(e) => {
                let bad = at + e.valid_up_to();
                if !matches!(bytes[bad..], [0xed, 0xa0..=0xbf, 0x80..=0xbf, ..]) {
                    let mut e = decode_utf8_strict(&bytes[at..]).expect_err("not UTF-8");
                    e.start += at;
                    e.end += at;
                    return Err(LoadsBytesError::Unicode(e));
                }
                text.push_str(std::str::from_utf8(&bytes[at..bad]).expect("valid up to here"));
                text.push('\u{fffd}');
                lone = true;
                at = bad + 3;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Array,
    Object,
}

impl Kind {
    fn close(self) -> u8 {
        match self {
            Kind::Array => b']',
            Kind::Object => b'}',
        }
    }
}

/// An open container being built.
enum Frame {
    Array(Vec<Value>),
    Object {
        pairs: Pairs,
        /// The key whose value is being read.
        key: String,
        /// One of the keys held a lone surrogate, so the keys are not Python's.
        surrogate_key: bool,
    },
}

struct Parser<'a, H> {
    text: &'a str,
    b: &'a [u8],
    hook: H,
    /// The first refusal of what Python reads, reported if the scan ends cleanly.
    refusal: Option<JsonError>,
    /// The escape of a byte in a file name is no refusal ([`loads_naming_files`]).
    byte_escapes: bool,
}

impl<'a, E, H: FnMut(Pairs) -> Result<Value, E>> Parser<'a, H> {
    fn new(text: &'a str, hook: H) -> Self {
        Parser {
            text,
            b: text.as_bytes(),
            hook,
            refusal: None,
            byte_escapes: false,
        }
    }

    fn run(mut self) -> Result<Value, HookError<E>> {
        let value = self.document()?;
        match self.refusal {
            Some(refusal) => Err(LoadsError::OutOfDomain(refusal.to_string()).into()),
            None => Ok(value),
        }
    }

    /// `JSONDecodeError(msg, doc, pos)`; positions are code points.
    fn error(&self, msg: &str, at: usize) -> LoadsError {
        LoadsError::Decode(format!("{msg}: {}", self.place(at)))
    }

    /// `line L column C (char K)` of a byte offset.
    fn place(&self, at: usize) -> String {
        let before = &self.text[..at];
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let column = before[start..].chars().count() + 1;
        format!(
            "line {line} column {column} (char {})",
            before.chars().count()
        )
    }

    fn skip_ws(&self, mut i: usize) -> usize {
        while matches!(self.b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            i += 1;
        }
        i
    }

    /// `JSONDecoder.decode` over `scan_once`, with an explicit stack.
    fn document(&mut self) -> Result<Value, HookError<E>> {
        let mut i = self.skip_ws(0);
        // One entry per open container. `frames` mirrors it until the depth limit is passed; from
        // there the scan goes on without building.
        let mut kinds: Vec<Kind> = Vec::new();
        let mut frames: Vec<Frame> = Vec::new();
        let mut building = true;
        'value: loop {
            let mut done = match self.b.get(i) {
                None => return Err(self.error("Expecting value", i).into()),
                Some(b'"') => {
                    let (text, end, _) = self.string(i + 1)?;
                    i = end;
                    Value::Str(text)
                }
                Some(&open @ (b'{' | b'[')) => {
                    let kind = if open == b'{' {
                        Kind::Object
                    } else {
                        Kind::Array
                    };
                    if kinds.len() == MAX_READ_DEPTH && building {
                        building = false;
                        frames.clear();
                        self.refusal.get_or_insert(JsonError::ReadNestingTooDeep);
                    }
                    i = self.skip_ws(i + 1);
                    if self.b.get(i) != Some(&kind.close()) {
                        kinds.push(kind);
                        if building {
                            frames.push(match kind {
                                Kind::Array => Frame::Array(Vec::new()),
                                Kind::Object => Frame::Object {
                                    pairs: Vec::new(),
                                    key: String::new(),
                                    surrogate_key: false,
                                },
                            });
                        }
                        if kind == Kind::Object {
                            i = self.key(i, frames.last_mut())?;
                        }
                        continue 'value;
                    }
                    i += 1;
                    match kind {
                        Kind::Array => Value::List(Vec::new()),
                        Kind::Object if building => {
                            (self.hook)(Vec::new()).map_err(HookError::Hook)?
                        }
                        Kind::Object => Value::None,
                    }
                }
                Some(_) => {
                    let (value, end) = self.scalar(i)?;
                    i = end;
                    value
                }
            };
            // `done` is complete: attach it, and close the containers that end here.
            loop {
                let Some(&kind) = kinds.last() else {
                    let end = self.skip_ws(i);
                    if end != self.b.len() {
                        return Err(self.error("Extra data", end).into());
                    }
                    return Ok(done);
                };
                match frames.last_mut() {
                    Some(Frame::Array(items)) => items.push(done),
                    Some(Frame::Object { pairs, key, .. }) => {
                        pairs.push((std::mem::take(key), done));
                    }
                    None => {}
                }
                i = self.skip_ws(i);
                match self.b.get(i) {
                    Some(&c) if c == kind.close() => {
                        i += 1;
                        kinds.pop();
                        done = match frames.pop() {
                            Some(Frame::Array(items)) => Value::List(items),
                            Some(Frame::Object {
                                pairs,
                                surrogate_key: true,
                                ..
                            }) => dict_from_pairs(pairs),
                            Some(Frame::Object { pairs, .. }) => {
                                (self.hook)(pairs).map_err(HookError::Hook)?
                            }
                            None => Value::None,
                        };
                    }
                    Some(b',') => {
                        let comma = i;
                        i = self.skip_ws(i + 1);
                        if self.b.get(i) == Some(&kind.close()) {
                            let what = match kind {
                                Kind::Array => "array",
                                Kind::Object => "object",
                            };
                            let msg = format!("Illegal trailing comma before end of {what}");
                            return Err(self.error(&msg, comma).into());
                        }
                        if kind == Kind::Object {
                            i = self.key(i, frames.last_mut())?;
                        }
                        continue 'value;
                    }
                    _ => return Err(self.error("Expecting ',' delimiter", i).into()),
                }
            }
        }
    }

    /// An object key, its `:` and the blanks after it; returns where the value starts.
    fn key(&mut self, i: usize, frame: Option<&mut Frame>) -> Result<usize, LoadsError> {
        if self.b.get(i) != Some(&b'"') {
            return Err(self.error("Expecting property name enclosed in double quotes", i));
        }
        let (name, end, surrogate) = self.string(i + 1)?;
        let i = self.skip_ws(end);
        if self.b.get(i) != Some(&b':') {
            return Err(self.error("Expecting ':' delimiter", i));
        }
        if let Some(Frame::Object {
            key, surrogate_key, ..
        }) = frame
        {
            *key = name;
            *surrogate_key |= surrogate;
        }
        Ok(self.skip_ws(i + 1))
    }

    /// `scan_once` for anything but a string or a container.
    fn scalar(&self, i: usize) -> Result<(Value, usize), LoadsError> {
        for (token, value) in [
            ("null", Value::None),
            ("true", Value::Bool(true)),
            ("false", Value::Bool(false)),
            ("NaN", Value::Float(f64::NAN)),
            ("Infinity", Value::Float(f64::INFINITY)),
            ("-Infinity", Value::Float(f64::NEG_INFINITY)),
        ] {
            if self.b[i..].starts_with(token.as_bytes()) {
                return Ok((value, i + token.len()));
            }
        }
        self.number(i)
    }

    /// `_match_number_unicode`.
    fn number(&self, start: usize) -> Result<(Value, usize), LoadsError> {
        let digits = |mut i: usize| {
            while matches!(self.b.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
            i
        };
        let first = start + usize::from(self.b[start] == b'-');
        let int_end = match self.b.get(first) {
            Some(b'0') => first + 1,
            Some(b'1'..=b'9') => digits(first),
            _ => return Err(self.error("Expecting value", start)),
        };
        let mut end = int_end;
        if self.b.get(end) == Some(&b'.') && digits(end + 1) > end + 1 {
            end = digits(end + 1);
        }
        if matches!(self.b.get(end), Some(b'e' | b'E')) {
            let exponent = end + 1 + usize::from(matches!(self.b.get(end + 1), Some(b'+' | b'-')));
            if digits(exponent) > exponent {
                end = digits(exponent);
            }
        }
        let token = &self.text[start..end];
        if end != int_end {
            // Correctly rounded like Python's; too large is an infinity in both.
            let x: f64 = token.parse().expect("a JSON number is a float literal");
            return Ok((Value::Float(x), end));
        }
        if int_end - first > MAX_INT_DIGITS {
            let e = JsonError::IntegerTooLarge(int_end - first);
            return Err(LoadsError::Value(e.to_string()));
        }
        let token = if token == "-0" { "0" } else { token };
        Ok((Value::Int(token.to_string()), end))
    }

    /// `scanstring_unicode` after the opening quote at `i - 1`: the text, the offset past the
    /// closing quote and whether a lone surrogate was in it (U+FFFD stands for it).
    fn string(&mut self, mut i: usize) -> Result<(String, usize, bool), LoadsError> {
        let begin = i - 1;
        let unterminated = "Unterminated string starting at";
        let mut out = String::new();
        let mut lone = false;
        let mut run = i;
        loop {
            match self.b.get(i) {
                None => return Err(self.error(unterminated, begin)),
                Some(b'"') => {
                    out.push_str(&self.text[run..i]);
                    return Ok((out, i + 1, lone));
                }
                Some(0..=0x1f) => return Err(self.error("Invalid control character at", i)),
                Some(b'\\') => {
                    out.push_str(&self.text[run..i]);
                    let escape = i;
                    let c = match self.b.get(i + 1) {
                        None => return Err(self.error(unterminated, begin)),
                        Some(b'u') => {
                            let (code, end) = self.unicode_escape(i + 2)?;
                            i = end;
                            if self.byte_escapes && matches!(code, 0xdc80..=0xdcff) {
                                out.push_str(&format!("\\u{code:04x}"));
                                run = i;
                                continue;
                            }
                            char::from_u32(code).unwrap_or_else(|| {
                                lone = true;
                                if self.refusal.is_none() {
                                    let what = format!("\\u{code:04x} at {}", self.place(escape));
                                    self.refusal = Some(JsonError::LoneSurrogate(what));
                                }
                                '\u{fffd}'
                            })
                        }
                        Some(&e) => {
                            i += 2;
                            match e {
                                b'"' | b'\\' | b'/' => char::from(e),
                                b'b' => '\u{8}',
                                b'f' => '\u{c}',
                                b'n' => '\n',
                                b'r' => '\r',
                                b't' => '\t',
                                _ => return Err(self.error("Invalid \\escape", escape)),
                            }
                        }
                    };
                    out.push(c);
                    run = i;
                }
                Some(_) => i += 1,
            }
        }
    }

    /// The `XXXX` of a `\u` escape at `i`, with the low half of a pair: the code point (a
    /// surrogate when it is a lone one) and the offset past it.
    fn unicode_escape(&self, i: usize) -> Result<(u32, usize), LoadsError> {
        let invalid = |at: usize| self.error("Invalid \\uXXXX escape", at);
        let high = self.hex4(i).ok_or_else(|| invalid(i - 1))?;
        let next = i + 4;
        if (0xd800..=0xdbff).contains(&high)
            && self.b[next..].starts_with(b"\\u")
            // CPython looks for the pair only when more than six code points remain.
            && self.text[next..].chars().nth(6).is_some()
        {
            let low = self.hex4(next + 2).ok_or_else(|| invalid(next + 1))?;
            if (0xdc00..=0xdfff).contains(&low) {
                let code = 0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00);
                return Ok((code, next + 6));
            }
        }
        Ok((high, next))
    }

    fn hex4(&self, i: usize) -> Option<u32> {
        let hex = self.b.get(i..i + 4)?;
        hex.iter()
            .try_fold(0, |code, &h| Some(code * 16 + char::from(h).to_digit(16)?))
    }
}

#[cfg(test)]
mod tests {
    use super::super::dumps;
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn text(source: &str) -> String {
        dumps(&loads(source).unwrap()).unwrap()
    }

    #[test]
    fn numbers() {
        assert_eq!(
            text("[1.5, 2E3, -0, -0.0, 1e999, NaN, -Infinity, 12345678901234567890]"),
            "[1.5, 2000.0, 0, -0.0, Infinity, NaN, -Infinity, 12345678901234567890]"
        );
        let e = loads(&"1".repeat(4301)).unwrap_err();
        assert_eq!(e.class_name(), "ValueError");
        assert!(e.message().contains("value has 4301 digits"));
    }

    #[test]
    fn duplicate_keys_keep_the_first_position_and_the_last_value() {
        assert_eq!(text(r#"{"a": 1, "b": 2, "a": 3}"#), r#"{"a": 3, "b": 2}"#);
    }

    #[test]
    fn a_hook_refuses_duplicate_keys() {
        let hook = |pairs: Pairs| {
            let repeated = duplicate_keys(&pairs);
            if repeated.is_empty() {
                Ok(dict_from_pairs(pairs))
            } else {
                Err(repeated)
            }
        };
        assert!(loads_with_pairs_hook(r#"{"a": {}, "b": {"a": 1}}"#, hook).is_ok());
        // The hook's error comes before the syntax error behind the object.
        assert_eq!(
            loads_with_pairs_hook(r#"[{"b": 1, "a": 1, "b": 2, "a": 3}, x"#, hook),
            Err(HookError::Hook(vec!["a".to_string(), "b".to_string()]))
        );
        // Two different lone surrogates are not one key.
        assert!(matches!(
            loads_with_pairs_hook(r#"{"\ud800": 1, "\ud801": 2}"#, hook),
            Err(HookError::Loads(LoadsError::OutOfDomain(_)))
        ));
        assert!(matches!(
            loads_with_pairs_hook("\u{feff}{}", hook),
            Err(HookError::Loads(LoadsError::Decode(_)))
        ));
    }

    #[test]
    fn a_syntax_error_wins_over_a_refusal() {
        let deep = "[".repeat(MAX_READ_DEPTH + 1);
        for source in [r#"["\ud800", x"#.to_string(), format!("{deep}x")] {
            assert!(matches!(loads(&source), Err(LoadsError::Decode(_))));
        }
        let closed = format!("{deep}{}", "]".repeat(MAX_READ_DEPTH + 1));
        for source in [r#"["\ud800"]"#, &closed] {
            assert!(matches!(loads(source), Err(LoadsError::OutOfDomain(_))));
        }
        assert!(loads(&closed[1..closed.len() - 1]).is_ok());
    }

    #[test]
    fn a_byte_of_a_file_name_is_an_escape() {
        use workflow_core::pyfmt::os::path_text;
        // As Python prints it: every byte that is no UTF-8 by itself, one at a time and in a row.
        for byte in 0x80..=0xff_u8 {
            let name = OsStr::from_bytes(&[b'a', byte, byte, b'b']).to_owned();
            let printed = format!(r#"["a\udc{byte:02x}\udc{byte:02X}b"]"#);
            let read = loads_naming_files(&printed).unwrap();
            let held = Value::Str(path_text(Path::new(&name)));
            assert_eq!(read, Value::List(vec![held]), "{byte:x}");
            assert!(matches!(loads(&printed), Err(LoadsError::OutOfDomain(_))));
        }
        // What stands for no byte is refused, wherever it is.
        for code in [0xd800, 0xdbff, 0xdc00, 0xdc7f, 0xdd00, 0xdfff] {
            for text in [
                format!(r#"["\udce9\u{code:04x}"]"#),
                format!(r#"{{"\u{code:04x}": 1}}"#),
            ] {
                let read = loads_naming_files(&text);
                assert!(matches!(read, Err(LoadsError::OutOfDomain(_))), "{text}");
            }
        }
        // A pair is one character, and the rest is as in the plain reader.
        for text in [
            r#"["\ud83d\udce9", "\\udce9", 1.5]"#,
            "\u{feff}[]",
            "[",
            r#"["\udcg0"]"#,
        ] {
            assert_eq!(loads_naming_files(text), loads(text), "{text}");
        }
    }

    #[test]
    fn bytes() {
        assert_eq!(
            loads_bytes(b"\xef\xbb\xbf[1.5]"),
            Ok(loads("[1.5]").unwrap())
        );
        assert_eq!(loads_bytes(b"[\x001\x00]\x00"), Ok(loads("[1]").unwrap()));
        assert!(matches!(
            loads_bytes(b"\"\xff\""),
            Err(LoadsBytesError::Unicode(_))
        ));
        assert!(matches!(
            loads_bytes(b"\"\xed\xa0\x80\""),
            Err(LoadsBytesError::Loads(LoadsError::OutOfDomain(_)))
        ));
    }
}
