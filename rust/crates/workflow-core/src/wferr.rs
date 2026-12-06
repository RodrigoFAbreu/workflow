//! The error type of the functions that run git (port step 4b), and the
//! `OSError` of a failed file read. The generic Python behaviours live in
//! `crate::pyfmt`.
//!
//! The exceptions are slice 3a's [`WorkflowError`] (named classes and builtins).

use crate::errors::{Attr, WorkflowError};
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
    /// An error that is not a [`WorkflowError`] with attributes set on it (`exc.name = value` on
    /// any exception: `_attach_ownership_evidence`, or [`attach`]): the exception keeps the inner
    /// error's class and text, the scratch [`WorkflowError`] carries the attributes.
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

    /// `getattr(exc, name, None)` for an attribute the port sets or a class defines: a
    /// [`WorkflowError`]'s own, or for a carried error the scratch's first and then the inner
    /// error's. A bare git-seam error ([`Error::Git`]) answers `None` for every name: the
    /// attributes Python's `CalledProcessError` and `OSError` carry (`returncode`, `cmd`,
    /// `stdout`, `stderr`, `errno`, `filename`, ...) are the [`GitError`] value's own fields,
    /// read from it directly, not through this lookup.
    pub fn attr(&self, name: &str) -> Option<&Attr> {
        match self {
            Error::Workflow(e) => e.attr(name),
            Error::Carried(inner, scratch) => scratch.attr(name).or_else(|| inner.attr(name)),
            Error::Git(_) => None,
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

/// `exc.<name> = value` on any exception the port raises (Python sets attributes on whatever it
/// caught: `binding` and `bundle_id` in `assert_apply_review_feedback_binding`). A
/// [`WorkflowError`] takes the attribute itself; a carried error takes it on its scratch; any other
/// error (the git seam's) is wrapped as [`Error::Carried`] with a new scratch, so its class, text
/// and `Display` stay the inner error's and [`Error::attr`] reads the attribute.
///
/// Outside the contract: an attribute that feeds the exception's own `str()` in Python
/// (`returncode` or `cmd` of a `CalledProcessError`, `args`, `errno`, `strerror` or `filename` of
/// an `OSError`). Python's text changes with it; here the attribute lands on the scratch and the
/// text stays the inner error's. The port attaches only attributes no `str()` reads (`binding`,
/// `bundle_id`, the ownership evidence).
pub fn attach(err: Error, name: &'static str, value: Attr) -> Error {
    match err {
        Error::Workflow(mut e) => {
            e.set_attr(name, value);
            Error::Workflow(e)
        }
        Error::Carried(inner, mut scratch) => {
            scratch.set_attr(name, value);
            Error::Carried(inner, scratch)
        }
        other => {
            let mut scratch = WorkflowError::builtin("Exception", other.message());
            scratch.set_attr(name, value);
            Error::Carried(Box::new(other), Box::new(scratch))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{Captured, GitError};
    use serde_json::json;

    fn called_process() -> Error {
        Error::Git(GitError::CalledProcess {
            returncode: 1,
            cmd: vec!["git".into(), "x".into()],
            stdout: Captured::Text(String::new()),
            stderr: Captured::Text(String::new()),
        })
    }

    #[test]
    fn attach_sets_the_attribute_on_a_workflow_error_itself() {
        let e = Error::workflow("CorruptJsonError", "bad");
        let e = attach(e, "binding", Attr::Json(json!({"k": 1})));
        let Error::Workflow(w) = &e else {
            panic!("a workflow error stays a workflow error: {e:?}")
        };
        assert_eq!(w.attr("binding"), Some(&Attr::Json(json!({"k": 1}))));
        assert_eq!(e.attr("binding"), Some(&Attr::Json(json!({"k": 1}))));
        assert_eq!(e.class_name(), "CorruptJsonError");
        assert_eq!(e.to_string(), "bad");
        // A second value replaces the first; another name is added.
        let e = attach(e, "binding", Attr::Str("b".into()));
        let e = attach(e, "bundle_id", Attr::OptStr(None));
        assert_eq!(e.attr("binding"), Some(&Attr::Str("b".into())));
        assert_eq!(e.attr("bundle_id"), Some(&Attr::OptStr(None)));
        assert_eq!(e.attr("absent"), None);
    }

    #[test]
    fn attach_carries_a_git_error_with_its_class_text_and_display() {
        let inner = called_process();
        assert_eq!(inner.attr("binding"), None);
        let e = attach(inner.clone(), "binding", Attr::Json(json!(null)));
        let Error::Carried(boxed, scratch) = &e else {
            panic!("a git error is carried: {e:?}")
        };
        assert_eq!(**boxed, inner);
        assert_eq!(scratch.attr("binding"), Some(&Attr::Json(json!(null))));
        assert_eq!(e.class_name(), "CalledProcessError");
        assert_eq!(e.message(), inner.message());
        assert_eq!(e.to_string(), inner.to_string());
        assert!(e.is_called_process());
        assert_eq!(e.attr("binding"), Some(&Attr::Json(json!(null))));
        // A carried error is not wrapped twice: the next attribute lands on the same scratch.
        let e = attach(e, "bundle_id", Attr::Str("id".into()));
        let Error::Carried(boxed, scratch) = &e else {
            panic!("still carried: {e:?}")
        };
        assert_eq!(**boxed, inner);
        assert_eq!(scratch.attr("binding"), Some(&Attr::Json(json!(null))));
        assert_eq!(e.attr("bundle_id"), Some(&Attr::Str("id".into())));
    }

    #[test]
    fn a_carried_error_reads_the_scratch_first_then_the_inner_error() {
        let mut inner = WorkflowError::new("CorruptJsonError", "bad");
        inner.set_attr("binding", Attr::Str("inner".into()));
        inner.set_attr("only_inner", Attr::Str("i".into()));
        let mut scratch = WorkflowError::builtin("Exception", "bad");
        scratch.set_attr("binding", Attr::Str("scratch".into()));
        let e = Error::Carried(Box::new(Error::Workflow(inner)), Box::new(scratch));
        assert_eq!(e.attr("binding"), Some(&Attr::Str("scratch".into())));
        assert_eq!(e.attr("only_inner"), Some(&Attr::Str("i".into())));
        assert_eq!(e.attr("none"), None);
    }

    #[test]
    fn attach_on_a_builtin_sets_it_directly() {
        let e = attach(
            Error::builtin("ValueError", "v"),
            "bundle_id",
            Attr::Str("x".into()),
        );
        assert!(matches!(e, Error::Workflow(_)));
        assert_eq!(e.class_name(), "ValueError");
        assert_eq!(e.attr("bundle_id"), Some(&Attr::Str("x".into())));
    }
}
