//! `_FakeProc` of `tests/test_worker.py`: a `/proc` made of files, and a [`Reaper`] over it whose
//! system call only notes which ids it was asked for.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use workflow_core::sys_access::session_of;

use super::reaping::{own_id, Reaper};

/// Ids above the kernel's largest one, so that no real process has them.
pub const BASE: i32 = 4_200_000;
pub const OTHER_SESSION: i32 = 4_300_000;

#[derive(Clone, Copy)]
pub struct Process {
    pub state: &'static str,
    pub ppid: i32,
    pub pgrp: i32,
    pub session: i32,
    pub start_ticks: i32,
}

pub struct FakeProc {
    pub root: PathBuf,
    pub reaper: Arc<Reaper>,
    pub session: i32,
    /// The children that each thread of this process started.
    pub threads: BTreeMap<i32, Vec<i32>>,
    waited: Arc<Mutex<Vec<i32>>>,
    /// The ids that a wait finds ended; every other one still runs.
    ended: Arc<Mutex<BTreeSet<i32>>>,
}

impl FakeProc {
    pub fn new() -> FakeProc {
        FakeProc::with(|_| {})
    }

    /// `on_reap` runs inside each wait.
    pub fn with(on_reap: impl Fn(i32) + Send + Sync + 'static) -> FakeProc {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wc-c13b-{}-{n}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).unwrap();
        let waited = Arc::new(Mutex::new(Vec::new()));
        let ended = Arc::new(Mutex::new(BTreeSet::new()));
        let (asked, over) = (Arc::clone(&waited), Arc::clone(&ended));
        let reap = move |pid| {
            on_reap(pid);
            asked.lock().unwrap().push(pid);
            Ok(over.lock().unwrap().contains(&pid))
        };
        let (own, session) = (own_id(), session_of(0).unwrap());
        let fake = FakeProc {
            reaper: Reaper::new(&root, Box::new(reap)),
            root,
            session,
            threads: BTreeMap::from([(own, Vec::new()), (own + 1, Vec::new())]),
            waited,
            ended,
        };
        fake.write_threads();
        fake
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn process(&self, pid: i32, p: Process) {
        let (state, ppid, pgrp) = (p.state, p.ppid, p.pgrp);
        let (session, ticks) = (p.session, p.start_ticks);
        let zeros = "0 ".repeat(15);
        let line = format!("{pid} (a) b) {state} {ppid} {pgrp} {session} {zeros}{ticks} 0\n");
        self.write(&format!("{pid}/stat"), &line);
    }

    fn write_threads(&self) {
        for (thread, children) in &self.threads {
            self.write_children(own_id(), *thread, children);
        }
    }

    pub fn write_children(&self, pid: i32, thread: i32, children: &[i32]) {
        let list: String = children.iter().map(|pid| format!("{pid} ")).collect();
        self.write(&format!("{pid}/task/{thread}/children"), &list);
    }

    /// A child of this process in another session, started by its first thread.
    pub fn child(&mut self, pid: i32, state: &'static str) -> i32 {
        self.child_in(pid, state, OTHER_SESSION, 500)
    }

    pub fn child_in(&mut self, pid: i32, state: &'static str, session: i32, ticks: i32) -> i32 {
        let process = Process {
            state,
            ppid: own_id(),
            pgrp: pid,
            session,
            start_ticks: ticks,
        };
        self.process(pid, process);
        self.threads.get_mut(&own_id()).unwrap().push(pid);
        self.write_threads();
        pid
    }

    /// Lists `pid` as a child of `parent`, with the parent `ppid` in its own line.
    pub fn descendant(&self, parent: i32, pid: i32, ppid: i32, session: i32) -> i32 {
        let process = Process {
            state: "S",
            ppid,
            pgrp: pid,
            session,
            start_ticks: 700,
        };
        self.process(pid, process);
        self.write_children(parent, parent, &[pid]);
        pid
    }

    pub fn gone(&mut self, pid: i32) {
        fs::remove_dir_all(self.root.join(pid.to_string())).unwrap();
        for children in self.threads.values_mut() {
            children.retain(|child| *child != pid);
        }
        self.write_threads();
    }

    pub fn mode(&self, path: &str, mode: u32) {
        fs::set_permissions(self.root.join(path), Permissions::from_mode(mode)).unwrap();
    }

    pub fn end(&self, pid: i32) {
        self.ended.lock().unwrap().insert(pid);
    }

    pub fn waited(&self) -> Vec<i32> {
        self.waited.lock().unwrap().clone()
    }
}

impl Drop for FakeProc {
    fn drop(&mut self) {
        // Only files are ever made unreadable, so the removal needs no other mode.
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn runs_as_root() -> bool {
    let root = workflow_core::sys_access::user_id() == 0;
    if root {
        eprintln!("SKIP: root can read a file of mode 0");
    }
    root
}
