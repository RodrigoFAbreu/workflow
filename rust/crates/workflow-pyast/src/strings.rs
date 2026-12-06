//! String literal decoding: a port of `Parser/string_parser.c`, with the escape
//! decoders it calls (`_PyUnicode_DecodeUnicodeEscapeInternal2` of
//! Objects/unicodeobject.c and `_PyBytes_DecodeEscape2` of
//! Objects/bytesobject.c, rebuilt from their observable behaviour), including
//! their `UnicodeDecodeError` and `ValueError` texts and the invalid-escape
//! SyntaxWarnings.

use crate::ast::{Const, PyStr};
use crate::errors::{SyntaxErrorClass, Warning, WarningCategory};
use crate::generated::tokens::{FSTRING_END, FSTRING_MIDDLE, TSTRING_END, TSTRING_MIDDLE};
use crate::pegen::{Parser, V};
use crate::unicode;

/// Why a decode failed.
pub enum DecodeError {
    /// A `UnicodeError` with this `str()`.
    Unicode(String),
    /// A `ValueError` with this `str()`.
    Value(String),
    /// An exception is already pending (a warning turned into an error).
    Raised,
}

/// `str()` of the `UnicodeDecodeError` the `unicodeescape` codec raises.
fn unicode_escape_error(buf: &[u8], start: usize, end: usize, reason: &str) -> DecodeError {
    if end == start + 1 {
        DecodeError::Unicode(format!(
            "'unicodeescape' codec can't decode byte 0x{:02x} in position {start}: {reason}",
            buf[start]
        ))
    } else {
        DecodeError::Unicode(format!(
            "'unicodeescape' codec can't decode bytes in position {start}-{}: {reason}",
            end - 1
        ))
    }
}

/// `_PyUnicode_DecodeUnicodeEscapeInternal2(s, len, NULL, NULL, ...)`: the
/// decoded text and the offset of the first invalid escape, if any.
fn decode_unicode_escape(s: &[u8]) -> Result<(Vec<u32>, Option<usize>), DecodeError> {
    let mut out: Vec<u32> = Vec::with_capacity(s.len());
    let mut first_invalid: Option<usize> = None;
    let end = s.len();
    let mut i = 0;
    while i < end {
        let c = s[i];
        i += 1;
        if c != b'\\' {
            out.push(u32::from(c));
            continue;
        }
        let startinpos = i - 1;
        if i >= end {
            return Err(unicode_escape_error(
                s,
                startinpos,
                end,
                "\\ at end of string",
            ));
        }
        let c = s[i];
        i += 1;
        match c {
            b'\n' => {}
            b'\\' => out.push(u32::from(b'\\')),
            b'\'' => out.push(u32::from(b'\'')),
            b'"' => out.push(u32::from(b'"')),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0C),
            b't' => out.push(u32::from(b'\t')),
            b'n' => out.push(u32::from(b'\n')),
            b'r' => out.push(u32::from(b'\r')),
            b'v' => out.push(0x0B),
            b'a' => out.push(0x07),
            b'0'..=b'7' => {
                let mut ch = u32::from(c - b'0');
                if i < end && (b'0'..=b'7').contains(&s[i]) {
                    ch = (ch << 3) + u32::from(s[i] - b'0');
                    i += 1;
                    if i < end && (b'0'..=b'7').contains(&s[i]) {
                        ch = (ch << 3) + u32::from(s[i] - b'0');
                        i += 1;
                    }
                }
                if ch > 0o377 && first_invalid.is_none() {
                    first_invalid = Some(i - 3);
                }
                out.push(ch);
            }
            b'x' | b'u' | b'U' => {
                let (mut count, message) = match c {
                    b'x' => (2, "truncated \\xXX escape"),
                    b'u' => (4, "truncated \\uXXXX escape"),
                    _ => (8, "truncated \\UXXXXXXXX escape"),
                };
                let mut ch: u32 = 0;
                while count > 0 {
                    if i >= end {
                        return Err(unicode_escape_error(s, startinpos, end, message));
                    }
                    let d = match s[i] {
                        x @ b'0'..=b'9' => x - b'0',
                        x @ b'a'..=b'f' => x - b'a' + 10,
                        x @ b'A'..=b'F' => x - b'A' + 10,
                        _ => return Err(unicode_escape_error(s, startinpos, i, message)),
                    };
                    ch = (ch << 4) + u32::from(d);
                    i += 1;
                    count -= 1;
                }
                if ch > 0x10FFFF {
                    return Err(unicode_escape_error(
                        s,
                        startinpos,
                        i,
                        "illegal Unicode character",
                    ));
                }
                out.push(ch);
            }
            b'N' => {
                let message = "malformed \\N character escape";
                if i >= end {
                    return Err(unicode_escape_error(s, startinpos, end, message));
                }
                if s[i] != b'{' {
                    return Err(unicode_escape_error(s, startinpos, i, message));
                }
                i += 1;
                let name_start = i;
                while i < end && s[i] != b'}' {
                    i += 1;
                }
                if i >= end {
                    return Err(unicode_escape_error(s, startinpos, end, message));
                }
                if i == name_start {
                    return Err(unicode_escape_error(s, startinpos, i, message));
                }
                let name = &s[name_start..i];
                i += 1;
                match unicode::lookup_name(name) {
                    Some(cp) => out.push(cp),
                    None => {
                        return Err(unicode_escape_error(
                            s,
                            startinpos,
                            i,
                            "unknown Unicode character name",
                        ))
                    }
                }
            }
            _ => {
                if first_invalid.is_none() {
                    first_invalid = Some(i - 1);
                }
                out.push(u32::from(b'\\'));
                out.push(u32::from(c));
            }
        }
    }
    Ok((out, first_invalid))
}

/// `_PyBytes_DecodeEscape2(s, len, NULL, ...)`.
fn decode_bytes_escape(s: &[u8]) -> Result<(Vec<u8>, Option<usize>), DecodeError> {
    let mut out = Vec::with_capacity(s.len());
    let mut first_invalid = None;
    let end = s.len();
    let mut i = 0;
    while i < end {
        if s[i] != b'\\' {
            out.push(s[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i == end {
            return Err(DecodeError::Value("Trailing \\ in string".to_owned()));
        }
        let c = s[i];
        i += 1;
        match c {
            b'\n' => {}
            b'\\' => out.push(b'\\'),
            b'\'' => out.push(b'\''),
            b'"' => out.push(b'"'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0C),
            b't' => out.push(b'\t'),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b'v' => out.push(0x0B),
            b'a' => out.push(0x07),
            b'0'..=b'7' => {
                let mut v = u32::from(c - b'0');
                if i < end && (b'0'..=b'7').contains(&s[i]) {
                    v = (v << 3) + u32::from(s[i] - b'0');
                    i += 1;
                    if i < end && (b'0'..=b'7').contains(&s[i]) {
                        v = (v << 3) + u32::from(s[i] - b'0');
                        i += 1;
                    }
                }
                if v > 0o377 && first_invalid.is_none() {
                    first_invalid = Some(i - 3);
                }
                out.push(v as u8);
            }
            b'x' => {
                if i + 1 < end {
                    let d1 = (s[i] as char).to_digit(16);
                    let d2 = (s[i + 1] as char).to_digit(16);
                    if let (Some(a), Some(b)) = (d1, d2) {
                        out.push(((a << 4) + b) as u8);
                        i += 2;
                        continue;
                    }
                }
                return Err(DecodeError::Value(format!(
                    "invalid \\x escape at position {}",
                    i - 2
                )));
            }
            _ => {
                if first_invalid.is_none() {
                    first_invalid = Some(i - 1);
                }
                out.push(b'\\');
                i -= 1;
            }
        }
    }
    Ok((out, first_invalid))
}

/// `warn_invalid_escape_sequence`: false when the warning became an error.
fn warn_invalid_escape(p: &mut Parser, buffer: &[u8], first_invalid: usize, tok: usize) -> bool {
    if p.call_invalid_rules {
        // No warning in the second pass: the first already emitted it.
        return true;
    }
    let c = buffer[first_invalid];
    let t_ty = p.toks[tok].ty;
    if [FSTRING_MIDDLE, FSTRING_END, TSTRING_MIDDLE, TSTRING_END].contains(&t_ty)
        && (c == b'{' || c == b'}')
    {
        // The tokenizer has already warned.
        return true;
    }
    let octal = (b'4'..=b'7').contains(&c);
    let three =
        String::from_utf8_lossy(&buffer[first_invalid..(first_invalid + 3).min(buffer.len())])
            .into_owned();
    let msg = if octal {
        format!(
            "\"\\{three}\" is an invalid octal escape sequence. Such sequences will not work in the future. Did you mean \"\\\\{three}\"? A raw string is also an option."
        )
    } else {
        let c = c as char;
        format!(
            "\"\\{c}\" is an invalid escape sequence. Such sequences will not work in the future. Did you mean \"\\\\{c}\"? A raw string is also an option."
        )
    };
    let t = p.toks[tok].clone();
    let mut lineno = t.lineno;
    let mut col_offset = t.col_offset;
    for &b in &buffer[..first_invalid] {
        if b == b'\n' {
            lineno += 1;
            col_offset = 0;
        } else {
            col_offset += 1;
        }
    }
    if lineno == t.lineno {
        let bytes = &p.lx.source()[t.start..t.end];
        let mut first_quote = 0u8;
        let mut quote_count = 0;
        for &b in bytes {
            if b == b'\'' || b == b'"' {
                if quote_count == 0 {
                    first_quote = b;
                }
                if b == first_quote {
                    quote_count += 1;
                }
            } else {
                break;
            }
        }
        col_offset += quote_count;
    }
    if !p.lx.warnings_as_errors {
        p.lx.warnings.push(Warning {
            category: WarningCategory::SyntaxWarning,
            message: msg,
            lineno: i64::from(lineno),
        });
        return true;
    }
    p.known_err_token = Some(tok);
    let err = if octal {
        format!(
            "\"\\{three}\" is an invalid octal escape sequence. Did you mean \"\\\\{three}\"? A raw string is also an option."
        )
    } else {
        let c = c as char;
        format!(
            "\"\\{c}\" is an invalid escape sequence. Did you mean \"\\\\{c}\"? A raw string is also an option."
        )
    };
    let (l, c) = (i64::from(lineno), i64::from(col_offset));
    p.raise_known(SyntaxErrorClass::SyntaxError, l, c - 1, l, c + 1, err);
    false
}

/// `decode_unicode_with_escapes`.
fn decode_unicode_with_escapes(
    p: &mut Parser,
    s: &[u8],
    tok: Option<usize>,
) -> Result<PyStr, DecodeError> {
    let mut buf: Vec<u8> = Vec::with_capacity(s.len() * 2);
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'\\' {
            buf.push(b'\\');
            i += 1;
            if i >= s.len() || s[i] & 0x80 != 0 {
                buf.extend_from_slice(b"u005c");
                if i >= s.len() {
                    break;
                }
            }
        }
        if s[i] & 0x80 != 0 {
            let start = i;
            while i < s.len() && s[i] & 0x80 != 0 {
                i += 1;
            }
            for ch in String::from_utf8_lossy(&s[start..i]).chars() {
                buf.extend_from_slice(format!("\\U{:08x}", ch as u32).as_bytes());
            }
        } else {
            buf.push(s[i]);
            i += 1;
        }
    }
    let (cps, first_invalid) = decode_unicode_escape(&buf)?;
    if let (Some(fi), Some(t)) = (first_invalid, tok) {
        if !warn_invalid_escape(p, &buf, fi, t) {
            return Err(DecodeError::Raised);
        }
    }
    Ok(PyStr::from_cps(cps))
}

/// `_PyPegen_decode_string`.
pub fn decode_string(
    p: &mut Parser,
    raw: bool,
    s: &[u8],
    tok: Option<usize>,
) -> Result<PyStr, DecodeError> {
    if raw {
        return Ok(PyStr::from_text(&String::from_utf8_lossy(s)));
    }
    decode_unicode_with_escapes(p, s, tok)
}

/// `_PyPegen_parse_string`: the value of a STRING token.
pub fn parse_string(p: &mut Parser, tok: usize) -> Result<Const, DecodeError> {
    let text = p.tok_bytes(tok).to_vec();
    let mut i = 0;
    let mut quote = text[0];
    let mut bytesmode = false;
    let mut rawmode = false;
    if quote.is_ascii_alphabetic() {
        while !bytesmode || !rawmode {
            match quote {
                b'b' | b'B' => bytesmode = true,
                b'u' | b'U' => {}
                b'r' | b'R' => rawmode = true,
                _ => break,
            }
            i += 1;
            quote = text[i];
        }
    }
    i += 1; // the leading quote
    let mut body = &text[i..];
    let mut len = body.len() - 1; // the trailing quote
    if len >= 4 && body[0] == quote && body[1] == quote {
        body = &body[2..];
        len -= 4;
    }
    let body = &body[..len];
    rawmode = rawmode || !body.contains(&b'\\');
    if bytesmode {
        if text[i..].iter().any(|&b| b >= 0x80) {
            p.raise_known_location_of(
                &Some(V::Tok(tok)),
                "bytes can only contain ASCII literal characters".to_owned(),
            );
            return Err(DecodeError::Raised);
        }
        if rawmode {
            return Ok(Const::Bytes(body.into()));
        }
        let (bytes, first_invalid) = decode_bytes_escape(body)?;
        if let Some(fi) = first_invalid {
            if !warn_invalid_escape(p, body, fi, tok) {
                return Err(DecodeError::Raised);
            }
        }
        return Ok(Const::Bytes(bytes.into()));
    }
    decode_string(p, rawmode, body, Some(tok)).map(Const::Str)
}
