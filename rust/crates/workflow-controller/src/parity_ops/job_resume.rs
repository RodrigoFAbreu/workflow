//! The operation of `resume` and `resume --abandon`: `jobresume.run`. Its argument is an object with the
//! Controller's facts and with `calls`, which are made one after the other in this process.
//! `rust/parity/components/controller/adapters/job_resume_wrappers.py` is the Python side.

use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

use workflow_core::clock::Clock;

use super::contract::{dict, interrupts, list};
use super::functional_run::shell;
use super::job_notify::{notifier, Server};
use super::job_record::{raised, string, Given, Stepping};
use super::{Args, BadRequest, Op, Outcome};
use crate::errors::{ControllerError, ErrorKind};
use crate::job::{self, JobError, Processes, Resuming, Supervising};
use crate::notify;
use crate::pynum::Num;
use crate::runtime;
use crate::value::Value;

pub(super) const OPS: &[(&str, Op)] = &[("jobresume.run", run)];

/// The status of a side that ended at the reading of the clock that `stop_at` names.
const STOPPED: i32 = 97;

/// The first reading of the clock.
fn now() -> f64 {
    1_767_323_045.0
}

/// A clock at one of whose readings the Controller is lost.
struct Stopping {
    clock: Stepping,
    readings: Cell<i64>,
    stop_at: Option<i64>,
}

impl Clock for Stopping {
    fn now_unix_seconds(&self) -> i64 {
        self.readings.set(self.readings.get() + 1);
        if Some(self.readings.get()) == self.stop_at {
            std::process::exit(STOPPED);
        }
        self.clock.now_unix_seconds()
    }
}

/// A text, or one with the bytes of `hex` after it.
pub(super) fn os_text(value: &Value) -> Result<OsString, BadRequest> {
    if let Value::Str(text) = value {
        return Ok(text.into());
    }
    let given = Given(value);
    let mut bytes = given.text("text")?.as_bytes().to_vec();
    let hex = given.text("hex")?;
    for at in (0..hex.len()).step_by(2) {
        let byte = hex.get(at..at + 2);
        let byte = byte.and_then(|byte| u8::from_str_radix(byte, 16).ok());
        bytes.push(byte.ok_or_else(|| BadRequest("no bytes in hex".to_owned()))?);
    }
    Ok(OsString::from_vec(bytes))
}

fn run(args: &Args) -> Result<Outcome, BadRequest> {
    runtime::fix_token("0123456789abcdef");
    let given = &Given(args.required(0, "given")?);
    let interrupts = &interrupts(args)?;
    let root = PathBuf::from(os_text(given.value("root"))?);
    let runtime_root = PathBuf::from(os_text(given.value("runtime_root"))?);
    let drift = given.maybe("drift")?.map(|message| {
        let kind = ErrorKind::DriftedInstallationError;
        ControllerError::new(kind, message)
    });
    let server = match given.is("notifier") {
        true => {
            let server = Arc::new(Server::default());
            notify::install(notifier(given, &server)?);
            Some(server)
        }
        false => None,
    };
    let resuming = Resuming {
        on: Supervising {
            runtime_root: &runtime_root,
            root: &root,
            generation: given.field("generation"),
            processes: &Processes::system(),
            drain_detach_seconds: given
                .field("drain_detach_seconds")
                .and_then(Num::from_value),
            clock: &Stopping {
                clock: Stepping::new()?,
                readings: Cell::new(0),
                stop_at: given.number("stop_at")?,
            },
            now,
            interrupts,
        },
        drift: drift.as_ref(),
    };
    let mut answers = Vec::new();
    for call in given.items("calls")? {
        let Value::List(call) = call else {
            return Err(BadRequest("a call is no list".to_owned()));
        };
        let (name, more) = call.split_at(1);
        let answer = match (list(&Value::List(name.to_vec()))?.concat().as_str(), more) {
            ("resume", _) => answer(resuming.resume().map(Value::List)),
            ("abandon", [id, more @ ..]) => {
                let id: &OsStr = &os_text(id)?;
                let acknowledge = more.first() == Some(&Value::Bool(true));
                answer(resuming.abandon(id, acknowledge))
            }
            ("sh", [Value::Str(script)]) => {
                let done = shell(script);
                done.map_err(|_| BadRequest(format!("{script}: failed")))?
            }
            _ => return Err(BadRequest(format!("no call {call:?}"))),
        };
        let mut shown = vec![("answer", answer)];
        if let Some(server) = &server {
            server.open(true);
            notify::flush(None, false, interrupts);
            server.open(false);
            shown.push(("notified", Value::List(server.take())));
        }
        answers.push(dict(shown));
    }
    Ok(Outcome::Value(Value::List(answers)))
}

fn answer(result: job::Result<Value>) -> Value {
    match result {
        Ok(value) => dict(vec![("ok", value)]),
        Err(JobError::Refused(error)) => {
            let facts = vec![
                ("class", string(error.kind.class_name())),
                ("message", string(error.message)),
                ("evidence", Value::Dict(error.evidence)),
            ];
            dict(vec![("refused", dict(facts))])
        }
        Err(error) => raised(&error),
    }
}
