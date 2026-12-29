//! Shared by the tests with real processes. Each one ends what it started, also when it fails:
//! every process is a child held by a [`Proc`], or reads a pipe that such a test holds.

#![allow(dead_code)] // not every test file uses all of it

use std::ops::{Deref, DerefMut};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use workflow_controller::anchor::OWNERSHIP_VAR;

/// How long a condition may take on a loaded machine.
pub const LIMIT: Duration = Duration::from_secs(20);

/// A child, killed and reaped at the end.
pub struct Proc(pub Child);

impl Proc {
    pub fn pid(&self) -> i32 {
        self.0.id() as i32
    }
}

impl Deref for Proc {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for Proc {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // Neither call does anything to a child that was waited for.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start `program` in the group `group`, 0 for one of its own.
pub fn start(program: &[&str], group: i32) -> Proc {
    let mut command = Command::new(program[0]);
    command.args(&program[1..]).process_group(group);
    Proc(command.stdin(Stdio::null()).spawn().unwrap())
}

pub fn sleeper() -> Proc {
    start(&["sleep", "60"], 0)
}

/// The id of a child that has ended and was reaped.
pub fn dead() -> i32 {
    let mut child = start(&["true"], 0);
    child.wait().unwrap();
    child.pid()
}

/// `(state, group, start ticks)` of a real process; `None` when it is gone.
pub fn stat(pid: i32) -> Option<(String, i32, i64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<&str> = text.rsplit_once(')')?.1.split_whitespace().collect();
    Some((
        fields[0].to_owned(),
        fields[2].parse().unwrap(),
        fields[19].parse().unwrap(),
    ))
}

/// Whether `pid` runs `program` by now, with `mark` as its mark of a job, or with none.
pub fn has_started(pid: i32, program: &str, mark: Option<&str>) -> bool {
    let read = |name| std::fs::read(format!("/proc/{pid}/{name}")).unwrap_or_default();
    if !read("comm").starts_with(program.as_bytes()) {
        return false;
    }
    let environ = read("environ");
    let found = environ.split(|byte| *byte == 0).find_map(|variable| {
        variable
            .strip_prefix(OWNERSHIP_VAR.as_bytes())?
            .strip_prefix(b"=")
    });
    !environ.is_empty() && found == mark.map(str::as_bytes)
}

pub fn is_zombie(pid: i32) -> bool {
    stat(pid).is_some_and(|(state, ..)| state == "Z")
}

#[track_caller]
pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < LIMIT, "not in time: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A new directory, removed at the end.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c13-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
