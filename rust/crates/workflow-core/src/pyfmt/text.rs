//! Text helpers: `repr()` of a `str` and `bytes`, `str.lower()` / `strip()` /
//! `split()` / `splitlines()`, the `re` classes `\s`, `\d` and `\w` for `str`, the
//! `UnicodeDecodeError` message of a strict UTF-8 decode, and the
//! universal-newline translation `subprocess` applies in text mode. The Unicode
//! tables are generated from Python 3.14 (`pytables`).

/// Python's `repr(str)`, exact: the quote choice and escapes follow CPython
/// and printability comes from `crate::pytables::PRINTABLE`, generated from
/// Python 3.14's `str.isprintable()` over every code point (Unicode
/// `crate::pytables::UNICODE_VERSION`) by `tools/gen_py_tables.py`.
pub fn py_repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if printable(c) => out.push(c),
            c => {
                let n = c as u32;
                if n <= 0xff {
                    out.push_str(&format!("\\x{n:02x}"));
                } else if n <= 0xffff {
                    out.push_str(&format!("\\u{n:04x}"));
                } else {
                    out.push_str(&format!("\\U{n:08x}"));
                }
            }
        }
    }
    out.push(quote);
    out
}

/// `str.isprintable()` of one character.
pub fn printable(c: char) -> bool {
    let n = c as u32;
    crate::pytables::PRINTABLE
        .binary_search_by(|&(lo, hi)| {
            if n < lo {
                std::cmp::Ordering::Greater
            } else if n > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

fn in_ranges(table: &[(u32, u32)], c: char) -> bool {
    let n = c as u32;
    table
        .binary_search_by(|&(lo, hi)| {
            if n < lo {
                std::cmp::Ordering::Greater
            } else if n > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// `str.lower()` of one character from the generated table (`'\u{3a3}'` is the context-free `σ`).
fn lower_char(c: char, out: &mut String) {
    use crate::pytables::{LOWER, LOWER_MULTI};
    map_char(LOWER, LOWER_MULTI, c, out);
}

/// One character through a generated case table: the multi-character results first, then the
/// (first, last, stride, delta) runs, else the character itself.
fn map_char(runs: &[(u32, u32, u32, i32)], multi: &[(u32, &str)], c: char, out: &mut String) {
    let n = c as u32;
    if let Ok(i) = multi.binary_search_by_key(&n, |&(cp, _)| cp) {
        out.push_str(multi[i].1);
        return;
    }
    let i = runs.partition_point(|&(first, _, _, _)| first <= n);
    if let Some(&(first, last, stride, delta)) = i.checked_sub(1).and_then(|i| runs.get(i)) {
        if n <= last && (n - first).is_multiple_of(stride) {
            out.push(
                char::from_u32((n as i64 + delta as i64) as u32).expect("table delta is valid"),
            );
            return;
        }
    }
    out.push(c);
}

/// `str.upper()`: the generated full uppercase mapping of Python 3.14 (`ß` becomes `SS`,
/// `ı` becomes `I`); CPython applies no context rule for it.
pub fn py_upper(s: &str) -> String {
    use crate::pytables::{UPPER, UPPER_MULTI};
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        map_char(UPPER, UPPER_MULTI, c, &mut out);
    }
    out
}

/// `str.lower()`: the generated full lowercase mapping of Python 3.14, with CPython's
/// final-sigma rule (`Σ` becomes `ς` after a cased letter, skipping case-ignorable
/// characters, and not before one).
pub fn py_lower(s: &str) -> String {
    use crate::pytables::{CASED_STOP, CASE_IGNORABLE};
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c != '\u{3a3}' {
            lower_char(c, &mut out);
            continue;
        }
        let skip = |ch: &char| in_ranges(CASE_IGNORABLE, *ch);
        let before = chars[..i].iter().rev().find(|ch| !skip(ch));
        let after = chars[i + 1..].iter().find(|ch| !skip(ch));
        let cased = |ch: Option<&char>| ch.is_some_and(|ch| in_ranges(CASED_STOP, *ch));
        out.push(if cased(before) && !cased(after) {
            '\u{3c2}'
        } else {
            '\u{3c3}'
        });
    }
    out
}

/// The simple lowercase mapping `re` applies under `re.IGNORECASE` (CPython's
/// `_sre.unicode_tolower`): one character, the first of `str.lower()`'s result for the
/// few code points it expands (`U+0130` becomes `i`), and no final-sigma rule.
pub fn sre_lower(c: char) -> char {
    let mut out = String::new();
    lower_char(c, &mut out);
    out.chars().next().unwrap_or(c)
}

/// `str.strip()`: strips characters for which `str.isspace()` holds
/// (Unicode White_Space plus U+001C..U+001F).
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Python's `repr(bytes)`.
pub fn py_repr_bytes(bytes: &[u8]) -> String {
    let quote = if bytes.contains(&b'\'') && !bytes.contains(&b'"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from("b");
    out.push(quote);
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b if b as char == quote => {
                out.push('\\');
                out.push(b as char);
            }
            0x20..=0x7e => out.push(b as char),
            b => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push(quote);
    out
}

/// Python's `repr(list[str])`.
pub fn py_repr_list(items: &[String]) -> String {
    let parts: Vec<String> = items.iter().map(|s| py_repr_str(s)).collect();
    format!("[{}]", parts.join(", "))
}

/// A strict UTF-8 decode failure, with CPython's `UnicodeDecodeError` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utf8DecodeError {
    pub start: usize,
    pub end: usize,
    pub byte: u8,
    pub reason: &'static str,
}

impl std::fmt::Display for Utf8DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write_decode_error(f, "utf-8", self.start, self.end, self.byte, self.reason)
    }
}

/// CPython's `UnicodeDecodeError` text: one byte reads "byte 0x.. in position N",
/// a range "bytes in position N-M".
fn write_decode_error(
    f: &mut std::fmt::Formatter<'_>,
    codec: &str,
    start: usize,
    end: usize,
    byte: u8,
    reason: &str,
) -> std::fmt::Result {
    if end - start == 1 {
        write!(
            f,
            "'{codec}' codec can't decode byte 0x{byte:02x} in position {start}: {reason}"
        )
    } else {
        write!(
            f,
            "'{codec}' codec can't decode bytes in position {start}-{}: {reason}",
            end - 1
        )
    }
}

/// A UTF-16 / UTF-32 decode failure (`errors='surrogatepass'`), with CPython's
/// `UnicodeDecodeError` text. `codec` is the name CPython reports: the
/// endian-specific one (`utf-16-le`...), also when a byte-order mark chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecDecodeError {
    pub codec: &'static str,
    pub start: usize,
    pub end: usize,
    pub byte: u8,
    pub reason: &'static str,
}

impl std::fmt::Display for CodecDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write_decode_error(f, self.codec, self.start, self.end, self.byte, self.reason)
    }
}

/// `bytes.decode(codec, 'surrogatepass')` for `utf-16-le`/`-be` over
/// `bytes[skip..]` (`skip` is a consumed byte-order mark; positions still count
/// from the start of `bytes`). A lone surrogate is accepted by `surrogatepass`
/// but a Rust `String` cannot hold it: it becomes U+FFFD and the flag is set.
/// Only an odd trailing byte fails.
pub fn decode_utf16_surrogatepass(
    bytes: &[u8],
    skip: usize,
    big_endian: bool,
) -> Result<(String, bool), CodecDecodeError> {
    let codec = if big_endian { "utf-16-be" } else { "utf-16-le" };
    let body = &bytes[skip..];
    let mut out = String::with_capacity(body.len() / 2);
    let mut lone = false;
    let unit = |i: usize| {
        let pair = [body[2 * i], body[2 * i + 1]];
        if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    };
    let n = body.len() / 2;
    let mut i = 0;
    while i < n {
        let u = unit(i);
        i += 1;
        match u {
            0xd800..=0xdbff if i < n && (0xdc00..=0xdfff).contains(&unit(i)) => {
                let c = 0x10000 + ((u32::from(u) - 0xd800) << 10) + (u32::from(unit(i)) - 0xdc00);
                out.push(char::from_u32(c).expect("a surrogate pair is a scalar value"));
                i += 1;
            }
            0xd800..=0xdfff => {
                lone = true;
                out.push('\u{fffd}');
            }
            _ => out.push(char::from_u32(u32::from(u)).expect("not a surrogate")),
        }
    }
    if body.len() % 2 == 1 {
        let at = skip + body.len() - 1;
        return Err(CodecDecodeError {
            codec,
            start: at,
            end: at + 1,
            byte: bytes[at],
            reason: "truncated data",
        });
    }
    Ok((out, lone))
}

/// `bytes.decode(codec, 'surrogatepass')` for `utf-32-le`/`-be`; see
/// [`decode_utf16_surrogatepass`]. A code point above 0x10FFFF and a trailing
/// partial unit fail; D800..DFFF is a lone surrogate.
pub fn decode_utf32_surrogatepass(
    bytes: &[u8],
    skip: usize,
    big_endian: bool,
) -> Result<(String, bool), CodecDecodeError> {
    let codec = if big_endian { "utf-32-be" } else { "utf-32-le" };
    let mut out = String::with_capacity(bytes.len() / 4);
    let mut lone = false;
    let mut at = skip;
    while at < bytes.len() {
        let Some(chunk) = bytes.get(at..at + 4) else {
            return Err(CodecDecodeError {
                codec,
                start: at,
                end: bytes.len(),
                byte: bytes[at],
                reason: "truncated data",
            });
        };
        let quad = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let c = if big_endian {
            u32::from_be_bytes(quad)
        } else {
            u32::from_le_bytes(quad)
        };
        match char::from_u32(c) {
            Some(ch) => out.push(ch),
            None if (0xd800..=0xdfff).contains(&c) => {
                lone = true;
                out.push('\u{fffd}');
            }
            None => {
                return Err(CodecDecodeError {
                    codec,
                    start: at,
                    end: at + 4,
                    byte: bytes[at],
                    reason: "code point not in range(0x110000)",
                })
            }
        }
        at += 4;
    }
    Ok((out, lone))
}

/// `bytes.decode("utf-8")` (strict).
pub fn decode_utf8_strict(bytes: &[u8]) -> Result<String, Utf8DecodeError> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_owned()),
        Err(e) => {
            let start = e.valid_up_to();
            let byte = bytes[start];
            let (end, reason) = match e.error_len() {
                None => (bytes.len(), "unexpected end of data"),
                Some(n) => {
                    let bad_lead = matches!(byte, 0x80..=0xc1 | 0xf5..=0xff);
                    if bad_lead {
                        (start + 1, "invalid start byte")
                    } else {
                        (start + n, "invalid continuation byte")
                    }
                }
            };
            Err(Utf8DecodeError {
                start,
                end,
                byte,
                reason,
            })
        }
    }
}

/// What `subprocess` does to captured output in text mode
/// (`text=True`): a strict decode, then universal-newline translation
/// (`\r\n` and lone `\r` become `\n`).
pub fn decode_text_mode(bytes: &[u8]) -> Result<String, Utf8DecodeError> {
    Ok(decode_utf8_strict(bytes)?
        .replace("\r\n", "\n")
        .replace('\r', "\n"))
}

/// `bytes.decode("utf-8", errors="replace")` then universal newlines (`open(..., errors="replace")`
/// in text mode): each maximal invalid subpart is one U+FFFD (CPython's decoder and
/// `String::from_utf8_lossy` follow the same recommended practice, checked by a differential).
pub fn decode_text_mode_replace(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// `re` `\s` (and `str.isspace()`) for a `str` character.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `re` `\d` for a `str` character (Unicode category Nd).
pub fn is_decimal(c: char) -> bool {
    in_ranges(crate::pytables::DECIMAL, c)
}

/// `str.isdigit()` of one character: category Nd plus the other digit characters
/// (superscripts, circled digits, ...) that `int()` refuses.
pub fn is_digit(c: char) -> bool {
    in_ranges(crate::pytables::DIGIT, c)
}

/// The value 0 to 9 of a category-Nd character (`unicodedata.decimal`): every
/// Nd run starts at its zero and holds ten characters (checked against Python 3.14).
fn decimal_value(c: char) -> Option<u8> {
    let n = c as u32;
    let i = crate::pytables::DECIMAL
        .binary_search_by(|&(lo, hi)| {
            if n < lo {
                std::cmp::Ordering::Greater
            } else if n > hi {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()?;
    Some(((n - crate::pytables::DECIMAL[i].0) % 10) as u8)
}

/// `int(text)` for a non-empty string of `isdigit()` characters, as the canonical
/// decimal text (no leading zeros), or the `ValueError` message: a digit character
/// that is not Nd (`'\u{b2}'`) is an invalid literal (its `repr` cut at 200 characters, `%.200R`); more than 4300 digits (leading
/// zeros count) exceeds the integer-string limit.
pub fn int_of_digits(text: &str) -> Result<String, String> {
    let mut digits = String::with_capacity(text.len());
    for c in text.chars() {
        match decimal_value(c) {
            Some(v) => digits.push(char::from(b'0' + v)),
            None => {
                // `%.200R`: the repr cut to 200 characters, its closing quote with it.
                let shown: String = py_repr_str(text).chars().take(200).collect();
                return Err(format!("invalid literal for int() with base 10: {shown}"));
            }
        }
    }
    if digits.len() > 4300 {
        return Err(format!(
            "Exceeds the limit (4300 digits) for integer string conversion: value has {} digits; use sys.set_int_max_str_digits() to increase the limit",
            digits.len()
        ));
    }
    let trimmed = digits.trim_start_matches('0');
    Ok(if trimmed.is_empty() {
        "0".into()
    } else {
        trimmed.into()
    })
}

/// `repr()` of a `str` given as code points, lone surrogates included (what
/// `os.fsdecode` makes of a non-UTF-8 byte): quotes and escapes as [`py_repr_str`],
/// a surrogate as `\udcXX`.
pub fn py_repr_code_points(units: &[u32]) -> String {
    let has = |q: char| units.contains(&(q as u32));
    let quote = if has('\'') && !has('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(units.len() + 2);
    out.push(quote);
    for &u in units {
        match char::from_u32(u) {
            Some('\\') => out.push_str("\\\\"),
            Some('\n') => out.push_str("\\n"),
            Some('\r') => out.push_str("\\r"),
            Some('\t') => out.push_str("\\t"),
            Some(c) if c == quote => {
                out.push('\\');
                out.push(c);
            }
            Some(c) if printable(c) => out.push(c),
            _ if u <= 0xff => out.push_str(&format!("\\x{u:02x}")),
            _ if u <= 0xffff => out.push_str(&format!("\\u{u:04x}")),
            _ => out.push_str(&format!("\\U{u:08x}")),
        }
    }
    out.push(quote);
    out
}

/// `re` `\w` for a `str` character.
pub fn is_word(c: char) -> bool {
    in_ranges(crate::pytables::WORD, c)
}

/// True when `unicodedata.category(c)` starts with `P`, `S` or `Z`.
pub fn is_punct_symbol_space(c: char) -> bool {
    in_ranges(crate::pytables::PUNCT_SYMBOL_SPACE, c)
}

/// `str.splitlines(keepends)`: breaks at `\n`, `\r`, `\r\n`, `\v`, `\f`, `\x1c` to `\x1e`,
/// `\x85`, ` ` and ` `.
pub fn splitlines(s: &str, keepends: bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        let mut end = i + c.len_utf8();
        if c == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
            chars.next();
            end += 1;
        }
        out.push(&s[start..if keepends { end } else { i }]);
        start = end;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// `str.split()` with no argument: runs of `str.isspace()` characters separate, none yield empty fields.
pub fn py_split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|p| !p.is_empty()).collect()
}

#[cfg(test)]
mod tests {

    use super::*;

    /// Expected texts generated with CPython 3.14: `bytes.decode("utf-8", "replace")` then the
    /// universal-newline translation of text mode.
    #[test]
    fn the_replace_decoder_follows_cpython() {
        let cases: [(&[u8], &str); 20] = [
            (b"a\xffb", "a\u{fffd}b"),
            (b"\xf0\x9f", "\u{fffd}"),
            (b"\xf0\x9fb", "\u{fffd}b"),
            (b"\xe2\x82c", "\u{fffd}c"),
            (b"\xed\xa0\x80", "\u{fffd}\u{fffd}\u{fffd}"),
            (b"\xc0\xaf", "\u{fffd}\u{fffd}"),
            (b"\xf4\x90\x80\x80", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}"),
            (b"\xe2\x82", "\u{fffd}"),
            (b"\x80\x80", "\u{fffd}\u{fffd}"),
            (b"\xf0\x9f\x98", "\u{fffd}"),
            (b"ok\r\nx\ry\n", "ok\nx\ny\n"),
            (b"\xc3", "\u{fffd}"),
            (b"\xc3(", "\u{fffd}("),
            (b"\xe0\x80\x80", "\u{fffd}\u{fffd}\u{fffd}"),
            (
                b"\xf8\x88\x80\x80\x80",
                "\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}",
            ),
            (b"\xef\xbf\xbe", "\u{fffe}"),
            (b"\xed\xbf\xbf", "\u{fffd}\u{fffd}\u{fffd}"),
            (b"\xf0\x80\x80\x80", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}"),
            (b"\xe1\x80", "\u{fffd}"),
            (b"\xe1\x80\xe1\x80\x80", "\u{fffd}\u{1000}"),
        ];
        for (bytes, want) in cases {
            assert_eq!(decode_text_mode_replace(bytes), want, "{bytes:?}");
        }
    }

    #[test]
    fn int_of_digits_error_cuts_the_repr_at_200_characters_without_a_closing_quote() {
        for (n, quoted) in [(198, true), (199, false), (200, false), (300, false)] {
            let message = int_of_digits(&"\u{b2}".repeat(n)).unwrap_err();
            let shown = message
                .strip_prefix("invalid literal for int() with base 10: ")
                .unwrap();
            assert_eq!(shown.chars().count(), 200.min(n + 2));
            assert_eq!(shown.ends_with('\''), quoted, "{n}");
        }
    }

    #[test]
    fn repr_quotes_and_escapes() {
        assert_eq!(py_repr_str("abc"), "'abc'");
        assert_eq!(py_repr_str("it's"), "\"it's\"");
        assert_eq!(py_repr_str("a'b\"c"), "'a\\'b\"c'");
        assert_eq!(py_repr_str("a\nb\\"), "'a\\nb\\\\'");
        assert_eq!(py_repr_str("\u{1}\u{7f}\u{a0}é"), "'\\x01\\x7f\\xa0é'");
        assert_eq!(py_repr_str("\u{200b}"), "'\\u200b'");
        assert_eq!(
            py_repr_str("\u{600}\u{61c}\u{180e}\u{fff9}\u{e0001}\u{e0020}"),
            "'\\u0600\\u061c\\u180e\\ufff9\\U000e0001\\U000e0020'"
        );
        assert_eq!(py_repr_str("\u{378}"), "'\\u0378'");
        assert_eq!(py_repr_str("\u{10ffff}"), "'\\U0010ffff'");
        assert_eq!(py_repr_bytes(b"a'\xff\n"), "b\"a'\\xff\\n\"");
        assert_eq!(py_strip("\u{1c} x\u{a0}"), "x");
    }

    #[test]
    fn repr_list() {
        let v = vec!["rev-parse".to_string(), "HEAD".to_string()];
        assert_eq!(py_repr_list(&v), "['rev-parse', 'HEAD']");
    }

    #[test]
    fn decode_errors_match_cpython_texts() {
        let e = decode_utf8_strict(b"ab\xff").unwrap_err();
        assert_eq!(
            e.to_string(),
            "'utf-8' codec can't decode byte 0xff in position 2: invalid start byte"
        );
        let e = decode_utf8_strict(b"\xe2\x82").unwrap_err();
        assert_eq!(
            e.to_string(),
            "'utf-8' codec can't decode bytes in position 0-1: unexpected end of data"
        );
        let e = decode_utf8_strict(b"\xe2\x82A").unwrap_err();
        assert_eq!(
            e.to_string(),
            "'utf-8' codec can't decode bytes in position 0-1: invalid continuation byte"
        );
    }

    #[test]
    fn text_mode_translates_newlines() {
        assert_eq!(decode_text_mode(b"a\r\nb\rc\n").unwrap(), "a\nb\nc\n");
    }

    #[test]
    fn space_is_the_29_characters_python_reports() {
        let all: Vec<u32> = (0..0x110000u32)
            .filter(|&n| char::from_u32(n).is_some_and(is_space))
            .collect();
        let mut expected: Vec<u32> = (9..=13).chain(28..=32).collect();
        expected.extend([0x85, 0xA0, 0x1680, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000]);
        expected.extend(0x2000..=0x200A);
        expected.sort_unstable();
        assert_eq!(all, expected);
        assert_eq!(all.len(), 29);
    }

    #[test]
    fn classes() {
        assert!(is_decimal('٣') && !is_decimal('²') && is_decimal('7'));
        assert!(is_word('_') && is_word('é') && is_word('²') && !is_word('-'));
        assert!(
            is_punct_symbol_space('-') && is_punct_symbol_space(' ') && !is_punct_symbol_space('a')
        );
    }

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(splitlines("a\r\nb\nc", false), ["a", "b", "c"]);
        assert_eq!(splitlines("a\r\nb\n", true), ["a\r\n", "b\n"]);
        assert_eq!(splitlines("a\u{2028}b\u{85}", false), ["a", "b"]);
        assert_eq!(splitlines("\n\n", false), ["", ""]);
        assert!(splitlines("", true).is_empty());
        assert_eq!(splitlines("a\r", true), ["a\r"]);
    }

    #[test]
    fn split_ws_splits_on_isspace_runs() {
        assert_eq!(py_split_ws(" a\u{1f}b\u{a0}\u{85}c\t"), ["a", "b", "c"]);
        assert!(py_split_ws(" \n").is_empty());
    }

    #[test]
    fn splitlines_without_keepends() {
        assert_eq!(splitlines("a\nb\r\nc\rd", false), ["a", "b", "c", "d"]);
        assert_eq!(splitlines("a\n\nb\n", false), ["a", "", "b"]);
        assert_eq!(
            splitlines("a\u{2028}b\u{85}c\u{b}d", false),
            ["a", "b", "c", "d"]
        );
        assert_eq!(splitlines("\n", false), [""]);
    }
}
