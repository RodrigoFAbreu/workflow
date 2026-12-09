//! Slice P8 of the protocol port: the command-line front end of `workflow_protocol.py`
//! (`python3 scripts/workflow_protocol.py [--repo-root P] [--protocol-major N] <op> ...`).
//!
//! `_Parser`, `_global_parser`, `_parser`, `envelope`, `exit_code_for`, `_operation_hint`, `run`
//! and `main`. The parse is [`crate::pyargparse`] (the protocol's raising `_Parser`: no help
//! action, `error()` raises `_ArgumentError(message)`), in Python's two passes: the global parser's
//! `parse_known_args` (only `--repo-root` and `--protocol-major`, which it also finds after the
//! operation), the major check, then the full parser's `parse_args` with the required subparsers.
//! The envelope is written by [`dumps_default_sorted`] (`json.dumps(body, sort_keys=True,
//! ensure_ascii=False)`) plus a newline.
//!
//! Wired operations: `describe` (slice P1), `verify` (P3), `resolve-artifact` (P4) and
//! `next-action` (P5a: a catalogue row not ported yet stops it with a `NotImplementedError`
//! naming the row's slice, see `protocol_rows`) and `record-external-result` (P7). The parse of
//! `reconcile` is complete; past a successful parse and the `--repo-root` check its operation is
//! not ported yet, and the answer is the `internal_error` envelope of a `NotImplementedError`
//! naming the slice that ports it (never an answer that could pass for Python's).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::clock::Clock;
use crate::errors::WorkflowError;
use crate::forge::Environ;
use crate::git::GitRunner;
use crate::ids::IdSource;
use crate::protocol_artifact::op_resolve_artifact;
use crate::protocol_constants as k;
use crate::protocol_helpers::{
    code_for_workflow_exception, is_workflow_error, native_of_error, ProtocolError, Raised,
};
use crate::protocol_lookup::op_describe;
use crate::protocol_next::{op_next_action, NextActionEnv};
use crate::protocol_record::{op_record_external_result, RecordSeams};
use crate::protocol_verify::op_verify;
use crate::pyargparse::{self, Arg, ArgValue, ArgumentParser, FormatEnv, Namespace, ParseError};
use crate::pyconst::Lit;
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::dumps::dumps_default_sorted;
use crate::pyfmt::os::{oserror, py_is_dir, py_realpath};
use crate::pyfmt::py_path_str;
use crate::temp::TempRoot;
use crate::wferr::Error;

/// `prog` of both parsers: `os.path.basename(sys.argv[0])` of the script. Never printed (the
/// parsers raise instead of printing a usage).
pub const PROG: &str = "workflow_protocol.py";

/// What the process writes and exits with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOutcome {
    /// One envelope line: `json.dumps(body, sort_keys=True, ensure_ascii=False) + "\n"`.
    pub stdout: String,
    /// Empty, except after an `internal_error` (the traceback `traceback.print_exc()` writes).
    pub stderr: String,
    /// The exit status.
    pub status: i32,
}

/// The seams the wired operations reach.
pub struct ProtocolCliSeams<'a> {
    /// git for `verify`, `resolve-artifact` and `record-external-result` (unhardened, as the
    /// Python runs it).
    pub git: &'a dyn GitRunner,
    /// The rest of `record-external-result`'s seams (its git is `git`).
    pub temp: &'a dyn TempRoot,
    pub ids: &'a dyn IdSource,
    pub clock: &'a dyn Clock,
    pub environ: &'a dyn Environ,
}

impl ProtocolCliSeams<'_> {
    fn record(&self) -> RecordSeams<'_> {
        RecordSeams {
            git: self.git,
            temp: self.temp,
            ids: self.ids,
            clock: self.clock,
            environ: self.environ,
        }
    }
}

/// `_global_parser()`: `_Parser(prog="workflow_protocol.py")` with `--repo-root` (`type=Path`)
/// and `--protocol-major` (`type=int`).
pub fn global_parser() -> ArgumentParser {
    let mut parser = ArgumentParser::new(PROG).add_help(false).raise_on_error();
    parser.add_argument(Arg::new(["--repo-root"]).path());
    parser.add_argument(Arg::new(["--protocol-major"]).int());
    parser
}

/// `_parser()`: the global parser plus `add_subparsers(dest="operation", required=True,
/// parser_class=_Parser)` and one subparser per operation, in `OPERATIONS` order.
pub fn parser() -> ArgumentParser {
    let mut parser = global_parser();
    parser.add_subparsers("operation", true);
    parser.add_parser("describe");
    parser.add_parser("verify");
    {
        let p = parser.add_parser("resolve-artifact");
        p.add_argument(Arg::new(["--work-item"]).required(true));
        p.add_argument(Arg::new(["--kind"]).required(true));
    }
    {
        let p = parser.add_parser("next-action");
        p.add_argument(Arg::new(["--work-item"]));
        p.add_argument(Arg::new(["--expect-state-identity"]));
    }
    {
        let p = parser.add_parser("reconcile");
        p.add_argument(Arg::new(["--decision"]).required(true));
        p.add_argument(Arg::new(["--work-item"]));
    }
    {
        let p = parser.add_parser("record-external-result");
        p.add_argument(Arg::new(["--work-item"]).required(true));
        p.add_argument(Arg::new(["--kind"]).required(true));
        p.add_argument(Arg::new(["--input"]).required(true));
        p.add_argument(Arg::new(["--run-ref"]));
    }
    parser
}

/// `ERROR_CODES[code]` (the `retryable` flag); `None` for a code the table lacks.
fn retryable(code: &str) -> Option<bool> {
    let Lit::Map(entries) = k::ERROR_CODES else {
        unreachable!("ERROR_CODES is a dict")
    };
    entries.iter().find_map(|(key, flag)| match (key, flag) {
        (Lit::Str(name), Lit::Bool(b)) if *name == code => Some(*b),
        _ => None,
    })
}

/// `envelope(operation, result=..., error=...)`: `ok` is `error is None`; the error carries its
/// code, message, `ERROR_CODES[code]` and `native_of(error.native)`.
pub fn envelope(operation: Option<&str>, outcome: Result<&Value, &ProtocolError>) -> Value {
    let mut protocol = Map::new();
    protocol.insert("name".into(), Value::String(k::PROTOCOL_NAME.into()));
    protocol.insert("version".into(), Value::String(k::PROTOCOL_VERSION.into()));
    let mut body = Map::new();
    body.insert("protocol".into(), Value::Object(protocol));
    body.insert(
        "workflow_release".into(),
        Value::String(k::WORKFLOW_RELEASE.into()),
    );
    body.insert(
        "operation".into(),
        operation.map_or(Value::Null, |op| Value::String(op.into())),
    );
    body.insert("ok".into(), Value::Bool(outcome.is_ok()));
    match outcome {
        Ok(result) => {
            body.insert("result".into(), result.clone());
        }
        Err(error) => {
            let mut e = Map::new();
            e.insert("code".into(), Value::String(error.code.clone()));
            e.insert("message".into(), Value::String(error.message.clone()));
            // Every code a caller raises is a key of ERROR_CODES (Python's `KeyError` otherwise).
            e.insert(
                "retryable".into(),
                Value::Bool(retryable(&error.code).expect("a code of ERROR_CODES")),
            );
            e.insert("native".into(), native_of_error(error.native.as_deref()));
            body.insert("error".into(), Value::Object(e));
        }
    }
    Value::Object(body)
}

/// `exit_code_for(code)`: 2 for `invalid_request`, 1 for `internal_error`, 3 for every other code.
pub fn exit_code_for(code: &str) -> i32 {
    let status = match code {
        "invalid_request" => k::EXIT_INVALID_REQUEST,
        "internal_error" => k::EXIT_INTERNAL,
        _ => k::EXIT_REFUSED,
    };
    i32::try_from(status).expect("the exit codes are small")
}

/// `_operation_hint(argv)`: the first argv token equal to an operation name, even an option's
/// value.
pub fn operation_hint<'a>(argv: &'a [String], parser: &ArgumentParser) -> Option<&'a str> {
    pyargparse::operation_hint(argv, parser)
}

/// `str(int)` of a parsed `--protocol-major`.
fn int_text(n: &PyInt) -> String {
    format!("{}{}", if n.neg { "-" } else { "" }, n.digits)
}

/// `n in SUPPORTED_PROTOCOL_MAJORS`, and `str(sorted(SUPPORTED_PROTOCOL_MAJORS))`.
fn supported_majors() -> Vec<i64> {
    let Lit::Seq(items) = k::SUPPORTED_PROTOCOL_MAJORS else {
        unreachable!("SUPPORTED_PROTOCOL_MAJORS is a tuple")
    };
    let mut majors: Vec<i64> = items
        .iter()
        .map(|m| match m {
            Lit::Int(n) => *n,
            _ => unreachable!("the supported majors are int"),
        })
        .collect();
    majors.sort_unstable();
    majors
}

fn is_supported_major(n: &PyInt) -> bool {
    supported_majors()
        .iter()
        .any(|m| !n.neg && n.digits == m.to_string())
}

/// What ends `run` other than a result: a `ProtocolError`, or an exception that is not one (an
/// `internal_error`, with its traceback).
enum Failure {
    Protocol(ProtocolError),
    Internal(Error),
}

impl From<ProtocolError> for Failure {
    fn from(e: ProtocolError) -> Self {
        Failure::Protocol(e)
    }
}

fn invalid(message: String) -> Failure {
    Failure::Protocol(ProtocolError::new("invalid_request", message, None))
}

fn raised(message: ParseError) -> Failure {
    match message {
        ParseError::Raised(m) => invalid(m),
        ParseError::Exit { .. } => unreachable!("the protocol's parsers raise and have no help"),
    }
}

/// An exception escaping the operation: a Workflow exception becomes
/// `ProtocolError(code_for_workflow_exception(exc), str(exc), exc)`; anything else is re-raised
/// (an `internal_error`).
fn from_operation(e: Error) -> Failure {
    if is_workflow_error(&e) {
        let code = code_for_workflow_exception(e.class_name());
        let message = e.message();
        Failure::Protocol(ProtocolError::new(code, message, Some(e)))
    } else {
        Failure::Internal(e)
    }
}

fn from_raised(e: Raised) -> Failure {
    match e {
        Raised::Protocol(p) => Failure::Protocol(p),
        Raised::Native(n) => from_operation(n),
    }
}

/// `(args.repo_root or Path.cwd()).resolve()`: `Path(arg)` (never falsy, so an empty argument is
/// `.`), then `os.path.realpath` (non-strict); a relative path, and `Path.cwd()`, need the working
/// directory, whose absence is `FileNotFoundError`.
fn resolve_repo_root(raw: Option<&str>, cwd: Option<&Path>) -> Result<PathBuf, Error> {
    let gone = || Error::Workflow(oserror(&std::io::Error::from_raw_os_error(2), None, None));
    let path = match raw {
        Some(raw) => PathBuf::from(py_path_str(raw)),
        None => cwd.ok_or_else(gone)?.to_path_buf(),
    };
    let absolute = if path.is_absolute() {
        path
    } else {
        cwd.ok_or_else(gone)?.join(path)
    };
    py_realpath(&absolute).map_err(Error::Workflow)
}

fn not_ported(function: &str, slice: &str) -> Error {
    Error::Workflow(WorkflowError::builtin(
        "NotImplementedError",
        format!("workflow_protocol.{function} is not ported (step 6, slice {slice})"),
    ))
}

/// The operation, past the parse and the `--repo-root` check.
fn dispatch(
    seams: &ProtocolCliSeams<'_>,
    stderr: &mut Vec<u8>,
    operation: &str,
    repo_root: &Path,
    args: &Namespace,
) -> Result<Value, Failure> {
    let text = |dest: &str| match args.get(dest) {
        Some(ArgValue::Str(s)) => Value::String(s.clone()),
        _ => Value::Null,
    };
    match operation {
        "describe" => Ok(op_describe()),
        "verify" => op_verify(seams.git, repo_root).map_err(from_operation),
        "resolve-artifact" => {
            op_resolve_artifact(seams.git, repo_root, &text("kind"), &text("work_item"))
                .map_err(from_raised)
        }
        "next-action" => {
            let env = NextActionEnv::new(seams.git, seams.temp);
            op_next_action(
                env,
                repo_root,
                &text("work_item"),
                &text("expect_state_identity"),
            )
            .map_err(from_raised)
        }
        "reconcile" => Err(Failure::Internal(not_ported("op_reconcile", "P6"))),
        "record-external-result" => {
            let run_ref = match args.get("run_ref") {
                Some(ArgValue::Str(s)) => Some(s.as_str()),
                _ => None,
            };
            let input = match args.get("input") {
                Some(ArgValue::Str(s)) => s.as_str(),
                _ => unreachable!("--input is required"),
            };
            op_record_external_result(
                seams.record(),
                stderr,
                repo_root,
                &text("work_item"),
                &text("kind"),
                input,
                run_ref,
            )
            .map_err(from_raised)
        }
        other => unreachable!("the parser admits no operation {other}"),
    }
}

fn run_inner(
    seams: &ProtocolCliSeams<'_>,
    argv: &[String],
    cwd: Option<&Path>,
    operation: &mut Option<String>,
    stderr: &mut Vec<u8>,
) -> Result<Value, Failure> {
    let env = FormatEnv::default();
    let (known, _rest) = global_parser()
        .parse_known_args(argv, &env)
        .map_err(raised)?;
    if let Some(ArgValue::Int(major)) = known.get("protocol_major") {
        if !is_supported_major(major) {
            let list: Vec<String> = supported_majors().iter().map(i64::to_string).collect();
            return Err(ProtocolError::new(
                "unsupported_protocol",
                format!(
                    "protocol major {} is not supported; supported: [{}]",
                    int_text(major),
                    list.join(", ")
                ),
                None,
            )
            .into());
        }
    }
    let args = parser().parse_args(argv, &env).map_err(raised)?;
    let op = match args.get("operation") {
        Some(ArgValue::Str(op)) => op.clone(),
        _ => unreachable!("the subparsers are required"),
    };
    *operation = Some(op.clone());
    let raw_root = match args.get("repo_root") {
        Some(ArgValue::Path(raw)) => Some(raw.as_str()),
        _ => None,
    };
    let repo_root = resolve_repo_root(raw_root, cwd).map_err(Failure::Internal)?;
    if !py_is_dir(&repo_root) {
        return Err(invalid(format!(
            "--repo-root {} is not a directory",
            repo_root.to_string_lossy()
        )));
    }
    dispatch(seams, stderr, &op, &repo_root, &args)
}

/// The last line of the traceback Python prints for `exc` (`traceback.print_exc()`): the class,
/// qualified by its module unless it is a builtin, and `: message` when the message is not empty.
/// The frames are not reproduced: the parity cases compare a traceback by its exception class
/// (`py-runtime-exception`, D-005).
pub fn traceback_text(e: &Error) -> String {
    let class = e.class_name();
    let module = crate::exception_table::EXCEPTION_CLASSES
        .iter()
        .chain(crate::exception_table::BUILTIN_EXCEPTION_CLASSES)
        .find(|(name, _, _)| *name == class)
        .map(|(_, _, module)| *module);
    let qualified = match module {
        Some("builtins") | None => class.to_string(),
        Some(m) => format!("{m}.{class}"),
    };
    let message = e.message();
    let last = if message.is_empty() {
        qualified
    } else {
        format!("{qualified}: {message}")
    };
    format!("Traceback (most recent call last):\n{last}\n")
}

/// `run(argv)`: the envelope, the exit status and what goes to stderr. Never fails: every outcome
/// is an envelope. `cwd` is the process's working directory, `None` when it no longer exists.
pub fn run(
    seams: &ProtocolCliSeams<'_>,
    argv: &[String],
    cwd: Option<&Path>,
) -> (Value, i32, String) {
    let full = parser();
    let mut operation: Option<String> = operation_hint(argv, &full).map(str::to_owned);
    // What an operation wrote to stderr before it returned (the manual verdict ingest's warning).
    let mut written = Vec::new();
    let outcome = run_inner(seams, argv, cwd, &mut operation, &mut written);
    let written = String::from_utf8_lossy(&written).into_owned();
    match outcome {
        Ok(result) => (
            envelope(operation.as_deref(), Ok(&result)),
            i32::try_from(k::EXIT_OK).expect("small"),
            written,
        ),
        Err(Failure::Protocol(error)) => (
            envelope(operation.as_deref(), Err(&error)),
            exit_code_for(&error.code),
            written,
        ),
        Err(Failure::Internal(exc)) => {
            let error = ProtocolError::new(
                "internal_error",
                format!("{}: {}", exc.class_name(), exc.message()),
                None,
            );
            (
                envelope(operation.as_deref(), Err(&error)),
                i32::try_from(k::EXIT_INTERNAL).expect("small"),
                written + &traceback_text(&exc),
            )
        }
    }
}

/// `main(argv)`: [`run`], then the envelope as one line on stdout.
pub fn main(seams: &ProtocolCliSeams<'_>, argv: &[String], cwd: Option<&Path>) -> CliOutcome {
    let (body, status, stderr) = run(seams, argv, cwd);
    // The envelope holds no float and its nesting is shallow (the operations' results are
    // read through the D-008 readers), so the writer cannot refuse it.
    let mut stdout = dumps_default_sorted(&body).expect("an envelope is writable");
    stdout.push('\n');
    CliOutcome {
        stdout,
        stderr,
        status,
    }
}

/// The envelope a refused argv gets: an argument that is not UTF-8 (`DIV-NONUTF8-ARGV`).
/// `invalid_request` (exit 2), `operation` the hint over the arguments that are UTF-8 (a
/// non-UTF-8 one can equal no operation name), nothing on stderr.
pub fn refuse_non_utf8(valid: &[String], raw: &std::ffi::OsStr) -> CliOutcome {
    let full = parser();
    let error = ProtocolError::new(
        "invalid_request",
        format!("argument {raw:?} is not UTF-8 (refused: DIV-NONUTF8-ARGV)"),
        None,
    );
    let body = envelope(operation_hint(valid, &full), Err(&error));
    let mut stdout = dumps_default_sorted(&body).expect("an envelope is writable");
    stdout.push('\n');
    CliOutcome {
        stdout,
        stderr: String::new(),
        status: exit_code_for("invalid_request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;
    use crate::forge::SystemEnviron;
    use crate::git::SystemGit;
    use crate::ids::SystemIds;
    use crate::temp::SystemTempRoot;

    fn argv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn call(v: &[&str]) -> (Value, i32) {
        let git = SystemGit::default();
        let seams = ProtocolCliSeams {
            git: &git,
            temp: &SystemTempRoot,
            ids: &SystemIds,
            clock: &SystemClock,
            environ: &SystemEnviron,
        };
        let cwd = std::env::temp_dir();
        let (body, status, _) = run(&seams, &argv(v), Some(&cwd));
        (body, status)
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code_for("invalid_request"), 2);
        assert_eq!(exit_code_for("internal_error"), 1);
        for code in ["unsupported_protocol", "refused", "stale_decision", "x"] {
            assert_eq!(exit_code_for(code), 3);
        }
    }

    #[test]
    fn the_envelope_shape_and_key_order() {
        let git = SystemGit::default();
        let seams = ProtocolCliSeams {
            git: &git,
            temp: &SystemTempRoot,
            ids: &SystemIds,
            clock: &SystemClock,
            environ: &SystemEnviron,
        };
        let out = main(&seams, &argv(&["bogus"]), None);
        assert_eq!(out.status, 2);
        assert!(out.stderr.is_empty());
        assert!(out.stdout.starts_with(
            "{\"error\": {\"code\": \"invalid_request\", \"message\": \"argument operation: invalid choice: 'bogus' (choose from "
        ));
        assert!(out.stdout.ends_with(&format!(
            "\"native\": null, \"retryable\": false}}, \"ok\": false, \"operation\": null, \"protocol\": {{\"name\": \"workflow-orchestration\", \"version\": \"{}\"}}, \"workflow_release\": \"{}\"}}\n",
            k::PROTOCOL_VERSION,
            k::WORKFLOW_RELEASE
        )));
    }

    #[test]
    fn the_major_check_comes_between_the_passes() {
        let (body, status) = call(&["describe", "--protocol-major", "2"]);
        assert_eq!(status, 3);
        assert_eq!(
            body["error"]["message"],
            "protocol major 2 is not supported; supported: [1]"
        );
        let (body, status) = call(&["--protocol-major", "-0", "x"]);
        assert_eq!(status, 3);
        assert_eq!(body["operation"], Value::Null);
        assert_eq!(
            body["error"]["message"],
            "protocol major 0 is not supported; supported: [1]"
        );
        let (body, status) = call(&["--protocol-major", "\u{0661}", "describe"]);
        assert_eq!((status, body["ok"].clone()), (0, Value::Bool(true)));
    }

    #[test]
    fn the_hint_is_the_first_operation_token() {
        let (body, _) = call(&["--repo-root", "verify", "--protocol-major", "x", "describe"]);
        assert_eq!(body["operation"], "verify");
        assert_eq!(
            body["error"]["message"],
            "argument --protocol-major: invalid int value: 'x'"
        );
    }

    #[test]
    fn a_missing_repo_root_is_invalid_request() {
        let (body, status) = call(&["--repo-root", "/nonexistent/x//", "describe"]);
        assert_eq!(status, 2);
        assert_eq!(
            body["error"]["message"],
            "--repo-root /nonexistent/x is not a directory"
        );
    }

    #[test]
    fn a_gone_working_directory_is_internal_error() {
        let git = SystemGit::default();
        let seams = ProtocolCliSeams {
            git: &git,
            temp: &SystemTempRoot,
            ids: &SystemIds,
            clock: &SystemClock,
            environ: &SystemEnviron,
        };
        let (body, status, stderr) = run(&seams, &argv(&["describe"]), None);
        assert_eq!(status, 1);
        assert_eq!(
            body["error"]["message"],
            "FileNotFoundError: [Errno 2] No such file or directory"
        );
        assert_eq!(body["operation"], "describe");
        assert_eq!(
            stderr,
            "Traceback (most recent call last):\nFileNotFoundError: [Errno 2] No such file or directory\n"
        );
        let (_, status, _) = run(&seams, &argv(&["--repo-root", "/", "describe"]), None);
        assert_eq!(status, 0);
    }

    #[test]
    fn the_unported_operation_fails_loudly() {
        let (body, status) = call(&["reconcile", "--decision", "d"]);
        assert_eq!(status, 1);
        assert_eq!(body["error"]["code"], "internal_error");
        assert_eq!(
            body["error"]["message"],
            "NotImplementedError: workflow_protocol.op_reconcile is not ported (step 6, slice P6)"
        );
    }

    #[test]
    fn record_external_result_is_wired() {
        // An unknown kind is refused before the input file is read.
        let (body, status) = call(&[
            "record-external-result",
            "--work-item",
            "a",
            "--kind",
            "b",
            "--input",
            "/nonexistent",
        ]);
        assert_eq!(status, 2);
        assert_eq!(body["operation"], "record-external-result");
        assert!(body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("unknown result kind 'b'; the v1 kinds are ["));
        let (body, status) = call(&[
            "record-external-result",
            "--work-item",
            "a",
            "--kind",
            "functional_evidence",
            "--input",
            "/nonexistent",
        ]);
        assert_eq!(status, 2);
        assert_eq!(
            body["error"]["message"],
            "cannot read the input file '/nonexistent': [Errno 2] No such file or directory: \
             '/nonexistent'"
        );
    }

    #[test]
    fn a_non_utf8_argument_is_refused_as_an_envelope() {
        use std::os::unix::ffi::OsStrExt;
        let raw = std::ffi::OsStr::from_bytes(b"w\xff");
        let out = refuse_non_utf8(&argv(&["resolve-artifact", "--work-item"]), raw);
        assert_eq!(out.status, 2);
        assert!(out.stdout.contains(
            "\"message\": \"argument \\\"w\\\\xFF\\\" is not UTF-8 (refused: DIV-NONUTF8-ARGV)\""
        ));
        assert!(out.stdout.contains("\"operation\": \"resolve-artifact\""));
    }
}
