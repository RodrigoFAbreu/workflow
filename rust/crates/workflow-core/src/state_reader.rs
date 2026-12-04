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
//! | a directory | `IsADirectoryError: [Errno 21] Is a directory: 'p'` | same text | identical |
//! | integer over 4300 digits | `ValueError` (raw) | `ValueError`, same text | identical |
//! | any other corrupt content | `CorruptJsonError`, the `json` decoder's text | `CorruptJsonError`, serde_json's text | divergence `DIV-CORRUPT-STATE` (D-007) |
//! | not UTF-8 | raw `UnicodeDecodeError` | `UnicodeDecodeError`, own text | divergence `DIV-STATE-NOT-UTF8` (D-007) |
//! | a float, a lone surrogate escape, nesting over 127 | read successfully | refused as `CorruptJsonError` | divergences `DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING` |
//!
//! The divergent inputs only arise from a hand edit (or, for the last row, are
//! outside the parity domain, D-006/D-007/D-008), so they are not reachable
//! through Workflow commands.

use std::io::ErrorKind;
use std::path::{Component, Path};

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::json::{parse_state, JsonError};

/// `str(Path(p))`: components joined by `/`, `.` and empty parts dropped, `.` when nothing is left.
pub fn py_path_str(path: &Path) -> String {
    let mut out = String::new();
    let mut rooted = false;
    let mut parts: Vec<String> = Vec::new();
    for c in path.components() {
        match c {
            Component::RootDir => rooted = true,
            Component::CurDir | Component::Prefix(_) => {}
            Component::ParentDir => parts.push("..".to_string()),
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
        }
    }
    if rooted {
        out.push('/');
    }
    out.push_str(&parts.join("/"));
    if out.is_empty() {
        out.push('.');
    }
    out
}

/// `repr(str)` for the common cases: single quotes, unless the text holds a
/// single quote and no double quote; backslash, newline, carriage return and
/// tab escaped; other control characters as `\xNN`.
pub fn py_repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// What `open()` raises, as Python formats it: `[Errno N] strerror: 'path'`.
fn io_error(err: &std::io::Error, path: &Path) -> WorkflowError {
    let shown = py_repr_str(&py_path_str(path));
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
    WorkflowError::builtin(class, format!("[Errno {errno}] {text}: {shown}"))
}

/// Python's `Path.read_text()` newline handling: `\r\n` and `\r` become `\n`.
fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `json.decoder`'s position suffix: `line L column C (char K)`.
fn position(text: &str, pos: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let upto = &chars[..pos.min(chars.len())];
    let lineno = upto.iter().filter(|c| **c == '\n').count() + 1;
    let colno = match upto.iter().rposition(|c| *c == '\n') {
        Some(i) => pos - i,
        None => pos + 1,
    };
    format!("line {lineno} column {colno} (char {pos})")
}

/// The `JSONDecodeError` text of the inputs the Workflow's own tooling could
/// leave behind (an empty or whitespace-only file) and of a leading BOM; `None`
/// for every other corrupt input (divergence `DIV-CORRUPT-STATE`).
fn python_decoder_message(text: &str) -> Option<String> {
    if text.starts_with('\u{feff}') {
        return Some(format!(
            "Unexpected UTF-8 BOM (decode using utf-8-sig): {}",
            position(text, 0)
        ));
    }
    if text.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
        let end = text.chars().count();
        return Some(format!("Expecting value: {}", position(text, end)));
    }
    None
}

/// `_load_json(path)`: `Ok(None)` for an absent file or JSON `null`.
pub fn load_json(path: &Path) -> Result<Option<Value>, WorkflowError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&e, path)),
    };
    let text = match String::from_utf8(bytes) {
        Ok(t) => universal_newlines(&t),
        Err(e) => {
            // DIV-STATE-NOT-UTF8: Python's text is "'utf-8' codec can't decode byte ..." (its own decoder wording).
            return Err(WorkflowError::builtin(
                "UnicodeDecodeError",
                format!("state file is not valid UTF-8: {}", e.utf8_error()),
            ));
        }
    };
    let corrupt = |detail: String| {
        WorkflowError::new(
            "CorruptJsonError",
            format!("{}: {detail}", py_path_str(path)),
        )
    };
    if let Some(detail) = python_decoder_message(&text) {
        return Err(corrupt(detail));
    }
    match parse_state(text.as_bytes()) {
        Ok(Value::Null) => Ok(None),
        Ok(v) => Ok(Some(v)),
        // Python's own text: `int()` over the digit limit escapes `json.loads` as a raw ValueError.
        Err(e @ JsonError::IntegerTooLarge(_)) => {
            Err(WorkflowError::builtin("ValueError", e.to_string()))
        }
        // DIV-CORRUPT-STATE (and DIV-FLOAT, DIV-LONE-SURROGATE, DIV-NESTING): serde_json's wording.
        Err(e) => Err(corrupt(e.to_string())),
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
    }

    #[test]
    fn repr_follows_python() {
        assert_eq!(py_repr_str("a"), "'a'");
        assert_eq!(py_repr_str("it's"), "\"it's\"");
        assert_eq!(py_repr_str("it's \"q\""), "'it\\'s \"q\"'");
        assert_eq!(py_repr_str("a\\b\n"), "'a\\\\b\\n'");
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
        ];
        for (text, want) in cases {
            assert_eq!(
                python_decoder_message(text).unwrap(),
                format!("Expecting value: {want}"),
                "{text:?}"
            );
        }
        assert_eq!(universal_newlines("\r\n"), "\n");
        assert_eq!(universal_newlines(" \r\n\t"), " \n\t");
        assert_eq!(
            python_decoder_message(" \n\t").unwrap(),
            "Expecting value: line 2 column 2 (char 3)"
        );
        assert!(python_decoder_message("{").is_none());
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
}
