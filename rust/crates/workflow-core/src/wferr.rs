//! The error type of the functions that run git (port step 4b), and the
//! `OSError` of a failed file read. The generic Python behaviours live in
//! `crate::pyfmt`.
//!
//! The exceptions are slice 3a's [`WorkflowError`] (named classes and builtins).

use crate::errors::WorkflowError;
use crate::git::{Captured, GitError};
use crate::pyfmt::{py_repr_list, py_repr_str, Utf8DecodeError};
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

impl Error {
    /// `repr(exc)` (`BaseException.__repr__`: the class name and the `repr` of `args`), for the
    /// classes the ported functions raise (step 5g, `{exc!r}` in `_resolve_one_obligation`):
    /// `CalledProcessError(rc, [cmd])` (`check=True`), `CalledProcessError(rc, [args], stdout,
    /// stderr)` (`_hardened_run*`, which pass the outputs positionally) and `TimeoutExpired([cmd], timeout)` (their `args` are
    /// the positional arguments `subprocess.run` passes), an `OSError` from a failed spawn as
    /// `Class(errno, 'strerror')` (the filename is not in `args`), `UnicodeDecodeError('utf-8',
    /// b'<the undecoded output>', start, end, 'reason')`, `KeyError(<key repr>)` (its `str` is
    /// already the key's `repr`), an `OSError` raised by a file call as
    /// [`crate::pyfmt::os::exception_repr`] gives it, and every other class `Class('message')` (one
    /// argument, the message; the coded classes pass only their detail to `Exception`).
    pub fn py_repr(&self) -> String {
        match self {
            Error::Carried(inner, _) => inner.py_repr(),
            Error::Git(GitError::CalledProcess {
                returncode,
                cmd,
                stdout,
                stderr,
                positional_output,
            }) => {
                let mut args = format!("{returncode}, {}", py_repr_list(cmd));
                if *positional_output {
                    for out in [stdout, stderr] {
                        args.push_str(", ");
                        args.push_str(&match out {
                            Captured::Text(t) => py_repr_str(t),
                            Captured::Bytes(b) => crate::pyfmt::py_repr_bytes(b),
                        });
                    }
                }
                format!("CalledProcessError({args})")
            }
            Error::Git(GitError::Timeout { cmd, timeout }) => {
                format!(
                    "TimeoutExpired({}, {})",
                    py_repr_list(cmd),
                    timeout.py_str()
                )
            }
            Error::Git(GitError::Spawn(e)) => format!(
                "{}({}, {})",
                e.class_name(),
                e.errno,
                py_repr_str(&crate::pyfmt::os::strerror(e.errno))
            ),
            Error::Git(GitError::Decode(e, object)) => format!(
                "UnicodeDecodeError('utf-8', {}, {}, {}, {})",
                crate::pyfmt::py_repr_bytes(object),
                e.start,
                e.end,
                py_repr_str(e.reason)
            ),
            Error::Git(other) => format!(
                "{}({})",
                other.class_name(),
                py_repr_str(&other.to_string())
            ),
            Error::Workflow(w) if w.attr(crate::errors::ARGS_REPR).is_some() => {
                match w.attr(crate::errors::ARGS_REPR) {
                    Some(crate::errors::Attr::Str(args)) => format!("{}({args})", w.class()),
                    _ => unreachable!("checked by the guard"),
                }
            }
            Error::Workflow(w) if w.class() == "KeyError" => format!("KeyError({})", w.message()),
            Error::Workflow(w) => crate::pyfmt::os::exception_repr(w),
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
    use crate::git::{Captured, SpawnError, Timeout};
    use serde_json::json;

    /// Each expected text is `repr(exc)` printed by live Python 3.14.10 for the same exception.
    #[test]
    fn py_repr_matches_python_for_every_class_the_ported_functions_raise() {
        let cmd = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cases: Vec<(Error, &str)> = vec![
            (
                Error::Git(GitError::CalledProcess {
                    returncode: 128,
                    cmd: cmd(&["git", "rev-parse", "it's"]),
                    stdout: Captured::Text("o".into()),
                    stderr: Captured::Text("e".into()),
                    positional_output: false,
                }),
                r#"CalledProcessError(128, ['git', 'rev-parse', "it's"])"#,
            ),
            (
                Error::Git(GitError::Timeout {
                    cmd: cmd(&["git", "x"]),
                    timeout: Timeout::Int(120),
                }),
                "TimeoutExpired(['git', 'x'], 120)",
            ),
            (
                Error::Git(GitError::Timeout {
                    cmd: cmd(&["git", "x"]),
                    timeout: Timeout::Float(1.5),
                }),
                "TimeoutExpired(['git', 'x'], 1.5)",
            ),
            (
                Error::Git(GitError::Spawn(SpawnError {
                    errno: 2,
                    filename_repr: "'/no/such/git'".into(),
                })),
                "FileNotFoundError(2, 'No such file or directory')",
            ),
            (
                Error::Git(GitError::Decode(
                    crate::pyfmt::decode_utf8_strict(b"ab\xff'\"").unwrap_err(),
                    b"ab\xff'\"".to_vec(),
                )),
                r#"UnicodeDecodeError('utf-8', b'ab\xff\'"', 2, 3, 'invalid start byte')"#,
            ),
            (
                Error::Git(GitError::Runtime("boom".into())),
                "RuntimeError('boom')",
            ),
            (
                Error::Git(GitError::Value("embedded null byte")),
                "ValueError('embedded null byte')",
            ),
            (
                crate::pyfmt::ops::py_subscript(&json!({}), "base_commit")
                    .unwrap_err()
                    .into(),
                "KeyError('base_commit')",
            ),
            (
                crate::pyfmt::ops::py_subscript(&json!({}), "it's")
                    .unwrap_err()
                    .into(),
                r#"KeyError("it's")"#,
            ),
            (
                Error::workflow("VerifierExecutionError", r#"x "y""#),
                r#"VerifierExecutionError('x "y"')"#,
            ),
            (
                os_error_for_path(&std::io::Error::from_raw_os_error(2), "/no/such"),
                "FileNotFoundError(2, 'No such file or directory')",
            ),
            (
                crate::pyjson::loads("{").unwrap_err().into(),
                "JSONDecodeError('Expecting property name enclosed in double quotes: line 1 \
                 column 2 (char 1)')",
            ),
        ];
        for (e, want) in cases {
            assert_eq!(e.py_repr(), want);
        }
        let hardened = |stdout: Captured, stderr: Captured, args: &[&str]| {
            Error::Git(
                GitError::CalledProcess {
                    returncode: 128,
                    cmd: cmd(args),
                    stdout,
                    stderr,
                    positional_output: false,
                }
                .raised_positionally(),
            )
        };
        assert_eq!(
            hardened(
                Captured::Text(String::new()),
                Captured::Text("fatal: bad\n".into()),
                &["show", "x:y"]
            )
            .py_repr(),
            r"CalledProcessError(128, ['show', 'x:y'], '', 'fatal: bad\n')"
        );
        assert_eq!(
            hardened(
                Captured::Bytes(Vec::new()),
                Captured::Bytes(b"fatal: it's\n".to_vec()),
                &["cat-file", "blob", "x"]
            )
            .py_repr(),
            r#"CalledProcessError(128, ['cat-file', 'blob', 'x'], b'', b"fatal: it's\n")"#
        );
        let ids: [(serde_json::Value, &str); 5] = [
            (json!(5), "InvalidWorkItemIdError(5)"),
            (json!(null), "InvalidWorkItemIdError(None)"),
            (json!([1]), "InvalidWorkItemIdError([1])"),
            (json!("bad id"), "InvalidWorkItemIdError('bad id')"),
            (json!(true), "InvalidWorkItemIdError(True)"),
        ];
        for (v, want) in ids {
            let e: Error = crate::fingerprint::validate_work_item_id(&v)
                .unwrap_err()
                .into();
            assert_eq!(e.py_repr(), want);
        }
        let e: Error = crate::fingerprint::validate_work_item_type(&json!("weird"))
            .unwrap_err()
            .into();
        assert_eq!(e.py_repr(), "InvalidWorkItemTypeError('weird')");
    }
}
