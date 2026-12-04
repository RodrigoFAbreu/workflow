//! The error type of the functions that run git (port step 4b) and the small
//! Python behaviours they share: `str.split()`, `str.splitlines()`, `repr()` of
//! a JSON value, `dict ==`, the `OSError` text of a failed file read.
//!
//! The exceptions are slice 3a's [`WorkflowError`] (named classes and builtins).

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::git::GitError;
use crate::pyfmt::{py_repr_str, Utf8DecodeError};
use crate::pyjson::LoadsError;

/// A Python exception raised by one of the ported functions.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// `subprocess` / `UnicodeDecodeError` / `RuntimeError` raised by the git seam.
    Git(GitError),
    /// A named workflow exception or a Python builtin, from slice 3a's exception model.
    Workflow(WorkflowError),
}

impl Error {
    /// A class of `workflow_state.py`'s exception table (`WorkflowError::new`).
    pub fn workflow(class: &str, message: impl Into<String>) -> Self {
        Error::Workflow(WorkflowError::new(class, message))
    }

    /// A Python builtin class (`ValueError`, `IndexError`, ...).
    pub fn builtin(class: &'static str, message: impl Into<String>) -> Self {
        Error::Workflow(WorkflowError::builtin(class, message))
    }

    /// `type(exc).__name__`.
    pub fn class_name(&self) -> &str {
        match self {
            Error::Git(e) => e.class_name(),
            Error::Workflow(e) => e.class(),
        }
    }

    /// `str(exc)`.
    pub fn message(&self) -> String {
        match self {
            Error::Git(e) => e.to_string(),
            Error::Workflow(e) => e.message().to_owned(),
        }
    }

    /// True for `CalledProcessError`, the class the callers' `except` clauses catch.
    pub fn is_called_process(&self) -> bool {
        matches!(self, Error::Git(GitError::CalledProcess { .. }))
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for Error {}

impl From<GitError> for Error {
    fn from(e: GitError) -> Self {
        Error::Git(e)
    }
}

impl From<WorkflowError> for Error {
    fn from(e: WorkflowError) -> Self {
        Error::Workflow(e)
    }
}

impl From<LoadsError> for Error {
    fn from(e: LoadsError) -> Self {
        let class = match e {
            LoadsError::Decode(_) => "JSONDecodeError",
            _ => "ValueError",
        };
        Error::builtin(class, e.message())
    }
}

impl From<Utf8DecodeError> for Error {
    fn from(e: Utf8DecodeError) -> Self {
        Error::builtin("UnicodeDecodeError", e.to_string())
    }
}

/// `str.split()` with no argument: runs of `str.isspace()` characters separate, none yield empty fields.
pub fn py_split_ws(s: &str) -> Vec<&str> {
    s.split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|p| !p.is_empty())
        .collect()
}

/// `str.splitlines()` (no `keepends`): `\n`, `\r`, `\r\n`, `\v`, `\f`, `\x1c`-`\x1e`, `\x85`, ` `, ` `.
pub fn py_splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(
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
        ) {
            out.push(&s[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
                chars.next();
                next += 1;
            }
            start = next;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// `type(value).__name__` of a decoded JSON value.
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

/// An integer token as Python prints it: `-0` is `0`. The state value keeps the
/// token `-0` (D-008 canonicalises it only when writing), while Python's int is
/// `0`, so every place that prints, tests or compares a number (`repr`,
/// truthiness, `==`) goes through here.
fn py_int_text(n: &serde_json::Number) -> String {
    let t = n.to_string();
    if t == "-0" {
        "0".into()
    } else {
        t
    }
}

/// `repr(value)` of a decoded JSON value (integers only: floats are outside the domain).
pub fn py_repr_json(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => py_int_text(n),
        Value::String(s) => py_repr_str(s),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(py_repr_json).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr_json(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python truthiness of a decoded JSON value.
pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => py_int_text(n) != "0",
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

/// Python `==` between two decoded JSON values: `True == 1`, `-0 == 0`, dicts
/// compare without regard to key order.
pub fn py_eq(a: &Value, b: &Value) -> bool {
    fn as_int(v: &Value) -> Option<String> {
        match v {
            Value::Bool(x) => Some(if *x { "1".into() } else { "0".into() }),
            Value::Number(n) => Some(py_int_text(n)),
            _ => None,
        }
    }
    if let (Some(x), Some(y)) = (as_int(a), as_int(b)) {
        return x == y;
    }
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => false,
    }
}

/// `Optional[dict] != Optional[dict]` negated.
pub fn py_eq_opt(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => py_eq(x, y),
        _ => false,
    }
}

/// `strerror` text of the errno values a file read can fail with.
fn strerror(errno: i32) -> Option<&'static str> {
    Some(match errno {
        1 => "Operation not permitted",
        2 => "No such file or directory",
        5 => "Input/output error",
        13 => "Permission denied",
        20 => "Not a directory",
        21 => "Is a directory",
        36 => "File name too long",
        40 => "Too many levels of symbolic links",
        _ => return None,
    })
}

/// The Python exception a failed `open(path)` raises: class and `str(exc)`.
pub fn os_error_for_path(e: &std::io::Error, path_text: &str) -> Error {
    let errno = e.raw_os_error().unwrap_or(0);
    let class: &'static str = match errno {
        2 => "FileNotFoundError",
        1 | 13 => "PermissionError",
        20 => "NotADirectoryError",
        21 => "IsADirectoryError",
        _ => "OSError",
    };
    let text = strerror(errno).map(str::to_owned).unwrap_or_else(|| {
        let full = e.to_string();
        full.split(" (os error").next().unwrap_or("").to_owned()
    });
    Error::builtin(
        class,
        format!("[Errno {errno}] {text}: {}", py_repr_str(path_text)),
    )
}

/// `str(PurePosixPath(s))`: collapses `//` (two leading slashes are kept),
/// drops `.` components and a trailing slash; the empty path is `.`.
pub fn py_path_str(s: &str) -> String {
    let rooted = s.starts_with('/');
    let double = s.starts_with("//") && !s.starts_with("///");
    let parts: Vec<&str> = s
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let body = parts.join("/");
    let prefix = if double {
        "//"
    } else if rooted {
        "/"
    } else {
        ""
    };
    if body.is_empty() && prefix.is_empty() {
        ".".into()
    } else {
        format!("{prefix}{body}")
    }
}

/// `str(Path(base) / rel)` for POSIX strings: an absolute `rel` replaces the base.
pub fn py_path_join(base: &str, rel: &str) -> String {
    if rel.starts_with('/') {
        return py_path_str(rel);
    }
    py_path_str(&format!("{}/{}", py_path_str(base), rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_matches_python() {
        assert_eq!(py_splitlines("a\nb\r\nc\rd"), vec!["a", "b", "c", "d"]);
        assert_eq!(py_splitlines("a\n\nb\n"), vec!["a", "", "b"]);
        assert_eq!(
            py_splitlines("a\u{2028}b\u{85}c\u{b}d"),
            vec!["a", "b", "c", "d"]
        );
        assert!(py_splitlines("").is_empty());
        assert_eq!(py_splitlines("\n"), vec![""]);
    }

    #[test]
    fn path_str_matches_pathlib() {
        assert_eq!(py_path_str("a//b/./c/"), "a/b/c");
        assert_eq!(py_path_str("//a"), "//a");
        assert_eq!(py_path_str("///a"), "/a");
        assert_eq!(py_path_str(""), ".");
        assert_eq!(py_path_join(".", "x/y"), "x/y");
        assert_eq!(py_path_join("/r", "/abs"), "/abs");
    }

    #[test]
    fn eq_follows_python() {
        let t: Value = serde_json::from_str("true").unwrap();
        let one: Value = serde_json::from_str("1").unwrap();
        let neg0: Value = serde_json::from_str("-0").unwrap();
        let zero: Value = serde_json::from_str("0").unwrap();
        assert!(py_eq(&t, &one));
        assert!(py_eq(&neg0, &zero));
        assert!(!py_eq(&one, &Value::Null));
    }
}
