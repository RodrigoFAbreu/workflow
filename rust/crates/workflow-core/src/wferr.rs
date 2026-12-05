//! The error type of the functions that run git (port step 4b), and the
//! `OSError` of a failed file read. The generic Python behaviours live in
//! `crate::pyfmt`.
//!
//! The exceptions are slice 3a's [`WorkflowError`] (named classes and builtins).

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
    /// An error of the git seam that `_attach_ownership_evidence` annotated: the exception keeps
    /// its class and text, the scratch [`WorkflowError`] carries the attributes set on it.
    Carried(Box<Error>, Box<WorkflowError>),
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
            Error::Carried(inner, _) => inner.class_name(),
            Error::Workflow(e) => e.class(),
        }
    }

    /// `str(exc)`.
    pub fn message(&self) -> String {
        match self {
            Error::Git(e) => e.to_string(),
            Error::Carried(inner, _) => inner.message(),
            Error::Workflow(e) => e.message().to_owned(),
        }
    }

    /// True for `CalledProcessError`, the class the callers' `except` clauses catch.
    pub fn is_called_process(&self) -> bool {
        match self {
            Error::Carried(inner, _) => inner.is_called_process(),
            other => matches!(other, Error::Git(GitError::CalledProcess { .. })),
        }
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
