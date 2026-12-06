//! The state reader of `workflow_state.py` (port slice 3a): `_load_json`.
//!
//! ```python
//! def _load_json(path):
//!     try: text = path.read_text()
//!     except FileNotFoundError: return None
//!     try: return json.loads(text)
//!     except json.JSONDecodeError as exc: raise CorruptJsonError(f"{path}: {exc}") from exc
//! ```
//!
//! Every public loader of the state file calls it (`_load_json(...) or {}`).
//! Error paths and their parity status:
//!
//! | input | Python | Rust | parity |
//! |---|---|---|---|
//! | file absent | `None` | `Ok(None)` | identical |
//! | JSON `null` | `None` | `Ok(None)` | identical |
//! | valid state | the value | the value (canonical form) | identical |
//! | empty or whitespace-only | `CorruptJsonError`, `Expecting value: line L column C (char K)` | same text | identical |
//! | leading U+FEFF | `CorruptJsonError`, `Unexpected UTF-8 BOM ...` | same text | identical |
//! | a path spelled `state.json/`, `./state.json`, `///x` | opened as pathlib normalises it | same | identical |
//! | a directory | `IsADirectoryError: [Errno 21] Is a directory: 'p'` | same text | identical |
//! | integer over 4300 digits | `ValueError` (raw) | `ValueError`, same text | identical |
//! | any other corrupt content | `CorruptJsonError`, the `json` decoder's text | same text (`pyjson`, D-011) | identical |
//! | not UTF-8 | raw `UnicodeDecodeError`, the codec's text | same text (`pyfmt`'s strict decoder) | identical |
//! | a float or `NaN`, a lone surrogate escape, nesting over `MAX_READ_DEPTH` | read successfully | refused as `CorruptJsonError` | divergences `DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING` |
//!
//! `read_text()` decodes strictly and translates `\r\n` and a lone `\r` to `\n`
//! before the decoder sees the text, so the positions it reports count the
//! translated text. The divergent inputs are outside the parity domain
//! (D-006, D-007, D-008, D-011).

use std::io::{ErrorKind, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::pyjson::{read, Failure};

/// One character of a Python `str` built from OS bytes with `surrogateescape`:
/// a real character, or the lone surrogate U+DC80..U+DCFF that stands for a
/// byte that is not UTF-8 (Rust's `String` cannot hold it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Ch(char),
    Esc(u8),
}

fn units_of(mut bytes: &[u8]) -> Vec<Unit> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(t) => {
                out.extend(t.chars().map(Unit::Ch));
                break;
            }
            Err(e) => {
                let (good, rest) = bytes.split_at(e.valid_up_to());
                out.extend(std::str::from_utf8(good).unwrap().chars().map(Unit::Ch));
                let bad = e.error_len().unwrap_or(rest.len());
                out.extend(rest[..bad].iter().map(|b| Unit::Esc(*b)));
                bytes = &rest[bad..];
            }
        }
    }
    out
}

/// The bytes of `str(PurePosixPath(p))`: components joined by `/`, `.` and
/// empty parts dropped, `..` kept, `.` when nothing is left, a leading `//`
/// kept exactly and one or three or more leading slashes collapsed to `/`.
fn py_path_bytes(path: &Path) -> Vec<u8> {
    let raw = path.as_os_str().as_bytes();
    let slashes = raw.iter().take_while(|b| **b == b'/').count();
    let mut out: Vec<u8> = match slashes {
        0 => Vec::new(),
        2 => b"//".to_vec(),
        _ => b"/".to_vec(),
    };
    let parts: Vec<&[u8]> = raw
        .split(|b| *b == b'/')
        .filter(|p| !p.is_empty() && *p != b".")
        .collect();
    out.extend(parts.join(&b'/'));
    if out.is_empty() {
        out.push(b'.');
    }
    out
}

/// `str(Path(p))` as far as a Rust `String` can show it: a byte that is not
/// UTF-8 appears as the text `\udcXX` of its surrogateescape code point.
pub fn py_path_str(path: &Path) -> String {
    units_of(&py_path_bytes(path))
        .into_iter()
        .map(|u| match u {
            Unit::Ch(c) => c.to_string(),
            Unit::Esc(b) => format!("\\udc{b:02x}"),
        })
        .collect()
}

/// `repr` of a surrogateescaped `str`: the exact `pyfmt::py_repr_str` over the
/// characters, with each lone surrogate shown as `\udcXX`. The surrogates are
/// stood in for by one printable character absent from the text (so the quote
/// choice and escapes of the rest are exactly Python's), then spelled out.
fn repr_units(units: &[Unit]) -> String {
    let chars: Vec<char> = units
        .iter()
        .filter_map(|u| match u {
            Unit::Ch(c) => Some(*c),
            Unit::Esc(_) => None,
        })
        .collect();
    // The stand-in must be printed RAW by `py_repr_str` (printable, not a quote,
    // not a backslash), or the substitution below would miss it.
    let stand_in = (0x4e00u32..)
        .filter_map(char::from_u32)
        .find(|c| {
            !chars.contains(c) && crate::pyfmt::py_repr_str(&c.to_string()) == format!("'{c}'")
        })
        .expect("a CJK ideograph absent from the name is always available");
    let text: String = units
        .iter()
        .map(|u| match u {
            Unit::Ch(c) => *c,
            Unit::Esc(_) => stand_in,
        })
        .collect();
    let repr = crate::pyfmt::py_repr_str(&text);
    let mut escapes = units.iter().filter_map(|u| match u {
        Unit::Esc(b) => Some(*b),
        Unit::Ch(_) => None,
    });
    let mut out = String::with_capacity(repr.len());
    for c in repr.chars() {
        match c {
            c if c == stand_in => out.push_str(&format!("\\udc{:02x}", escapes.next().unwrap())),
            c => out.push(c),
        }
    }
    out
}

/// `repr(str(Path(p)))`, a non-UTF-8 byte shown as `\udcXX` like Python's surrogateescape.
pub fn py_repr_path(path: &Path) -> String {
    repr_units(&units_of(&py_path_bytes(path)))
}

/// `[Errno N] strerror` plus, for an error of `open()` only, `: 'path'`.
/// `Some(filename)` is the repr of the path.
fn io_error(err: &std::io::Error, filename: Option<String>) -> WorkflowError {
    let (class, errno, text): (&'static str, i32, String) = match err.kind() {
        ErrorKind::IsADirectory => ("IsADirectoryError", 21, "Is a directory".into()),
        ErrorKind::NotADirectory => ("NotADirectoryError", 20, "Not a directory".into()),
        ErrorKind::PermissionDenied => ("PermissionError", 13, "Permission denied".into()),
        _ => {
            let raw = err.raw_os_error().unwrap_or(0);
            let text = err.to_string();
            let text = match text.rfind(" (os error") {
                Some(i) => text[..i].to_string(),
                None => text,
            };
            ("OSError", raw, text)
        }
    };
    match filename {
        Some(f) => WorkflowError::builtin(class, format!("[Errno {errno}] {text}: {f}")),
        None => WorkflowError::builtin(class, format!("[Errno {errno}] {text}")),
    }
}

/// `_load_json(path)`: `Ok(None)` for an absent file or JSON `null`.
pub fn load_json(path: &Path) -> Result<Option<Value>, WorkflowError> {
    // `read_text()` refuses a NUL with `ValueError: embedded null byte` before opening.
    crate::pyfmt::conv::refuse_nul_path(path, None)?;
    // pathlib opens the normalised path (`state.json/` reads the file, an empty path is `.`).
    let opened = PathBuf::from(std::ffi::OsString::from_vec(py_path_bytes(path)));
    let mut file = match std::fs::File::open(&opened) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&e, Some(py_repr_path(path)))),
    };
    let mut bytes = Vec::new();
    if let Err(e) = file.read_to_end(&mut bytes) {
        // Python's `open()` itself refuses a directory (with the filename); any other
        // failure comes from `read()` and carries no filename.
        let filename = (e.kind() == ErrorKind::IsADirectory).then(|| py_repr_path(path));
        return Err(io_error(&e, filename));
    }
    // `read_text()`: strict UTF-8, then universal newlines.
    let text = crate::pyfmt::decode_text_mode(&bytes)
        .map_err(|e| WorkflowError::builtin("UnicodeDecodeError", e.to_string()))?;
    let corrupt = |detail: String| {
        WorkflowError::new(
            "CorruptJsonError",
            format!("{}: {detail}", py_path_str(path)),
        )
    };
    match read(&text, true) {
        Ok(Value::Null) => Ok(None),
        Ok(v) => Ok(Some(v)),
        Err(Failure::Decode(m)) => Err(corrupt(m)),
        // Python's own text: `int()` over the digit limit escapes `json.loads` as a raw ValueError.
        Err(Failure::TooManyDigits(n)) => Err(WorkflowError::builtin(
            "ValueError",
            crate::json::JsonError::IntegerTooLarge(n).to_string(),
        )),
        // DIV-FLOAT, DIV-LONE-SURROGATE, DIV-NESTING: Python reads these, the state reader refuses them.
        Err(Failure::Refused(e)) => Err(corrupt(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_strings_follow_pathlib() {
        assert_eq!(py_path_str(Path::new("./a//b/")), "a/b");
        assert_eq!(py_path_str(Path::new("/a/./b")), "/a/b");
        assert_eq!(py_path_str(Path::new("")), ".");
        assert_eq!(py_path_str(Path::new("../x")), "../x");
        assert_eq!(py_path_str(Path::new("//a")), "//a");
        assert_eq!(py_path_str(Path::new("///a")), "/a");
        assert_eq!(py_path_str(Path::new("////")), "/");
        assert_eq!(py_path_str(Path::new("/")), "/");
        assert_eq!(py_path_str(Path::new("state.json/")), "state.json");
        assert_eq!(py_path_str(Path::new(".")), ".");
    }

    #[test]
    fn repr_of_names_is_pythons_exactly() {
        // Expected texts generated with Python 3.14: repr(name).
        let names = [
            ("a\u{80}\u{9f}b", "'a\\x80\\x9fb'"),
            ("nb\u{a0}sp", "'nb\\xa0sp'"),
            ("soft\u{ad}hyphen", "'soft\\xadhyphen'"),
            ("zw\u{200b}sp", "'zw\\u200bsp'"),
            ("ideo\u{3000}space", "'ideo\\u3000space'"),
            ("pua\u{e000}", "'pua\\ue000'"),
            ("unassigned\u{378}", "'unassigned\\u0378'"),
            ("emoji\u{1f600}", "'emoji\u{1f600}'"),
            ("it's", "\"it's\""),
            ("say \"hi\"", "'say \"hi\"'"),
            ("both ' and \"", "'both \\' and \"'"),
            ("back\\slash", "'back\\\\slash'"),
            ("tab\u{9}here\u{a}", "'tab\\there\\n'"),
        ];
        for (name, want) in names {
            assert_eq!(py_repr_path(Path::new(name)), want, "{name:?}");
        }
        // Mixed with non-UTF-8 bytes (surrogateescape): the quote choice still follows Python.
        use std::ffi::OsStr;
        let mixed: [(&[u8], &str); 2] = [
            (
                &[0x61, 0xff, 0x62, 0x27, 0xe3, 0x80, 0x80],
                "\"a\\udcffb'\\u3000\"",
            ),
            (&[0x71, 0x22, 0x80, 0x27], "'q\"\\udc80\\''"),
        ];
        for (raw, want) in mixed {
            assert_eq!(py_repr_path(Path::new(OsStr::from_bytes(raw))), want);
        }
    }

    #[test]
    fn whitespace_positions_match_the_json_decoder() {
        // Values checked against json.loads in Python 3.14 (after read_text's newline translation).
        let cases = [
            ("", "line 1 column 1 (char 0)"),
            (" ", "line 1 column 2 (char 1)"),
            ("\n", "line 2 column 1 (char 1)"),
            ("\n\n  ", "line 3 column 3 (char 4)"),
            ("\t", "line 1 column 2 (char 1)"),
            ("\n\t", "line 2 column 2 (char 2)"),
            (" \r\n\t", "line 2 column 2 (char 3)"),
        ];
        let dir = scratch("ws");
        let f = dir.join("state.json");
        for (text, want) in cases {
            std::fs::write(&f, text).unwrap();
            let e = load_json(&f).unwrap_err();
            assert!(
                e.message()
                    .ends_with(&format!("state.json: Expecting value: {want}")),
                "{text:?}: {e}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wc-state-reader-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_every_outcome() {
        let dir = scratch("outcomes");
        let f = dir.join("state.json");
        assert_eq!(load_json(&f).unwrap(), None); // absent
        std::fs::write(&f, "null").unwrap();
        assert_eq!(load_json(&f).unwrap(), None);
        std::fs::write(&f, "{\"a\": [1, 2]}\r\n").unwrap();
        assert_eq!(load_json(&f).unwrap().unwrap()["a"][1], 2);
        std::fs::write(&f, "").unwrap();
        let e = load_json(&f).unwrap_err();
        assert_eq!(e.class(), "CorruptJsonError");
        assert!(
            e.message()
                .ends_with("state.json: Expecting value: line 1 column 1 (char 0)"),
            "{e}"
        );
        std::fs::write(&f, [0xff, 0xfe]).unwrap();
        assert_eq!(load_json(&f).unwrap_err().class(), "UnicodeDecodeError");
        std::fs::write(&f, "{").unwrap();
        assert_eq!(load_json(&f).unwrap_err().class(), "CorruptJsonError");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let e = load_json(&sub).unwrap_err();
        assert_eq!(e.class(), "IsADirectoryError");
        assert!(
            e.message().starts_with("[Errno 21] Is a directory: '"),
            "{e}"
        );
        let e = load_json(&f.join("below")).unwrap_err();
        assert_eq!(e.class(), "NotADirectoryError");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_utf8_path_bytes_show_as_surrogateescape() {
        use std::ffi::OsStr;
        // Python: repr(os.fsdecode(b"a\xff\x80b")) == "'a\\udcff\\udc80b'"
        let p = Path::new(OsStr::from_bytes(b"a\xff\x80b"));
        assert_eq!(py_repr_path(p), "'a\\udcff\\udc80b'");
        assert_eq!(py_path_str(p), "a\\udcff\\udc80b");
        // A valid multi-byte character followed by a truncated one.
        let p = Path::new(OsStr::from_bytes(b"\xc3\xa9\xe2\x82"));
        assert_eq!(py_repr_path(p), "'\u{e9}\\udce2\\udc82'");
    }

    #[test]
    fn a_trailing_slash_reads_the_file_and_an_empty_path_is_a_directory() {
        let dir = scratch("normalise");
        std::fs::write(dir.join("state.json"), "[1]").unwrap();
        let spelled = format!("{}/./state.json/", dir.display());
        assert!(load_json(Path::new(&spelled)).unwrap().is_some());
        let e = load_json(Path::new("")).unwrap_err();
        assert_eq!(
            (e.class(), e.message()),
            ("IsADirectoryError", "[Errno 21] Is a directory: '.'")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_error_carries_no_filename_and_an_open_error_does() {
        let err = std::io::Error::from_raw_os_error(5);
        assert_eq!(
            io_error(&err, None).message(),
            "[Errno 5] Input/output error"
        );
        assert_eq!(
            io_error(&err, Some("'p'".into())).message(),
            "[Errno 5] Input/output error: 'p'"
        );
    }
}
