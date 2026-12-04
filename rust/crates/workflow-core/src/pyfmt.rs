//! Python text formatting helpers the seams need to reproduce Python's
//! exception texts byte for byte (D-005): `repr()` of a `str`, the
//! `UnicodeDecodeError` message of a strict UTF-8 decode, and the
//! universal-newline translation `subprocess` applies in text mode.

pub mod dumps;
pub mod os;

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
    let n = c as u32;
    if let Ok(i) = LOWER_MULTI.binary_search_by_key(&n, |&(cp, _)| cp) {
        out.push_str(LOWER_MULTI[i].1);
        return;
    }
    let i = LOWER.partition_point(|&(first, _, _, _)| first <= n);
    if let Some(&(first, last, stride, delta)) = i.checked_sub(1).and_then(|i| LOWER.get(i)) {
        if n <= last && (n - first).is_multiple_of(stride) {
            out.push(
                char::from_u32((n as i64 + delta as i64) as u32).expect("table delta is valid"),
            );
            return;
        }
    }
    out.push(c);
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
        if self.end - self.start == 1 {
            write!(
                f,
                "'utf-8' codec can't decode byte 0x{:02x} in position {}: {}",
                self.byte, self.start, self.reason
            )
        } else {
            write!(
                f,
                "'utf-8' codec can't decode bytes in position {}-{}: {}",
                self.start,
                self.end - 1,
                self.reason
            )
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
