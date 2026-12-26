//! A worker for the tests of `launch`: a shell script that writes the stream of a real one. It runs
//! in its own directory, where it may leave files, and [`Seen`] is a caller that keeps everything
//! it is told.

#![allow(dead_code)] // not every test program uses all of it

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value as Json;
use workflow_controller::runtime::Raised;
use workflow_controller::value::{dumps, Value};
use workflow_controller::worker::{
    launch, reattach, Caller, DrainDetached, Launch, Reattach, Supervised, WorkerProcess,
    WorkerResult,
};
use workflow_core::pyfmt::conv::PyInt;

use crate::namespace::{until, Dir};

pub struct Job {
    pub dir: Dir,
    pub claude: String,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
}

impl Job {
    /// A job whose worker runs `script` once it has read its task.
    pub fn new(script: &str) -> Job {
        let dir = Dir::new();
        let path = |name: &str| dir.0.join(name);
        let claude = path("claude");
        let text = [include_str!("prelude.sh"), script, "\n"].concat();
        fs::write(&claude, text).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let (stdout, stderr) = (path("stdout"), path("stderr"));
        for stream in [&stdout, &stderr] {
            fs::write(stream, "").unwrap();
        }
        Job {
            claude: claude.to_str().unwrap().to_owned(),
            dir,
            stdout,
            stderr,
        }
    }

    pub fn launch(&self) -> Launch<'_> {
        Launch {
            claude_bin: Some(&self.claude),
            ..Launch::new("the task", &self.dir.0, "auto", &self.stdout, &self.stderr)
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    pub fn touch(&self, name: &str) {
        fs::write(self.path(name), "").unwrap();
    }

    /// The text of a file that the worker writes, without its last newline.
    pub fn text(&self, name: &str) -> String {
        let text = fs::read_to_string(self.path(name)).unwrap();
        text.trim_end_matches('\n').to_owned()
    }

    /// The id that something is about to write to a file.
    pub fn id(&self, name: &str) -> i32 {
        until(|| fs::read_to_string(self.path(name)).is_ok_and(|text| text.ends_with('\n')));
        self.text(name).parse().unwrap()
    }

    pub fn time(&self, name: &str) -> f64 {
        self.text(name).parse().unwrap()
    }
}

pub fn now() -> f64 {
    let since: std::time::Duration = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_secs_f64()
}

pub fn json(value: &Value) -> Json {
    serde_json::from_str(&dumps(value).unwrap()).unwrap()
}

#[derive(Debug)]
pub enum Fail {
    Raised(Raised),
    /// A failure of the caller's own.
    Own(&'static str),
    Interrupt,
}

impl From<Raised> for Fail {
    fn from(e: Raised) -> Fail {
        Fail::Raised(e)
    }
}

impl Fail {
    /// The class of the port's own error, and its text.
    pub fn raised(self) -> (&'static str, String) {
        match self {
            Fail::Raised(e) => (e.class_name(), e.to_string()),
            other => panic!("{other:?}"),
        }
    }
}

#[derive(Clone)]
pub struct Spawn {
    pub worker: WorkerProcess,
    pub anchor: WorkerProcess,
    pub tag: String,
}

pub struct Change {
    pub at: f64,
    pub state: &'static str,
    pub details: Json,
}

type OnSpawn<'a> = Box<dyn FnMut(&Spawn) -> Result<(), Fail> + 'a>;
type OnState<'a> = Box<dyn FnMut(&Spawn, &str, &Json) -> Result<(), Fail> + 'a>;
type OnDrain<'a> = Box<dyn FnMut(&[i32]) -> Result<(), Fail> + 'a>;

#[derive(Default)]
pub struct Seen<'a> {
    pub log: Vec<Change>,
    pub spawn: Option<Spawn>,
    /// The worker and the members of its group at each call.
    pub drains: Vec<(i32, Vec<i32>)>,
    pub interrupt: Arc<AtomicBool>,
    pub on_spawn: Option<OnSpawn<'a>>,
    pub on_state: Option<OnState<'a>>,
    pub on_drain: Option<OnDrain<'a>>,
}

impl Caller for Seen<'_> {
    type Error = Fail;

    fn is_interrupt(error: &Fail) -> bool {
        matches!(error, Fail::Interrupt)
    }

    fn check_interrupt(&mut self) -> Result<(), Fail> {
        if self.interrupt.swap(false, Ordering::SeqCst) {
            return Err(Fail::Interrupt);
        }
        Ok(())
    }

    fn on_spawn(
        &mut self,
        worker: &WorkerProcess,
        anchor: &WorkerProcess,
        tag: &str,
    ) -> Result<(), Fail> {
        let spawn = self.spawn.insert(Spawn {
            worker: worker.clone(),
            anchor: anchor.clone(),
            tag: tag.to_owned(),
        });
        self.on_spawn.as_mut().map_or(Ok(()), |call| call(spawn))
    }

    fn on_group_drain(&mut self, pid: i32, remaining: &[PyInt]) -> Result<(), Fail> {
        let small = |n: &PyInt| n.to_i64().unwrap() as i32;
        self.drains
            .push((pid, remaining.iter().map(small).collect()));
        let members = &self.drains.last().unwrap().1;
        self.on_drain.as_mut().map_or(Ok(()), |call| call(members))
    }

    fn on_state_change(&mut self, state: &'static str, details: Value) -> Result<(), Fail> {
        self.log.push(Change {
            at: now(),
            state,
            details: json(&details),
        });
        let details = &self.log.last().unwrap().details;
        let nobody = || panic!("a change before the start");
        match &mut self.on_state {
            Some(call) => call(self.spawn.as_ref().unwrap_or_else(nobody), state, details),
            None => Ok(()),
        }
    }
}

impl Seen<'_> {
    pub fn worker(&self) -> i32 {
        self.spawn.as_ref().unwrap().worker.pid
    }

    pub fn anchor(&self) -> i32 {
        self.spawn.as_ref().unwrap().anchor.pid
    }

    /// The states without repetitions.
    pub fn states(&self) -> Vec<&'static str> {
        let mut states: Vec<_> = self.log.iter().map(|change| change.state).collect();
        states.dedup();
        states
    }

    pub fn of(&self, state: &str) -> Vec<&Change> {
        self.log.iter().filter(|c| c.state == state).collect()
    }

    /// The change that announced the end of the session.
    pub fn ending(&self) -> &Change {
        let ending = self.of("ENDING");
        assert_eq!(ending.len(), 1);
        ending[0]
    }

    /// Every id that was ever published as owned, with its sources in order.
    pub fn sources(&self, pid: i32) -> Vec<String> {
        let owned = |change: &Change| change.details["owned_processes"].as_array().cloned();
        let entries = self.log.iter().filter_map(owned).flatten();
        let mut sources: Vec<String> = entries
            .filter(|entry| entry["pid"] == pid)
            .map(|entry| entry["source"].as_str().unwrap().to_owned())
            .collect();
        sources.dedup();
        sources
    }

    pub fn scans(&self) -> BTreeSet<String> {
        let scan = |change: &Change| change.details["scan"].as_str().unwrap().to_owned();
        self.log.iter().map(scan).collect()
    }
}

/// Launch, and expect a result.
pub fn run(launched: &Launch<'_>, seen: &mut Seen<'_>) -> WorkerResult {
    result(launch(launched, seen).unwrap())
}

pub fn result(end: Supervised) -> WorkerResult {
    match end {
        Supervised::Ended(result) => *result,
        Supervised::Detached(detached) => panic!("{detached:?}"),
    }
}

pub fn detached(end: Supervised) -> DrainDetached {
    match end {
        Supervised::Detached(detached) => *detached,
        Supervised::Ended(result) => panic!("{result:?}"),
    }
}

pub fn failure(launched: &Launch<'_>, seen: &mut Seen<'_>) -> Fail {
    let end = launch(launched, seen).map(|end| format!("{end:?}"));
    end.expect_err("it did not fail")
}

pub fn diagnosis(result: &WorkerResult) -> Json {
    json(result.stream_diagnosis.as_ref().unwrap())
}

/// Pick up the worker of `spawn` in `state`, as another Controller does from the job record.
pub fn follow(
    job: &Job,
    spawn: &Spawn,
    state: &str,
    seen: &mut Seen<'_>,
    change: impl FnOnce(&mut Reattach<'_>),
) -> Result<Option<Supervised>, Fail> {
    seen.spawn = Some(spawn.clone());
    let (worker, anchor) = (spawn.worker.to_dict(), spawn.anchor.to_dict());
    let state = Value::Str(state.to_owned());
    let mut record = Reattach::new(&job.stdout, &job.stderr, &worker, &anchor);
    record.ownership_tag = Some(&spawn.tag);
    record.state = &state;
    change(&mut record);
    reattach(&record, seen)
}

pub fn link(path: impl AsRef<Path>) -> String {
    let target = fs::read_link(path.as_ref()).unwrap();
    target.to_str().unwrap().to_owned()
}
