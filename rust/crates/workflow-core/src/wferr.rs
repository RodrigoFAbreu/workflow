//! The error type of the functions that run git (port step 4b), and the
//! `OSError` of a failed file read. The generic Python behaviours live in
//! `crate::pyfmt`.
//!
//! The exceptions are slice 3a's [`WorkflowError`] (named classes and builtins).

use crate::errors::{Attr, WorkflowError};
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

    /// True for a refusal of the port's JSON domain: the `ValueError` a reader (text or bytes) or
    /// the canonical writer raises for what Python reads or writes, marked where it is raised
    /// ([`crate::errors::DOMAIN_REFUSAL`]): a lone surrogate, as an escape or as encoded bytes
    /// (D-006), a float (D-007), more than 127 levels to write (D-008) or more than 1,000 to read
    /// (D-011). Python raised nothing there, so an `except Exception` that turns Python's
    /// exceptions into a value lets this one through: the port fails closed instead of answering
    /// for a value it did not read.
    pub fn is_parity_domain_refusal(&self) -> bool {
        match self {
            Error::Workflow(e) => e.is_domain_refusal(),
            Error::Carried(inner, _) => inner.is_parity_domain_refusal(),
            Error::Git(_) => false,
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
        Error::Workflow(WorkflowError::from_loads_error(&e))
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
    use crate::git::{Captured, GitError, SpawnError, Timeout};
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

    fn called_process() -> Error {
        Error::Git(GitError::CalledProcess {
            returncode: 1,
            cmd: vec!["git".into(), "x".into()],
            stdout: Captured::Text(String::new()),
            stderr: Captured::Text(String::new()),
            positional_output: false,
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

    #[test]
    fn a_parity_domain_refusal_is_marked_where_each_reader_and_writer_raises_it() {
        use crate::json::JsonError;
        use crate::pyjson::{loads, loads_bytes, LoadsBytesError};
        let deep = format!("{}0{}", "[".repeat(1001), "]".repeat(1001));
        // the text reader: D-006 (an escape), D-007, D-011
        for text in [
            r#"{"x": "\ud800"}"#,
            r#"{"\ud800": 1}"#,
            "1.5",
            "NaN",
            "1e3",
            deep.as_str(),
        ] {
            let e = Error::from(loads(text).expect_err(text));
            assert!(e.is_parity_domain_refusal(), "{text}");
            assert_eq!(e.class_name(), "ValueError");
        }
        // the bytes reader: D-006 as encoded surrogate bytes, in a value and in a key
        for raw in [
            &b"{\"x\": \"\xed\xa0\x80\"}"[..],
            &b"{\"\xed\xa0\x80\": 1}"[..],
        ] {
            let Err(LoadsBytesError::Loads(e)) = loads_bytes(raw) else {
                panic!("{raw:?} is refused by the reader")
            };
            assert!(Error::from(e).is_parity_domain_refusal(), "{raw:?}");
        }
        // every reader and writer refusal of `JsonError`, D-008 included
        for refusal in [
            JsonError::LoneSurrogate("x".into()),
            JsonError::FloatRefused("1.5".into()),
            JsonError::NestingTooDeep,
            JsonError::ReadNestingTooDeep,
        ] {
            let e = Error::Workflow(WorkflowError::from_json_error(&refusal));
            assert!(e.is_parity_domain_refusal(), "{refusal}");
            assert_eq!(e.class_name(), "ValueError");
            // the type, not the text: the same text raised elsewhere is no refusal
            assert!(!Error::builtin("ValueError", refusal.to_string()).is_parity_domain_refusal());
        }
        // what Python also raises
        let digits = "1".repeat(4301);
        for text in ["{bad", digits.as_str()] {
            assert!(
                !Error::from(loads(text).expect_err(text)).is_parity_domain_refusal(),
                "{text}"
            );
        }
        for other in [
            JsonError::Syntax("Expecting value: line 1 column 1 (char 0)".into()),
            JsonError::IntegerTooLarge(4301),
            JsonError::IntegerTooLargeToWrite,
            JsonError::InvalidUtf8("x".into()),
        ] {
            assert!(
                !Error::Workflow(WorkflowError::from_json_error(&other)).is_parity_domain_refusal()
            );
        }
        let carried = Error::Carried(
            Box::new(Error::from(loads("1.5").unwrap_err())),
            Box::new(WorkflowError::builtin("Exception", "x")),
        );
        assert!(carried.is_parity_domain_refusal());
    }
}
