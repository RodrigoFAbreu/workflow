//! The exceptions and warnings the parser can raise, in Python's terms.

use std::fmt;

/// The class of a raised `SyntaxError` (or subclass).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxErrorClass {
    /// `SyntaxError`.
    SyntaxError,
    /// `IndentationError`, a `SyntaxError` subclass.
    IndentationError,
    /// `TabError`, an `IndentationError` subclass.
    TabError,
}

impl SyntaxErrorClass {
    /// The Python class name.
    pub fn name(self) -> &'static str {
        match self {
            SyntaxErrorClass::SyntaxError => "SyntaxError",
            SyntaxErrorClass::IndentationError => "IndentationError",
            SyntaxErrorClass::TabError => "TabError",
        }
    }
}

/// A `SyntaxError` instance: `msg` plus the location tuple
/// `(filename, lineno, offset, text, end_lineno, end_offset)`. Offsets are
/// 1-based character columns, as CPython stores them; `None` is Python's `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    /// The exception class.
    pub class: SyntaxErrorClass,
    /// The message (`exc.msg`).
    pub msg: String,
    /// `exc.filename`.
    pub filename: Option<String>,
    /// `exc.lineno`.
    pub lineno: Option<i64>,
    /// `exc.offset`.
    pub offset: Option<i64>,
    /// `exc.text`.
    pub text: Option<String>,
    /// `exc.end_lineno`.
    pub end_lineno: Option<i64>,
    /// `exc.end_offset`.
    pub end_offset: Option<i64>,
}

/// `os.path.basename`-like helper of `SyntaxError.__str__` (`my_basename`):
/// the text after the last `/`. CPython splits at `SEP`, which is `/` on the
/// POSIX systems the port targets.
fn my_basename(name: &str) -> &str {
    match name.rfind('/') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

impl fmt::Display for SyntaxError {
    /// `SyntaxError.__str__` (`SyntaxError_str` in Objects/exceptions.c).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let filename = self.filename.as_deref().map(my_basename);
        match (filename, self.lineno) {
            (Some(name), Some(line)) => write!(f, "{} ({}, line {})", self.msg, name, line),
            (Some(name), None) => write!(f, "{} ({})", self.msg, name),
            (None, Some(line)) => write!(f, "{} (line {})", self.msg, line),
            (None, None) => f.write_str(&self.msg),
        }
    }
}

/// A raised exception (CPython's pending error indicator).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PyErr {
    /// A `SyntaxError` or subclass.
    Syntax(SyntaxError),
    /// `MemoryError(msg)`.
    Memory(String),
    /// `OverflowError(msg)`.
    Overflow(String),
    /// `ValueError(msg)`.
    Value(String),
    /// `SystemError(msg)`.
    System(String),
    /// `UnicodeDecodeError`, by its `str()`.
    UnicodeDecode(String),
}

impl PyErr {
    /// The Python class name.
    pub fn class_name(&self) -> &'static str {
        match self {
            PyErr::Syntax(e) => e.class.name(),
            PyErr::Memory(_) => "MemoryError",
            PyErr::Overflow(_) => "OverflowError",
            PyErr::Value(_) => "ValueError",
            PyErr::System(_) => "SystemError",
            PyErr::UnicodeDecode(_) => "UnicodeDecodeError",
        }
    }
}

impl fmt::Display for PyErr {
    /// `str(exc)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PyErr::Syntax(e) => e.fmt(f),
            PyErr::Memory(m)
            | PyErr::Overflow(m)
            | PyErr::Value(m)
            | PyErr::System(m)
            | PyErr::UnicodeDecode(m) => f.write_str(m),
        }
    }
}

/// The category of an emitted warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningCategory {
    /// `SyntaxWarning`.
    SyntaxWarning,
    /// `DeprecationWarning`.
    DeprecationWarning,
}

impl WarningCategory {
    /// The Python class name.
    pub fn name(self) -> &'static str {
        match self {
            WarningCategory::SyntaxWarning => "SyntaxWarning",
            WarningCategory::DeprecationWarning => "DeprecationWarning",
        }
    }
}

/// A warning the parser emitted through `PyErr_WarnExplicitObject(category,
/// message, filename, lineno, NULL, NULL)`, in emission order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    /// The category.
    pub category: WarningCategory,
    /// The message.
    pub message: String,
    /// The line number passed with it.
    pub lineno: i64,
}

impl Warning {
    /// `warnings.formatwarning(message, category, filename, lineno, line="")`:
    /// `{filename}:{lineno}: {category}: {message}\n`, the text the default
    /// `showwarning` writes to stderr before the source line it reads with
    /// `linecache` (from disk, not from the parsed text), which the caller adds.
    /// `filename` is the one given to the parse.
    pub fn format(&self, filename: &str) -> String {
        format!(
            "{filename}:{}: {}: {}\n",
            self.lineno,
            self.category.name(),
            self.message
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(filename: Option<&str>, lineno: Option<i64>) -> SyntaxError {
        SyntaxError {
            class: SyntaxErrorClass::SyntaxError,
            msg: "invalid syntax".into(),
            filename: filename.map(str::to_owned),
            lineno,
            offset: None,
            text: None,
            end_lineno: None,
            end_offset: None,
        }
    }

    #[test]
    fn str_matches_syntax_error_str() {
        assert_eq!(
            err(Some("scripts/x.py"), Some(3)).to_string(),
            "invalid syntax (x.py, line 3)"
        );
        assert_eq!(
            err(Some("a/b/"), Some(1)).to_string(),
            "invalid syntax (, line 1)"
        );
        assert_eq!(err(Some("x.py"), None).to_string(), "invalid syntax (x.py)");
        assert_eq!(err(None, Some(2)).to_string(), "invalid syntax (line 2)");
        assert_eq!(err(None, None).to_string(), "invalid syntax");
    }
}
