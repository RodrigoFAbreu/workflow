//! Python text semantics the fingerprint port needs (step 2a): the `re` classes
//! `\s`, `\d` and `\w` for `str`, `str.splitlines`, `str()` and `repr()` of a JSON
//! value, and `pathlib.PurePosixPath` joining. The Unicode tables are generated
//! from Python 3.14 (`pytables`); a test pins `\s` against the 29 characters
//! Python reports.

use serde_json::Value;

use crate::pyfmt::py_repr_str;
use crate::pytables::{DECIMAL, PUNCT_SYMBOL_SPACE, WORD};

fn in_table(table: &[(u32, u32)], c: char) -> bool {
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

/// `re` `\s` (and `str.isspace()`) for a `str` character.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `re` `\d` for a `str` character (Unicode category Nd).
pub fn is_decimal(c: char) -> bool {
    in_table(DECIMAL, c)
}

/// `re` `\w` for a `str` character.
pub fn is_word(c: char) -> bool {
    in_table(WORD, c)
}

/// True when `unicodedata.category(c)` starts with `P`, `S` or `Z`.
pub fn is_punct_symbol_space(c: char) -> bool {
    in_table(PUNCT_SYMBOL_SPACE, c)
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

/// `type(value).__name__` of a JSON value read by `json.loads`.
pub fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `str(value)` of a JSON value read by `json.loads` (no floats: the readers refuse them).
pub fn py_str_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr_value(other),
    }
}

/// `repr(value)` of a JSON value read by `json.loads`.
pub fn py_repr_value(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            let t = n.to_string();
            if t.trim_start_matches('-').bytes().all(|b| b == b'0') {
                "0".to_string()
            } else {
                t
            }
        }
        Value::String(s) => py_repr_str(s),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(py_repr_value).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr_value(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `str(Path(base).joinpath(*parts))` for POSIX paths: empty and `.` components
/// vanish, `..` stays, a leading `//` (exactly two slashes) is kept, an empty
/// result is `.`. A part that starts with `/` restarts the path, as pathlib does.
pub fn posix_join(base: &str, parts: &[&str]) -> String {
    let mut root = "";
    let mut comps: Vec<&str> = Vec::new();
    for piece in std::iter::once(base).chain(parts.iter().copied()) {
        if piece.starts_with('/') {
            let slashes = piece.len() - piece.trim_start_matches('/').len();
            root = if slashes == 2 { "//" } else { "/" };
            comps.clear();
        }
        comps.extend(piece.split('/').filter(|c| !c.is_empty() && *c != "."));
    }
    let body = comps.join("/");
    match (root, body.is_empty()) {
        ("", true) => ".".to_string(),
        (r, _) => format!("{r}{body}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn values_and_paths() {
        let v: Value = serde_json::from_str(r#"{"a": [1, null, true, "x'y"], "b": -0}"#).unwrap();
        assert_eq!(py_repr_value(&v), "{'a': [1, None, True, \"x'y\"], 'b': 0}");
        assert_eq!(py_str_value(&Value::String("q".into())), "q");
        assert_eq!(posix_join("a//b/./c/", &["d"]), "a/b/c/d");
        assert_eq!(posix_join(".", &["x"]), "x");
        assert_eq!(posix_join("", &[]), ".");
        assert_eq!(posix_join("//r", &["x"]), "//r/x");
        assert_eq!(posix_join("///r", &["x"]), "/r/x");
    }
}
