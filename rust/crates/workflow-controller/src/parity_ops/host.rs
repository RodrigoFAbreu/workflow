//! The calls of `functional.run` for the rerun on the host.
//! `rust/parity/components/controller/adapters/host_wrappers.py` describes them.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::io::Write;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;

use super::contract::{dict, list};
use super::functional::{
    self, entries, field, flows, items, number, raw, shown_entries, string, strings, Answer,
    Failure,
};
use super::functional_run::{all_shown, path, shell, shown, shown_environment};
use super::{text, BadRequest};
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review::host_rerun::{host_rerun_with, Sources};
use crate::functional_review::{self as fr, ReviewError};
use crate::gitrepo::subprocess::Environment;
use crate::runtime::random_hex;
use crate::value::Value;

/// What the scripted programs and snapshots were asked for.
pub(super) type Calls = RefCell<Vec<Value>>;

/// A mistake of the case shows as an exception that Python does not have.
pub(super) fn failed(failure: Failure) -> ReviewError {
    match failure {
        Failure::Case(error) => WorkflowError::stdlib("BadCase", error.0).into(),
        Failure::Review(error) => error,
    }
}

pub(super) fn raised(value: &Value) -> Result<ReviewError, BadRequest> {
    let [class, message] = &list(value)?[..] else {
        return Err(BadRequest("an exception is [CLASS, TEXT]".to_owned()));
    };
    let message = message.clone();
    Ok(match class.as_str() {
        "KeyboardInterrupt" => ReviewError::Interrupted,
        "ControllerError" => ControllerError::new(ErrorKind::ControllerError, message).into(),
        "TimeoutExpired" => {
            let message = format!("Command '{message}' timed out after 5 seconds");
            WorkflowError::stdlib("TimeoutExpired", message).into()
        }
        "OSError" => WorkflowError::stdlib("OSError", message).into(),
        "SubprocessError" => WorkflowError::stdlib("SubprocessError", message).into(),
        "ValueError" => WorkflowError::stdlib("ValueError", message).into(),
        "RuntimeError" => WorkflowError::stdlib("RuntimeError", message).into(),
        other => return Err(BadRequest(format!("no exception {other}"))),
    })
}

/// Takes the next of a list; the last one repeats when `repeat` is set.
pub(super) fn next<'a>(
    values: &'a [Value],
    at: &Cell<usize>,
    repeat: bool,
) -> Result<&'a Value, BadRequest> {
    let index = at.replace(at.get() + 1);
    let last = values.last().filter(|_| repeat);
    let missing = || BadRequest("the script has no more answers".to_owned());
    values.get(index).or(last).ok_or_else(missing)
}

fn answer(given: &Value, command: &fr::HostCommand) -> Answer<fr::Ran> {
    if let Value::Str(script) = field(given, "do") {
        shell(script)?;
    }
    if let Some(error) = given.get("raise") {
        return Err(raised(error)?.into());
    }
    if field(given, "shell").truthy() {
        let script = command.argv.last().cloned().unwrap_or_default();
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .current_dir(command.cwd)
            .env_clear()
            .envs(command.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| BadRequest(e.to_string()))?;
        if let (Some(mut input), Some(text)) = (child.stdin.take(), command.stdin) {
            // A shell that ends first takes nothing.
            let _ = input.write_all(text.as_bytes());
        }
        let done = child
            .wait_with_output()
            .map_err(|e| BadRequest(e.to_string()))?;
        use std::os::unix::process::ExitStatusExt;
        let signal = done.status.signal().map(|signal| -signal);
        return Ok(fr::Ran {
            exit_code: done.status.code().or(signal).map(i64::from),
            timed_out: false,
            stdout: done.stdout,
            stderr: done.stderr,
        });
    }
    let output = |name: &str| given.get(name).map_or(Ok(Vec::new()), raw);
    Ok(fr::Ran {
        exit_code: match given.get("exit") {
            None => Some(0),
            Some(Value::None) => None,
            Some(status) => Some(number(status)?),
        },
        timed_out: field(given, "timed_out").truthy(),
        stdout: output("out")?,
        stderr: output("err")?,
    })
}

fn snapshot(given: &Value) -> Result<fr::Snapshot, BadRequest> {
    let known = |name: &str| functional::optional_text(field(given, name));
    let of = |name: &str| Ok::<_, BadRequest>(known(name)?.unwrap_or_default());
    let Value::Dict(files) = field(given, "files") else {
        return Err(BadRequest("a snapshot has files".to_owned()));
    };
    let file = |(name, state): &(String, Value)| {
        let state = match state {
            Value::None => None,
            state => match items(state)? {
                [size, digest] => Some(fr::FileState {
                    size: number(size)? as u64,
                    digest: functional::optional_text(digest)?,
                }),
                _ => return Err(BadRequest("a file is [SIZE, DIGEST]".to_owned())),
            },
        };
        Ok((name.clone(), state))
    };
    Ok(fr::Snapshot {
        head: of("head")?,
        status: of("status")?,
        refs: of("refs")?,
        config: known("config")?,
        feedback: known("feedback")?,
        state_identity: known("state_identity")?,
        files: files.iter().map(file).collect::<Result<_, _>>()?,
    })
}

pub(super) fn host_rerun(
    candidate: &fr::Candidate,
    given: &Value,
    calls: &Calls,
    interrupts: &Interrupts,
) -> Answer {
    let of = |name: &str| field(given, name);
    let some = |name: &str| match of(name) {
        Value::None => Ok(&[][..]),
        values => items(values),
    };
    let (runs, snapshots) = (items(of("runs"))?, items(of("snapshots"))?);
    let (clock, nonces) = (some("clock")?, some("nonces")?);
    let at: [Cell<usize>; 4] = Default::default();
    let run = |command: &fr::HostCommand| {
        let timeout = (!clock.is_empty()).then_some(command.timeout.as_secs_f64());
        calls.borrow_mut().push(dict(vec![
            ("run", all_shown(command.argv)),
            ("cwd", shown(command.cwd)),
            ("env", shown_environment(command.env)),
            ("timeout", timeout.map_or(Value::None, Value::Float)),
        ]));
        let given = next(runs, &at[0], false);
        given
            .map_err(Failure::from)
            .and_then(|given| answer(given, command))
            .map_err(failed)
    };
    let take = |root: &std::path::Path, without: &[std::path::PathBuf]| {
        calls.borrow_mut().push(dict(vec![
            ("snapshot", shown(root)),
            ("without", all_shown(without)),
        ]));
        let taken = || {
            let given = next(snapshots, &at[1], true)?;
            match given.get("raise") {
                Some(error) => Err(raised(error)?.into()),
                None => Ok(snapshot(given)?),
            }
        };
        taken().map_err(failed)
    };
    let start = std::time::Instant::now();
    let sources = Sources {
        clock: &|| match next(clock, &at[2], true).and_then(number) {
            Ok(milliseconds) => Duration::from_millis(milliseconds as u64),
            Err(_) => start.elapsed(),
        },
        nonce: &|| match next(nonces, &at[3], false).and_then(text) {
            Ok(nonce) => Ok(nonce.to_owned()),
            Err(_) => random_hex(16),
        },
    };
    let setup = match of("setup") {
        Value::None => None,
        lines => Some(list(lines)?),
    };
    let plan = fr::HostRerun {
        setup: setup.as_deref(),
        runtime_root: &path(of("runtime_root"))?,
        job_id: text(of("job_id"))?,
        timeout_seconds: number(of("timeout_seconds"))? as u64,
        run: &run,
        snapshot: &take,
        ownership: ("OWNER", "tag"),
    };
    let (flows, entries) = (flows(of("flows"))?, entries(of("entries"))?);
    let (found, report) = host_rerun_with(candidate, &flows, &entries, &plan, sources, interrupts)?;
    Ok(dict(vec![
        ("entries", shown_entries(&found)),
        ("report", report.as_value()),
    ]))
}

pub(super) fn call(name: &str, args: &[Value], calls: &Calls) -> Answer {
    let any = |index: usize| args.get(index).unwrap_or(&Value::None);
    let arg = |index: usize| text(any(index));
    Ok(match name {
        "host_calls" => Value::List(calls.take()),
        "host_launcher" => {
            fr::host_launcher()?.map_or(Value::None, |launcher| all_shown(&launcher))
        }
        "host_script" => string(fr::host_script(&list(any(0))?, arg(1)?)),
        "host_rerun_env" => {
            let search: OsString = path(any(1))?.into();
            let env: Environment = fr::host_rerun_env(&path(any(0))?, &search, (arg(2)?, arg(3)?));
            shown_environment(&env)
        }
        "host_constants" => dict(vec![
            ("HOST_RERUN", string(fr::HOST_RERUN)),
            ("HOST_SUMMARY_PREFIX", string(fr::HOST_SUMMARY_PREFIX)),
            ("UNSHARE_FLAGS", strings(&fr::UNSHARE_FLAGS)),
        ]),
        _ => return Err(BadRequest(format!("no function {name}")).into()),
    })
}
