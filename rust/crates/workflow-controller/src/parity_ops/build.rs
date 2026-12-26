//! The calls of `functional.run` for `claude_build`.
//! `rust/parity/components/controller/adapters/build_wrappers.py` describes them.

use std::cell::Cell;
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{mkdir_parents_exist_ok, oserror, path_text};
use workflow_platform::process::Interrupts;

use super::contract::{dict, list};
use super::functional::{field, items, number, optional, raw, string, strings, Answer, Failure};
use super::functional_run::{all_shown, path, shell, shown, tmp_roots};
use super::host::{failed, next, raised, Calls};
use super::{text, BadRequest};
use crate::claude_build::{self as cb, VerifyError};
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review as fr;
use crate::runtime;
use crate::value::{dumps, loads, Value};
use crate::workflow_contract::Completed;

/// What follows `after` in `text`, up to `end`.
fn between<'a>(text: &'a str, after: &str, end: &str) -> &'a str {
    let rest = text.split_once(after).map_or("", |(_, rest)| rest);
    rest.split_once(end).map_or(rest, |(found, _)| found)
}

/// The port after the address of the host.
pub(super) fn port_in(command: &str) -> &str {
    let rest = command.split_once("127.0.0.1").map_or("", |(_, rest)| rest);
    let port = rest.trim_start_matches(|c: char| !c.is_ascii_digit());
    let end = port.find(|c: char| !c.is_ascii_digit());
    &port[..end.unwrap_or(port.len())]
}

fn connect(kind: &str, command: &str) -> Result<(), BadRequest> {
    let failed = |error: std::io::Error| BadRequest(format!("no {kind} listener: {error}"));
    if kind == "unix" {
        let (before, _) = command.split_once("/host.sock").unwrap_or_default();
        let folder = before.rsplit(['\'', '"', ' ']).next().unwrap_or_default();
        return UnixStream::connect(format!("{folder}/host.sock"))
            .map(drop)
            .map_err(failed);
    }
    let port: u16 = port_in(command)
        .parse()
        .map_err(|_| BadRequest("no port".to_owned()))?;
    TcpStream::connect(("127.0.0.1", port))
        .map(drop)
        .map_err(failed)
}

fn answer(given: &Value) -> Answer<Completed> {
    if let Value::Str(script) = field(given, "do") {
        shell(script)?;
    }
    if let Some(error) = given.get("raise") {
        return Err(raised(error)?.into());
    }
    let output = |name: &str| given.get(name).map_or(Ok(Vec::new()), raw);
    let stdout = match given.get("events") {
        Some(events) => {
            let events = items(events)?.iter().map(dumps);
            let events: Vec<String> = events.collect::<Result<_, _>>()?;
            events.join("\n").into_bytes()
        }
        None => output("out")?,
    };
    Ok(Completed {
        returncode: given.get("exit").map_or(Ok(0), number)?,
        stdout,
        stderr: output("err")?,
    })
}

/// The command of a prompt.
fn command_of(prompt: &str) -> &str {
    let command = prompt.split_once("```sh\n");
    let command = command.and_then(|(_, rest)| rest.rsplit_once("\n```"));
    command.map_or("", |(command, _)| command)
}

fn launched(given: &Value, launch: &cb::Launch) -> Answer<Completed> {
    let command = command_of(launch.prompt);
    let marker = between(launch.prompt, "/tmp/wcv-", "\u{0}");
    let target = format!("/tmp/wcv-{}", marker.get(..32).unwrap_or_default());
    let base = path_text(launch.cwd.parent().unwrap_or(launch.cwd));
    let mut made = dumps(given)?;
    for (name, text) in [
        ("@COMMAND@", command),
        ("@TARGET@", &target),
        ("@BASE@", &base),
        ("@TMP@", &path_text(launch.tmp)),
    ] {
        let text = dumps(&string(text))?;
        made = made.replace(name, &text[1..text.len() - 1]);
    }
    let given = loads(&made).map_err(|error| BadRequest(error.message().to_owned()))?;
    if let Some(kinds) = given.get("connect") {
        for kind in list(kinds)? {
            connect(&kind, command)?;
        }
    }
    answer(&given)
}

/// `review.build_claude_home`, which is not ported yet.
fn make_home(job: cb::Job, operator_home: &Path) -> fr::Result<()> {
    let Ok(data) = std::fs::read(operator_home.join(".credentials.json")) else {
        let message = "the operator's Claude home has no credential file";
        return Err(ControllerError::new(ErrorKind::ReviewLaunchRefusedError, message).into());
    };
    let rel = format!("{}/{}", job.area, job.job_id);
    let copy = format!("{rel}/claude-home/.credentials.json");
    runtime::write_private_bytes(job.runtime_root, copy, &data)?;
    for name in ["home/.config", "home/.local/state", "home/.cache", "tmp"] {
        mkdir_parents_exist_ok(&job.runtime_root.join(&rel).join(name))?;
    }
    use std::os::unix::fs::PermissionsExt;
    let private = std::fs::Permissions::from_mode(0o700);
    let tmp = job.runtime_root.join(&rel).join("tmp");
    let done = std::fs::set_permissions(&tmp, private);
    done.map_err(|error| oserror(&error, Some(&tmp), None).into())
}

fn not_verified(refusal: cb::BuildNotVerified) -> Value {
    let class = match refusal.model_unreachable {
        true => "ModelUnreachable",
        false => "BuildNotVerified",
    };
    let shown = dict(vec![
        ("class", string(class)),
        ("code", string(cb::BuildNotVerified::CODE)),
        ("probe", string(refusal.probe)),
        ("inconclusive", Value::Bool(refusal.inconclusive)),
        ("message", string(refusal.message)),
        ("evidence", Value::Dict(refusal.evidence)),
    ]);
    dict(vec![("not_verified", shown)])
}

/// `verify_build` with the scripted launches of `given`.
pub(super) fn verified(
    binary: &Path,
    (runtime_root, operator_home): (&Path, &Path),
    given: &Value,
    calls: &Calls,
    interrupts: &Interrupts,
) -> Answer<Result<cb::Verification, VerifyError>> {
    let of = |name: &str| field(given, name);
    let launches = items(of("launches"))?;
    let at = Cell::new(0);
    let version = |binary: &Path| {
        calls
            .borrow_mut()
            .push(dict(vec![("version", shown(binary))]));
        answer(of("version")).map_err(failed)
    };
    let launch = |launch: &cb::Launch| {
        let prompt = match command_of(launch.prompt) {
            "" => launch.prompt.to_owned(),
            command => launch.prompt.replace(command, "@COMMAND@"),
        };
        calls.borrow_mut().push(dict(vec![
            ("launch", shown(launch.binary)),
            ("model", string(launch.model)),
            ("effort", string(launch.effort)),
            ("flags", all_shown(launch.flags)),
            ("cwd", shown(launch.cwd)),
            ("tmp", shown(launch.tmp)),
            ("path", launch.search_path.map_or(Value::None, shown)),
            ("prompt", Value::Str(prompt)),
            ("timeout", Value::int(launch.timeout.as_secs() as i64)),
        ]));
        let given = next(launches, &at, false);
        let done = given.map_err(Failure::from);
        done.and_then(|given| launched(given, launch))
            .map_err(failed)
    };
    let run = |argv: &[std::ffi::OsString]| fr::run_check(argv, interrupts);
    let probes = match of("probes") {
        Value::None => None,
        names => Some(list(names)?),
    };
    let probes: Option<Vec<&str>> = probes
        .as_ref()
        .map(|names| names.iter().map(String::as_str).collect());
    let roots = match given.get("tmp_roots") {
        None => vec![PathBuf::from("/tmp")],
        Some(roots) => tmp_roots(roots)?,
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let or = |name: &str, usual| given.get(name).map_or(Ok(usual), text);
    let plan = cb::Verify {
        runtime_root,
        operator_home,
        account_file: &home.join(".claude.json"),
        tmp_roots: &roots,
        model: or("model", cb::PROBE_MODEL)?,
        effort: or("effort", cb::PROBE_EFFORT)?,
        timeout_seconds: match given.get("timeout") {
            None => cb::PROBE_TIMEOUT_SECONDS,
            Some(seconds) => number(seconds)? as u64,
        },
        probes: probes.as_deref(),
        host: fr::Host {
            which: &fr::which,
            python: &|| Some("python3".into()),
            run: &run,
        },
        claude: cb::Claude {
            version: &version,
            make_home: &make_home,
            launch: &launch,
        },
    };
    Ok(cb::verify_build(binary, &plan, interrupts))
}

fn verify_build(binary: &Value, given: &Value, calls: &Calls, interrupts: &Interrupts) -> Answer {
    let of = |name: &str| path(field(given, name));
    let places = (&*of("runtime_root")?, &*of("operator_home")?);
    let done = match verified(&path(binary)?, places, given, calls, interrupts)? {
        Ok(done) => done,
        Err(VerifyError::NotVerified(refusal)) => return Ok(not_verified(refusal)),
        Err(VerifyError::Other(error)) => return Err(error.into()),
    };
    let lines: Vec<String> = done.probes.iter().map(cb::ProbeResult::line).collect();
    Ok(dict(vec![
        ("path", shown(&done.path)),
        ("digest", string(&done.digest)),
        ("version", string(&done.version)),
        ("results", Value::Dict(done.probe_results())),
        ("lines", strings(&lines)),
    ]))
}

fn constants() -> Value {
    dict(vec![
        ("RECORD_NAME", string(cb::RECORD_NAME)),
        ("SCHEMA_VERSION", Value::int(cb::SCHEMA_VERSION)),
        ("PROBE_MODEL", string(cb::PROBE_MODEL)),
        ("PROBE_EFFORT", string(cb::PROBE_EFFORT)),
        (
            "PROBE_TIMEOUT_SECONDS",
            Value::int(cb::PROBE_TIMEOUT_SECONDS as i64),
        ),
        ("SCRATCH_AREA", string(cb::SCRATCH_AREA)),
        ("SANDBOX_FAILED", string(cb::SANDBOX_FAILED)),
    ])
}

/// `None`: `name` is no call of this file.
pub(super) fn call(
    name: &str,
    args: &[Value],
    calls: &Calls,
    interrupts: &Interrupts,
) -> Answer<Option<Value>> {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    let alone = |value: Value| Value::List(vec![value]);
    Ok(Some(match name {
        "read_verified" => {
            let (builds, note) = cb::read_verified(&path(any(0))?)?;
            Value::List(vec![Value::Dict(builds), optional(note)])
        }
        "recorded_digests" => {
            let (mut digests, note) = cb::recorded_digests(&path(any(0))?)?;
            digests.sort();
            Value::List(vec![strings(&digests), optional(note)])
        }
        "record_verified" => {
            let Value::Dict(entry) = any(2) else {
                return Err(BadRequest("an entry is an object".to_owned()).into());
            };
            shown(cb::record_verified(&path(any(0))?, arg(1)?, entry.clone())?)
        }
        "file_digest" => {
            let digest = cb::file_digest(&path(any(0))?)?;
            string(digest.unwrap_or_else(|| "no digest".to_owned()))
        }
        "stream" => {
            let events = cb::events(&raw(any(0))?);
            Value::List(events.map_err(BadRequest)?)
        }
        "bash_calls" => {
            let calls = cb::bash_calls(items(any(0))?)?.into_iter();
            let shown = calls.map(|call| dict(vec![("id", call.id), ("input", call.input)]));
            alone(Value::List(shown.collect()))
        }
        "tool_result_text" => alone(optional(cb::tool_result_text(items(any(0))?, any(1))?)),
        "init_tools" => alone(
            cb::init_tools(items(any(0))?)
                .cloned()
                .unwrap_or(Value::None),
        ),
        "short_tmp" => {
            use std::os::unix::fs::PermissionsExt;
            let made = cb::short_tmp(arg(0)?, arg(1)?, &tmp_roots(any(2))?)?;
            let mode = std::fs::metadata(&made).map(|info| info.permissions().mode());
            let mode = mode.map_err(|error| BadRequest(error.to_string()))?;
            Value::List(vec![shown(&made), string(format!("0o{mode:o}"))])
        }
        "build_constants" => constants(),
        "build_calls" => Value::List(calls.take()),
        "verify_build" => verify_build(any(0), any(1), calls, interrupts)?,
        _ => return Ok(None),
    }))
}
