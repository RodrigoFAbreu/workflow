//! Python text formatting helpers the seams need to reproduce Python's
//! exception texts byte for byte (D-005): `repr()` of a `str`, the
//! `UnicodeDecodeError` message of a strict UTF-8 decode, and the
//! universal-newline translation `subprocess` applies in text mode.

/// Python's `repr(str)`.
///
/// Quote choice and escapes follow CPython (`'` unless the text holds a `'`
/// and no `"`). Printability uses an approximation of `str.isprintable` for
/// non-ASCII characters: controls, whitespace other than the ASCII space,
/// the common format characters (U+00AD, U+200B..U+200F, U+2028..U+202E,
/// U+2060..U+206F, U+FEFF) and the private-use block are escaped; everything
/// else is kept. Exact Unicode category tables would need a table crate.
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

fn printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() || c.is_whitespace() {
        return false;
    }
    let n = c as u32;
    !matches!(n,
        0xad | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfeff | 0xe000..=0xf8ff
        | 0xf0000..=0x10ffff)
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
