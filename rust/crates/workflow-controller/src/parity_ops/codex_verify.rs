//! The calls of `codex_build.run` for `codex_verify`.
//! `rust/parity/components/controller/adapters/codex_build_wrappers.py` describes them.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupts;

use super::codex_sandbox::{shown_command, with_stand_ins};
use super::contract::{dict, list};
use super::functional::{answered, field, number, raw, string, strings, Answer, Failure};
use super::functional_run::{path, shell, shown, shown_environment, tmp_roots};
use super::host::raised;
use super::review::optional_path;
use super::{text, BadRequest};
use crate::codex_verify::{self as cv, Entry, ProbeResult, Snapshot, VerifyError};
use crate::functional_review::ReviewError;
use crate::gitrepo::subprocess::environ;
use crate::review::{self, run_bounded, Bounds, RunResult};
use crate::value::Value;
use crate::worker::OWNERSHIP_VAR;

fn constants() -> Value {
    let seconds = |limit: Duration| Value::int(limit.as_secs() as i64);
    dict(vec![
        ("PROBES", strings(&cv::PROBES)),
        ("SANDBOX_TIMEOUT", seconds(cv::SANDBOX_TIMEOUT)),
        ("EXEC_TIMEOUT", seconds(cv::EXEC_TIMEOUT)),
        ("VERSION_TIMEOUT", seconds(cv::VERSION_TIMEOUT)),
        ("CANARY_ENV", string(cv::CANARY_ENV)),
        ("CANARY_VALUE", string(cv::CANARY_VALUE)),
        ("SOCKET_NAME", string(cv::SOCKET_NAME)),
    ])
}

fn shown_snapshot(snapshot: &Snapshot) -> Value {
    let entries = snapshot.iter().map(|(name, entry)| {
        let (kind, detail) = match entry {
            Entry::Folder => ("D", string("")),
            Entry::File(digest) => ("F", string(digest)),
            Entry::Link(target) => ("L", shown(target)),
            Entry::Special => ("S", string("")),
        };
        Value::List(vec![shown(name), string(kind), detail])
    });
    Value::List(entries.collect())
}

/// What stands before the first character that is not `is_part`, after `start`.
fn after<'a>(text: &'a str, start: &str, is_part: fn(char) -> bool) -> Result<&'a str, BadRequest> {
    let missing = || BadRequest(format!("no {start} in the command"));
    let (_, rest) = text.split_once(start).ok_or_else(missing)?;
    let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
    Ok(&rest[..end])
}

fn connect(kind: &str, command: &str) -> Result<(), BadRequest> {
    let failed = |error: std::io::Error| BadRequest(format!("no {kind} listener: {error}"));
    if kind == "unix" {
        let name = after(command, "/wcf-", |c| c.is_ascii_alphanumeric() || c == '_')?;
        let (before, _) = command.split_once("/wcf-").unwrap_or_default();
        let root = before.rsplit(['\'', '"', ' ']).next().unwrap_or_default();
        let socket = format!("{root}/wcf-{name}/{}", cv::SOCKET_NAME);
        return UnixStream::connect(socket).map(drop).map_err(failed);
    }
    let port: u16 = super::build::port_in(command)
        .parse()
        .map_err(|_| BadRequest("no port".to_owned()))?;
    let address = ("127.0.0.1", port);
    TcpStream::connect(address).map(drop).map_err(failed)
}

/// What a scripted run does and gives.
fn answer(given: &Value, command: &[OsString], bounds: &Bounds) -> Answer<RunResult> {
    let last = command.last().map(|item| item.to_string_lossy());
    let last = last.unwrap_or_default();
    if let Value::Str(script) = field(given, "do") {
        let tmp = bounds.env.get(OsStr::new("TMPDIR"));
        let base = tmp.and_then(|tmp| Path::new(tmp).ancestors().nth(2));
        let mut script = script.replace("@BASE@", &path_text(base.unwrap_or(Path::new(""))));
        if script.contains("@MARKER@") {
            let marker = after(&last, "/tmp/verify-", |c| c.is_ascii_hexdigit())?;
            script = script.replace("@MARKER@", &format!("verify-{marker}"));
        }
        shell(&script)?;
    }
    if let Some(kinds) = given.get("connect") {
        for kind in list(kinds)? {
            connect(&kind, &last)?;
        }
    }
    if let Some(error) = given.get("raise") {
        return Err(raised(error)?.into());
    }
    if field(given, "start").truthy() {
        let mut env = bounds.env.clone();
        env.remove(OsStr::new(OWNERSHIP_VAR));
        let bounds = Bounds {
            env: &env,
            ..*bounds
        };
        let done = run_bounded(command, &bounds, None, &Interrupts::never());
        return done.map_err(|error| ReviewError::from(error).into());
    }
    let output = |name: &str| given.get(name).map_or(Ok(Vec::new()), raw);
    Ok(RunResult {
        exit_code: match given.get("exit") {
            Some(Value::None) => None,
            Some(code) => Some(number(code)? as i32),
            None => Some(0),
        },
        timed_out: field(given, "timed_out").truthy(),
        stdout: output("out")?,
        stderr: output("err")?,
        pid: 1,
        pgid: 1,
    })
}

fn shown_run(given: &Value, command: &[OsString], bounds: &Bounds) -> Value {
    let is_whole = field(given, "whole").truthy();
    let end = if is_whole { command.len() } else { 2 };
    let tag = bounds.env.get(OsStr::new(OWNERSHIP_VAR));
    let mut run = vec![
        ("command", shown_command(&command[..end])),
        ("cwd", shown(bounds.cwd)),
        ("timeout", Value::int(bounds.timeout.as_secs() as i64)),
        ("stdin", bounds.stdin_text.map_or(Value::None, string)),
        ("tag", tag.map_or(Value::None, shown)),
    ];
    if is_whole {
        run.push(("env", shown_environment(bounds.env)));
    }
    dict(run)
}

/// Where a verification says what it saw and what it ran.
pub(super) type Seen<'a> = (&'a dyn Fn(&str), &'a RefCell<Vec<Value>>);

/// `verify_build` with the scripted runs of `given`, which are listed in `runs`.
pub(super) fn verified(
    binary: &Path,
    (runtime_root, operator_home): (&Path, &Path),
    given: &Value,
    (report, runs): Seen,
    interrupts: &Interrupts,
) -> Answer<Result<cv::Verification, VerifyError>> {
    let of = |name: &str| field(given, name);
    let run = |command: &[OsString], bounds: &Bounds| -> review::Result<RunResult> {
        let kind = command.get(1).map(|kind| kind.to_string_lossy());
        let kind = kind.unwrap_or_default();
        let given = field(of("runs"), kind.trim_start_matches('-'));
        runs.borrow_mut().push(shown_run(given, command, bounds));
        answer(given, command, bounds).map_err(|failure| match failure {
            Failure::Case(error) => {
                workflow_core::errors::WorkflowError::stdlib("BadCase", error.0).into()
            }
            Failure::Review(ReviewError::Raised(raised)) => raised.into(),
            Failure::Review(_) => review::ReviewError::Interrupted,
        })
    };
    let bwrap = optional_path(of("bwrap"))?.map(PathBuf::into_os_string);
    let which = |name: &str| Ok(bwrap.clone().filter(|_| name == "bwrap"));
    let probes = match of("probes") {
        Value::None => None,
        names => Some(list(names)?),
    };
    let probes = probes.as_ref();
    let probes: Option<Vec<&str>> = probes.map(|names| names.iter().map(String::as_str).collect());
    let system = list(of("system_dirs"))?;
    let system: Vec<&str> = system.iter().map(String::as_str).collect();
    let mut done = None;
    with_stand_ins(given, |stand_ins| {
        let plan = cv::Verify {
            runtime_root,
            operator_home,
            tmp_roots: &tmp_roots(of("tmp_roots"))?,
            probes: probes.as_deref(),
            which: &which,
            run: &run,
            report,
            stand_ins,
            environment: &environ(),
            real_home: None,
            exec_timeout: match of("exec_timeout") {
                Value::None => cv::EXEC_TIMEOUT,
                seconds => Duration::from_secs(number(seconds)? as u64),
            },
            system_dirs: &system,
            system_dir: &path(of("system_dir"))?,
        };
        done = Some(cv::verify_build(binary, &plan, interrupts));
        Ok(Value::None)
    })?;
    done.ok_or_else(|| BadRequest("no verification".to_owned()).into())
}

fn verify_build(given: &Value, interrupts: &Interrupts) -> Answer {
    let of = |name: &str| path(field(given, name));
    let (runs, reports) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let report = |message: &str| reports.borrow_mut().push(string(message));
    let verify = || -> Answer {
        let places = (&*of("root")?, &*of("operator")?);
        let seen: Seen = (&report, &runs);
        let done = match verified(&of("binary")?, places, given, seen, interrupts)? {
            Ok(done) => done,
            Err(VerifyError::NotVerified(refusal)) => return Ok(not_verified(refusal)),
            Err(VerifyError::Other(error)) => return Err(error.into()),
        };
        let lines: Vec<String> = done.probes.iter().map(ProbeResult::line).collect();
        Ok(dict(vec![
            ("path", shown(&done.path)),
            ("digest", string(&done.digest)),
            ("version", string(&done.version)),
            ("results", Value::Dict(done.probe_results())),
            ("lines", strings(&lines)),
        ]))
    };
    Ok(dict(vec![
        ("outcome", dict(vec![answered(verify())?])),
        ("reports", Value::List(reports.take())),
        ("runs", Value::List(runs.take())),
    ]))
}

fn not_verified(refusal: cv::BuildNotVerified) -> Value {
    let class = match refusal.is_model_unreachable() {
        true => "ModelUnreachable",
        false => "BuildNotVerified",
    };
    let shown = dict(vec![
        ("class", string(class)),
        ("code", string(cv::BuildNotVerified::CODE)),
        ("probe", string(refusal.probe)),
        ("inconclusive", Value::Bool(refusal.inconclusive)),
        ("message", string(refusal.message)),
    ]);
    dict(vec![("not_verified", shown)])
}

/// `None`: `name` is no call of this file.
pub(super) fn call(name: &str, args: &[Value], interrupts: &Interrupts) -> Answer<Option<Value>> {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    Ok(Some(match name {
        "verify_constants" => constants(),
        "snapshot" => shown_snapshot(&cv::snapshot(&path(any(0))?)?),
        "snapshot_differences" => {
            let of = |index: usize| Ok::<_, Failure>(cv::snapshot(&path(any(index))?)?);
            strings(&cv::differences(&of(0)?, &of(1)?, text(any(2))?))
        }
        "verify_build" => verify_build(any(0), interrupts)?,
        _ => return Ok(None),
    }))
}
