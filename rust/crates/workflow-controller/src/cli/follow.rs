//! The command `follow`, and the display of `step --follow` and `run --follow`, which follows the
//! command's own run from a thread beside it.

use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use workflow_core::pyfmt::os::{oserror, path_text};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::io::Output;
use super::{Failure, Follower, Invocation, Result, EXIT_OK};
use crate::errors::{ControllerError, ErrorKind};
use crate::job::{text_of, JobError, Processes, RUN_STATE_ENDED, RUN_STATE_INTERRUPTED};
use crate::managed_repo::resolve_repository_root;
use crate::observe::{
    last_run, read_job, read_run, select_active, Clock, FdSink, Follow, LineSink, SystemTiming,
    HEARTBEAT_SECONDS, REPLAY_EVENTS,
};
use crate::pynum::Num;
use crate::runtime::evidence;
use crate::settings::EffectiveSettings;
use crate::value::Value;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// `print(text, flush=True)`: unlike every other line, one that is lost ends the command.
impl LineSink for Output {
    fn write_line(&mut self, text: &str) -> io::Result<()> {
        self.line(text);
        self.failure().map_or(Ok(()), Err)
    }
}

/// The setting `follow.heartbeat_seconds`.
fn heartbeat_seconds(settings: &EffectiveSettings) -> f64 {
    let number = settings
        .get("follow.heartbeat_seconds")
        .and_then(Num::from_value);
    let number = number.and_then(|number| number.to_f64().ok());
    number.unwrap_or(HEARTBEAT_SECONDS)
}

fn replay_events(settings: &EffectiveSettings) -> usize {
    match settings.get("follow.replay_events") {
        Some(Value::Int(digits)) => digits.parse().unwrap_or(REPLAY_EVENTS),
        _ => REPLAY_EVENTS,
    }
}

/// How the last run ended, for a target where nothing runs.
fn run_outcome(run: &Value) -> Result<String> {
    Ok(match run.get("state") {
        Some(Value::Str(state)) if state == RUN_STATE_ENDED => {
            format!("ended with exit {}", text_of(run, "exit_code")?)
        }
        Some(Value::Str(state)) if state == RUN_STATE_INTERRUPTED => "was interrupted".to_owned(),
        _ => "was not closed".to_owned(),
    })
}

impl Invocation<'_> {
    /// `cmd_follow`: it writes nothing, takes no lock and sends no signal. The exit code is never
    /// that of the run. A reader that is gone (`follow | head`) ends it like a Ctrl-C.
    pub(super) fn follow(&mut self) -> Result<u8> {
        match self.follow_target() {
            Err(Failure::Raised(error)) if error.is_a("BrokenPipeError") => {
                self.out.forget_failure();
                Ok(EXIT_OK)
            }
            done => done,
        }
    }

    fn follow_target(&mut self) -> Result<u8> {
        let runtime_root = self.runtime_root_to_read()?;
        let repo = self.args.path("repo").unwrap_or_default();
        let target = path_text(&resolve_repository_root(&repo)?);
        let processes = Processes::system();
        let named = |kind| {
            let id = self.args.text(kind).filter(|id| !id.is_empty());
            id.map(|id| (kind, id.to_owned()))
        };
        let (kind, id) = match named("run").or_else(|| named("job")) {
            Some(named) => named,
            None => match select_active(&runtime_root, &target, &processes, &Clock::system())? {
                Some(found) => found,
                None => return self.nothing_to_follow(&runtime_root, &target),
            },
        };
        let is_run = kind == "run";
        let read = if is_run { read_run } else { read_job };
        let refused = |message: String, fact: (&str, Value)| {
            let facts = vec![("kind", text(kind)), ("id", text(&id)), fact];
            let error = ControllerError::new(ErrorKind::ControllerError, message);
            Err(error.with_evidence(evidence(facts)).into())
        };
        let Some(record) = read(&runtime_root, &id) else {
            let (id, root) = (py_repr_str(&id), path_text(&runtime_root));
            let message = format!("no readable {kind} record {id} under {root}");
            return refused(message, ("runtime_root", text(root)));
        };
        let owner = record.get("target_repo").unwrap_or(&Value::None);
        if *owner != text(target.as_str()) {
            let shown = owner.py_repr()?;
            let message = format!("{kind} {id} belongs to target {shown}, not {target}");
            return refused(message, ("target_repo", owner.clone()));
        }
        let settings = self.effective();
        let (heartbeat, replay) = (heartbeat_seconds(settings), replay_events(settings));
        let follow = Follow {
            runtime_root: &runtime_root,
            processes: &processes,
            timing: &SystemTiming::new(),
            interrupts: self.interrupts,
            stop: None,
            from_start: self.args.flag("from_start"),
            json_output: self.args.flag("json"),
            heartbeat_seconds: heartbeat,
            replay_events: replay,
        };
        let done = if is_run {
            follow.run(&id, self.out)
        } else {
            follow.job(&id, self.out)
        };
        match done {
            // The user stopped looking. One that came with the last line is the same.
            Err(JobError::Interrupted) => {}
            Ok(()) => drop(self.interrupts.check()),
            Err(error) => return Err(error.into()),
        }
        Ok(EXIT_OK)
    }

    fn nothing_to_follow(&mut self, runtime_root: &Path, target: &str) -> Result<u8> {
        let line = match last_run(runtime_root, target)? {
            None => format!("nothing active for {target}; no runs recorded"),
            Some(run) => format!(
                "nothing active for {target}; last run {id} {}; replay: workflow-controller \
                 --runtime-dir {} follow --run {id} --from-start {target}",
                run_outcome(&run)?,
                path_text(runtime_root),
                id = text_of(&run, "run_id")?
            ),
        };
        let written = self.out.write_line(&line);
        written.map_err(|error| oserror(&error, None, None))?;
        Ok(EXIT_OK)
    }

    /// `_start_follower`: shows the run on stderr from now on when the command has `--follow`. It
    /// ends with the command ([`Invocation::finish`]), and no failure of it reaches the command.
    pub(super) fn start_follower(&mut self, runtime_root: &Path, run_id: &str) {
        if !self.args.flag("follow") {
            return;
        }
        let Ok(stderr) = io::stderr().as_fd().try_clone_to_owned() else {
            return;
        };
        let heartbeat = heartbeat_seconds(self.effective());
        self.follower = show_run(runtime_root, run_id, stderr.into(), heartbeat);
    }
}

/// `_render_run` in a thread of its own, which writes to `file` and never waits long for its reader.
pub(super) fn show_run(
    runtime_root: &Path,
    run_id: &str,
    file: File,
    heartbeat: f64,
) -> Option<Follower> {
    let stop = Arc::new(AtomicBool::new(false));
    let (is_over, root, id) = (
        Arc::clone(&stop),
        PathBuf::from(runtime_root),
        run_id.to_owned(),
    );
    let show = move || {
        let mut sink = FdSink::new(file);
        let follow = Follow {
            runtime_root: &root,
            processes: &Processes::system(),
            timing: &SystemTiming::new(),
            interrupts: &Interrupts::never(),
            stop: Some(&is_over),
            from_start: true,
            json_output: false,
            heartbeat_seconds: heartbeat,
            replay_events: REPLAY_EVENTS,
        };
        if let Err(error) = follow.run(&id, &mut sink) {
            sink.fail(&error);
        }
    };
    let name = "workflow-controller-follow".to_owned();
    let thread = thread::Builder::new().name(name).spawn(show).ok()?;
    Some((thread, stop))
}
