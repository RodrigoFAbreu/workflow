//! Arguments that are not UTF-8, as text the parser can hold. Python's `argv` keeps such a byte
//! as a lone surrogate, which a Rust `str` cannot: here each one is a private-use character, and
//! the two directions are exact inverses for every `OsStr`.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

/// The character that stands for the byte `b` (`0x80` to `0xff`) is `BASE + b`.
const BASE: u32 = 0x10_ff00;
const STAND_INS: std::ops::RangeInclusive<u32> = BASE + 0x80..=BASE + 0xff;

fn stand_in(byte: u8) -> char {
    char::from_u32(BASE + u32::from(byte)).expect("a plane 16 character")
}

fn byte_of(c: char) -> Option<u8> {
    STAND_INS
        .contains(&u32::from(c))
        .then(|| (u32::from(c) - BASE) as u8)
}

/// The text of one argument.
pub fn encode(argument: &OsStr) -> String {
    let mut text = String::new();
    for chunk in argument.as_bytes().utf8_chunks() {
        for c in chunk.valid().chars() {
            // A real stand-in character is kept by its bytes, so that decoding is exact.
            if byte_of(c).is_some() {
                let mut bytes = [0; 4];
                text.extend(c.encode_utf8(&mut bytes).bytes().map(stand_in));
            } else {
                text.push(c);
            }
        }
        text.extend(chunk.invalid().iter().copied().map(stand_in));
    }
    text
}

/// The argument of a text [`encode`] made, or of any part of it.
pub fn decode(text: &str) -> OsString {
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        match byte_of(c) {
            Some(byte) => bytes.push(byte),
            None => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    OsString::from_vec(bytes)
}

/// `text` as Python writes it to stderr: each stand-in, plain or inside a `repr`, as `\udcXX`.
pub fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match byte_of(c) {
            Some(byte) => out.push_str(&format!("\\udc{byte:02x}")),
            None => out.push(c),
        }
    }
    // `repr` spells a private-use character out.
    for byte in 0x80..=0xff_u8 {
        let spelt = format!("\\U0010ff{byte:02x}");
        if out.contains(&spelt) {
            out = out.replace(&spelt, &format!("\\udc{byte:02x}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyfmt::py_repr_str;

    #[test]
    fn every_argument_comes_back() {
        for bytes in [
            &b"plain"[..],
            b"",
            b"a\xffb",
            b"\x80\xc3",
            "\u{10ff80}".as_bytes(),
            "é\u{10ffff}".as_bytes(),
        ] {
            let argument = OsStr::from_bytes(bytes);
            assert_eq!(decode(&encode(argument)).as_bytes(), bytes);
        }
    }

    #[test]
    fn an_error_shows_the_surrogate_as_python_does() {
        let text = encode(OsStr::from_bytes(b"x\xff"));
        assert_eq!(escaped(&text), "x\\udcff");
        assert_eq!(escaped(&py_repr_str(&text)), "'x\\udcff'");
    }
}
