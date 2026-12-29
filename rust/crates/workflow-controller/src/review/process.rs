//! The bounded run of a reviewer: in a session of its own, with nothing of it left at the end.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::pyfmt::splitlines;
use workflow_core::sys_access::Signal;
use workflow_platform::process::{Accepts, Command, Input, Interrupts, Place, Stop};

use super::{Result, ReviewError, RunResult};
use crate::console::Stderr;
use crate::gitrepo::Environment;
use crate::runtime::random_hex;
use crate::usage::{read_text_line, Line};
use crate::value::Value;
use crate::worker::{signal_listed, OWNERSHIP_VAR, PROC};
use crate::workflow_contract::{unfinished, Completed, Unfinished};

/// Gets the process and group id straight after the start.
pub type OnSpawn<'a> = &'a mut dyn FnMut(i32, i32) -> Result<()>;

/// What a run gets besides its command.
pub struct Bounds<'a> {
    pub cwd: &'a Path,
    /// The whole environment.
    pub env: &'a Environment,
    pub timeout: Duration,
    /// Without it the standard input is empty.
    pub stdin_text: Option<&'a str>,
}

/// Runs `command` in a session of its own, for at most the timeout. An ownership tag of `env` gets a mark
/// of this run behind it: a job of the same id in another state folder has the same tag, and only what
/// this run started is ended here. Before this returns, in any way
/// and also when `on_spawn` fails or panics, the group is killed, then every process that carries
/// the whole ownership tag, and the leader is reaped. Output that is held open after the kill is
/// read for two seconds.
pub fn run_bounded(
    command: &[OsString],
    bounds: &Bounds,
    on_spawn: Option<OnSpawn>,
    interrupts: &Interrupts,
) -> Result<RunResult> {
    run(command, bounds, on_spawn, None, interrupts)
}

/// The same, but the standard input stays open until `accepts` takes the output read so far: a
/// server that ends its pending requests with its input needs that. After a timeout, what was read
/// before the input was closed is missing from the result.
pub fn run_conversation(
    command: &[OsString],
    bounds: &Bounds,
    accepts: Accepts,
    interrupts: &Interrupts,
) -> Result<RunResult> {
    let accepts = bounds.stdin_text.is_some().then_some(accepts);
    run(command, bounds, None, accepts, interrupts)
}

fn run(
    command: &[OsString],
    bounds: &Bounds,
    on_spawn: Option<OnSpawn>,
    accepts: Option<Accepts>,
    interrupts: &Interrupts,
) -> Result<RunResult> {
    let (program, args) = command.split_first().ok_or_else(|| {
        workflow_core::errors::WorkflowError::builtin("IndexError", "list index out of range")
    })?;
    let failed = |error| match unfinished(error, program, Some(bounds.cwd)) {
        Unfinished::NotStarted(error) => error.into(),
        Unfinished::Interrupted | Unfinished::TimedOut(_) => ReviewError::Interrupted,
    };
    let input = bounds.stdin_text.map(|text| text.as_bytes().to_vec());
    let mut env = bounds.env.clone();
    let tag = env.get_mut(OsStr::new(OWNERSHIP_VAR));
    let tag = tag.filter(|tag| !tag.is_empty());
    let wanted = tag.map(|tag| {
        tag.push(format!(":run-{}", random_hex(8)?));
        let mut wanted = OsString::from(OWNERSHIP_VAR);
        wanted.push("=");
        wanted.push(&*tag);
        Ok::<_, workflow_core::errors::WorkflowError>(wanted)
    });
    let wanted = wanted.transpose()?;
    let mut child = Command::new(program)
        .args(args)
        .directory(bounds.cwd)
        .env(&env)
        .input(input.map_or(Input::Null, Input::Bytes))
        .place(Place::OwnSession(Stop::Kill))
        .end_group()
        .spawn(interrupts)
        .map_err(failed)?;
    if let Some(wanted) = wanted {
        child.also_kill(move || kill_tagged(wanted.as_encoded_bytes()));
    }
    let pid = child.pid();
    if let Some(on_spawn) = on_spawn {
        // The child is killed when it is dropped.
        on_spawn(pid, pid)?;
    }
    let finished = match accepts {
        None => child.finish(interrupts, Some(bounds.timeout)),
        Some(accepts) => child.finish_conversation(interrupts, Some(bounds.timeout), accepts),
    };
    let finished = finished.map_err(failed)?;
    let timed_out = finished.timed_out;
    let done = Completed::from(finished);
    Ok(RunResult {
        exit_code: i32::try_from(done.returncode).ok(),
        timed_out,
        stdout: done.stdout,
        stderr: done.stderr,
        pid,
        pgid: pid,
    })
}

/// How long a process that was killed with its group may still show its environment.
const KILL_SETTLE: Duration = Duration::from_millis(500);

/// SIGKILL every other process that has the variable `wanted` in the environment it started with.
/// One that is gone, or may not be read or killed, is left out. Those that cannot be signalled from
/// here go on, and the user is told.
fn kill_tagged(wanted: &[u8]) {
    let started = Instant::now();
    loop {
        let mut left = 0;
        for pid in others() {
            let Ok(environment) = std::fs::read(format!("{PROC}/{pid}/environ")) else {
                continue;
            };
            let mut variables = environment.split(|byte| *byte == 0);
            if variables.any(|one| one == wanted)
                && matches!(signal_listed(Path::new(PROC), pid, Signal::Kill), Ok(false))
            {
                left += 1;
            }
        }
        if left == 0 {
            return;
        }
        if started.elapsed() >= KILL_SETTLE {
            let text = format!(
                "workflow-controller: warning: {left} process(es) that this run started still run and \
                 cannot be ended from here: /proc shows the process numbers of another PID namespace\n"
            );
            let _ = Stderr.write_all(text.as_bytes());
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The number of every other process in `/proc`. The whole list first: a process that ends must not
/// shift it.
fn others() -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir(PROC) else {
        return Vec::new();
    };
    let ids = entries.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let name = name.to_str()?;
        let is_id = name.bytes().all(|byte| byte.is_ascii_digit());
        name.parse::<i32>().ok().filter(|_| is_id)
    });
    let own = std::process::id();
    ids.filter(|pid| u32::try_from(*pid) != Ok(own)).collect()
}

/// Whether the output holds a complete JSON-RPC message that answers `request_id`.
pub fn answered(stdout: &[u8], request_id: i64) -> bool {
    let text = String::from_utf8_lossy(stdout);
    let wanted = Value::int(request_id);
    splitlines(&text, false).into_iter().any(|line| {
        let (Line::Json(message) | Line::Repaired(message)) = read_text_line(line) else {
            return false;
        };
        message.get("id") == Some(&wanted)
    })
}
