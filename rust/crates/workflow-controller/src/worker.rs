//! Port of `controller/worker.py`:
//! - the pure parts of a launch (here), and the launch itself ([`launch`]);
//! - the supervision of a running worker ([`supervision`]), and how another Controller goes on
//!   with it ([`reattach`]);
//! - the worker's process identity ([`identity`]) and whether a recorded worker still runs
//!   ([`liveness`]);
//! - which processes belong to a job ([`ownership`]), how they are ended ([`kill`]), and how the
//!   orphans among them are reaped ([`reaping`]);
//! - the anchor's start and end, the task on the worker's stdin and the private supervisor lock
//!   ([`spawn`]).

#[cfg(test)]
mod fake_proc;
mod identity;
mod kill;
mod launch;
mod liveness;
mod ownership;
mod reaping;
mod reattach;
mod spawn;
mod supervision;

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::read_bytes;

use workflow_core::pyfmt::{is_word, py_repr_str, py_split_ws};

pub use crate::anchor::{daemon_pattern, OWNERSHIP_VAR, RECOGNISED_DAEMONS};
pub use crate::worker_stream::{AMBIGUOUS, FAILURE, INTERRUPTED, SUCCESS};
pub use identity::*;
pub use kill::*;
pub use launch::*;
pub use liveness::*;
pub use ownership::*;
pub use reaping::*;
pub use reattach::*;
pub use spawn::*;
pub use supervision::*;

use crate::errors::{ControllerError, ErrorKind};
use crate::value::{dumps, Value};
use crate::worker_stream::WorkerStream;

/// The Workflow commands that need a live person. This list is a copy on purpose: it does not
/// depend on the one that [`crate::decision`] derives from the installed commands.
pub const USER_ONLY_COMMANDS: [&str; 4] = [
    "approve-review",
    "accept-milestone",
    "recover-implementation-provenance",
    "request-plan-amendment",
];

/// The system note of every worker, passed with `--append-system-prompt`.
pub const WORKER_LIFECYCLE_NOTE: &str = "Workflow Controller worker lifecycle: the Controller \
    keeps this session open while you own background work and delivers every background-task, \
    Monitor and subagent notification to you as a new turn. Do not schedule fallback wakeups \
    (ScheduleWakeup) in case a notification never arrives, and cancel any wakeup you no longer \
    need (ScheduleWakeup with stop: true) before ending your final turn. In a background command \
    use `command rm -f` and `command cp -f`, never plain `rm` or `cp`: the operator's shell may \
    alias them to `rm -i` / `cp -i`, which wait for an answer nobody gives.";

/// How long a quiescent stream must stay without new bytes before the session is ended.
pub const QUIESCENCE_CONFIRM_SECONDS: f64 = 0.1;
/// The same while the notification turn of an ended background task may already be queued.
pub const NOTIFICATION_CONFIRM_SECONDS: f64 = 1.0;

/// The pieces of `task` that a command name can hide in (`_task_tokens`). Whatever is not a
/// letter, a digit, `_`, `-`, `.` or `/` separates them. A piece loses the `/`, `-` and `_` before
/// it and the `/`, `.`, `-` and `_` after it; a leading `.` stays, so `./name` is a path.
pub fn task_tokens(task: &str) -> Vec<&str> {
    py_split_ws(task)
        .into_iter()
        .flat_map(|chunk| chunk.split(|c| !(is_word(c) || matches!(c, '.' | '/' | '-'))))
        .map(|piece| {
            piece
                .trim_start_matches(['/', '-', '_'])
                .trim_end_matches(['/', '.', '-', '_'])
        })
        .filter(|piece| !piece.is_empty())
        .collect()
}

/// Refuse a task that names a [`USER_ONLY_COMMANDS`] entry as a whole token.
pub fn assert_not_user_only(task: &str) -> Result<(), ControllerError> {
    let named = |token: &&str| USER_ONLY_COMMANDS.contains(token);
    let Some(token) = task_tokens(task).into_iter().find(named) else {
        return Ok(());
    };
    let text = |s: &str| Value::Str(s.to_owned());
    Err(ControllerError::new(
        ErrorKind::UserOnlyCommandError,
        format!(
            "refusing to launch a worker with a task naming the user-only command {} -- {token} \
             requires a live human confirmation turn no fresh worker can supply",
            py_repr_str(token)
        ),
    )
    .with_evidence(vec![
        ("task".to_owned(), text(task)),
        ("matched_token".to_owned(), text(token)),
    ]))
}

/// The fields of the last `result` event that the Controller uses, in its order. The first two are
/// required for the result to be decidable.
pub const RESULT_FIELDS: [&str; 10] = [
    "session_id",
    "is_error",
    "subtype",
    "terminal_reason",
    "stop_reason",
    "result",
    "num_turns",
    "permission_denials",
    "total_cost_usd",
    "duration_ms",
];

/// Each of [`RESULT_FIELDS`] as the event has it, `None` where it has none (`_extract_fields`).
pub fn extract_fields(parsed: Option<&Value>) -> Vec<(&'static str, Value)> {
    let field = |name| parsed.and_then(|event| event.get(name)).cloned();
    RESULT_FIELDS
        .map(|name| (name, field(name).unwrap_or(Value::None)))
        .to_vec()
}

/// The classified outcome of one worker run.
#[derive(Clone, Debug)]
pub struct WorkerResult {
    /// [`SUCCESS`], [`FAILURE`], [`AMBIGUOUS`] or [`INTERRUPTED`].
    pub outcome: &'static str,
    /// The exit status, negative after a signal; `None` when it is not known.
    pub returncode: Option<i32>,
    /// What [`extract_fields`] found, as the worker wrote it.
    pub fields: Vec<(&'static str, Value)>,
    /// What the worker wrote, with U+FFFD for what is not UTF-8.
    pub stdout: String,
    pub stderr: String,
    /// The last `result` event.
    pub raw_json: Option<Value>,
    /// Why the outcome is what it is ([`crate::worker_stream::classify`]).
    pub stream_diagnosis: Option<Value>,
    /// `{"count", "sample"}` of the processes that were ever recorded as owned.
    pub owned_processes_seen: Option<Value>,
}

impl WorkerResult {
    /// One of [`RESULT_FIELDS`]; `None` when the worker did not state it.
    pub fn field(&self, name: &str) -> &Value {
        let found = self.fields.iter().find(|(known, _)| *known == name);
        found.map_or(&Value::None, |(_, value)| value)
    }
}

/// The worker's command line: no task (it goes through stdin), the system note, and the tools it
/// may not use as one last element, because `--disallowedTools` takes every word that follows.
pub fn worker_argv(
    claude_bin: &str,
    permission_mode: &str,
    model: Option<&str>,
    effort: Option<&str>,
    disallowed_tools: &[impl AsRef<str>],
) -> Vec<String> {
    // The CLI refuses `stream-json` in print mode without `--verbose`.
    let mut args = vec![
        claude_bin,
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-mode",
        permission_mode,
    ];
    if let Some(model) = model {
        args.extend(["--model", model]);
    }
    if let Some(effort) = effort {
        args.extend(["--effort", effort]);
    }
    args.extend(["--append-system-prompt", WORKER_LIFECYCLE_NOTE]);
    let mut args: Vec<String> = args.into_iter().map(str::to_owned).collect();
    if !disallowed_tools.is_empty() {
        let tools: Vec<&str> = disallowed_tools.iter().map(AsRef::as_ref).collect();
        args.extend(["--disallowedTools".to_owned(), tools.join(",")]);
    }
    args
}

/// The one stream-json `user` message that carries `task`, with its line end.
pub fn task_line(task: &str) -> Result<String, WorkflowError> {
    let text = |s: &str| Value::Str(s.to_owned());
    let dict =
        |items: [(&str, Value); 2]| Value::Dict(items.map(|(k, v)| (k.to_owned(), v)).into());
    let message = dict([("role", text("user")), ("content", text(task))]);
    let line = dumps(&dict([("type", text("user")), ("message", message)]))?;
    Ok(line + "\n")
}

/// Whether the notification turn of a background task may be queued: the task ended during or after
/// the last turn.
pub(crate) fn notification_may_be_queued(stream: &WorkerStream) -> bool {
    let last_open = stream.turns().last().map_or(0, |turn| turn.open_offset);
    let mut tasks = stream.tasks().iter();
    tasks.any(|task| task.listed && task.status_offset.is_some_and(|at| at >= last_open))
}

/// How long the quiescent `stream` must stay without new bytes: longer when a notification turn
/// may be queued.
pub fn quiescence_confirm_seconds(stream: &WorkerStream) -> f64 {
    if notification_may_be_queued(stream) {
        NOTIFICATION_CONFIRM_SECONDS
    } else {
        QUIESCENCE_CONFIRM_SECONDS
    }
}

/// A file that the worker wrote, with U+FFFD for what is not UTF-8 (`_read_stream`).
pub fn read_stream(path: &Path) -> Result<String, WorkflowError> {
    let bytes = read_bytes(path).map_err(|e| e.exception(path))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
