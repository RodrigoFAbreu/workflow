//! Which children of this process are a worker's orphans, and collecting those that ended.
//!
//! Each child is reaped by its own id, and never one whose exit status somebody waits for. What
//! protects such a child:
//! - **its session**: a child in this process's own session is left alone, unless a sweep has
//!   seen it as the child of another child;
//! - **[`Reaper::exclude_from_reaping`]**: for a child in a session of its own;
//! - **[`LaunchChildren`]**: the worker and the anchor of every launch in progress.
//!
//! The gate ([`Reaper::hold`]) is held from a spawn until the child is registered, and by every
//! step that records or reaps. Its own thread can take it again. The tables have a lock of their
//! own, which is held only to read or change them, so the two cannot deadlock.

mod subreaper;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access;

pub use subreaper::ChildSubreaper;

use super::identity::{list_ids, proc_numbers_own_namespace, read_stat, NoAnswer, ProcStat, PROC};
use super::kill::{KILL_POLL, KILL_SETTLE};

/// How often a full scan of `/proc` may stand in for missing `children` files.
const FULL_SCAN: Duration = Duration::from_secs(1);
/// The pause of the reaper between launches.
const IDLE_REAP: Duration = Duration::from_millis(200);
const IDLE_REAPER_NAME: &str = "workflow-controller-reaper";

const ECHILD: i32 = 10;

/// A panic elsewhere leaves nothing half done under these locks.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A lock that its own thread can take again.
#[derive(Default)]
struct Gate {
    holder: Mutex<Option<(ThreadId, u32)>>,
    free: Condvar,
}

/// The gate, held by this thread until it is dropped.
pub struct Held<'a> {
    gate: &'a Gate,
    own_thread: PhantomData<*const ()>,
}

impl Gate {
    fn hold(&self) -> Held<'_> {
        let own = std::thread::current().id();
        let others = |holder: &mut Option<(ThreadId, u32)>| holder.is_some_and(|h| h.0 != own);
        let mut holder = self
            .free
            .wait_while(locked(&self.holder), others)
            .unwrap_or_else(PoisonError::into_inner);
        let depth = holder.map_or(0, |(_, depth)| depth);
        *holder = Some((own, depth + 1));
        Held {
            gate: self,
            own_thread: PhantomData,
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut holder = locked(&self.gate.holder);
        *holder = holder.and_then(|(own, depth)| (depth > 1).then(|| (own, depth - 1)));
        if holder.is_none() {
            self.gate.free.notify_one();
        }
    }
}

/// A worker or an anchor of a launch in progress.
struct Registered {
    /// `None`: whatever has the id.
    start_ticks: Option<PyInt>,
    /// The launch that registered it last: another one can get the id of a child that was reaped.
    launch: u64,
}

#[derive(Default)]
struct Tables {
    /// The orphans to reap, with their start ticks.
    adopted: BTreeMap<i32, PyInt>,
    launch_children: BTreeMap<i32, Registered>,
    /// How often each id is excluded.
    excluded: BTreeMap<i32, u32>,
    /// The processes of our session that a sweep saw as the child of another child.
    foreign_born: BTreeMap<i32, PyInt>,
    last_full_scan: Option<Instant>,
    /// The running idle reaper.
    idle_reaper: Option<u64>,
    stop_idle_reaper: bool,
    last_id: u64,
}

impl Tables {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Whether the child must never be recorded or reaped.
    fn protects(&self, pid: i32, stat: &ProcStat, session: Option<&PyInt>) -> bool {
        let of_a_launch = self.launch_children.get(&pid).is_some_and(|child| {
            let ticks = child.start_ticks.as_ref();
            ticks.is_none_or(|ticks| *ticks == stat.start_ticks)
        });
        let own_session = session.is_none_or(|session| *session == stat.session);
        self.excluded.contains_key(&pid)
            || of_a_launch
            || (own_session && self.foreign_born.get(&pid) != Some(&stat.start_ticks))
    }
}

/// What the parity cases compare: the tables of [`Reaper`], and whether it reaps between launches.
#[derive(Default)]
pub(crate) struct Snapshot {
    pub adopted: BTreeMap<i32, PyInt>,
    pub foreign_born: BTreeMap<i32, PyInt>,
    pub launch_children: BTreeMap<i32, Option<PyInt>>,
    pub excluded: BTreeMap<i32, u32>,
    pub idle_reaper: bool,
}

type Reap = dyn Fn(i32) -> io::Result<bool> + Send + Sync;

/// The children of this process. A program has one, [`reaper`].
pub struct Reaper {
    proc_root: PathBuf,
    /// [`proc_numbers_own_namespace`]. The tree of a test always does.
    numbers_own: fn(&Path) -> bool,
    /// [`sys_access::reap`].
    reap: Box<Reap>,
    gate: Gate,
    tables: Mutex<Tables>,
    /// The idle reaper is to stop, or has ended.
    idle: Condvar,
}

/// The one of this process.
pub fn reaper() -> &'static Arc<Reaper> {
    static REAPER: LazyLock<Arc<Reaper>> = LazyLock::new(|| {
        let reap = Box::new(sys_access::reap);
        Reaper::with(Path::new(PROC), proc_numbers_own_namespace, reap)
    });
    &REAPER
}

/// Reap every recorded child that has ended: between launches and steps, and at the end of a run.
pub fn reap_adopted_children() {
    reaper().reap_adopted();
}

impl Reaper {
    /// Over the tree of a test.
    pub(crate) fn new(proc_root: &Path, reap: Box<Reap>) -> Arc<Reaper> {
        Reaper::with(proc_root, |_| true, reap)
    }

    /// Over a scripted tree that says itself, by its `self`, whether it numbers the processes of
    /// this process's namespace.
    pub(crate) fn as_the_tree_says(proc_root: &Path, reap: Box<Reap>) -> Arc<Reaper> {
        Reaper::with(proc_root, proc_numbers_own_namespace, reap)
    }

    pub(super) fn with(
        proc_root: &Path,
        numbers_own: fn(&Path) -> bool,
        reap: Box<Reap>,
    ) -> Arc<Reaper> {
        Arc::new(Reaper {
            proc_root: proc_root.to_owned(),
            numbers_own,
            reap,
            gate: Gate::default(),
            tables: Mutex::default(),
            idle: Condvar::new(),
        })
    }

    pub fn proc_root(&self) -> &Path {
        &self.proc_root
    }

    /// Whether the numbers in `proc_root` are those of this process's own namespace.
    pub(super) fn numbers_own_namespace(&self) -> bool {
        (self.numbers_own)(&self.proc_root)
    }

    /// Keep every sweep away. Held from a spawn until the child is registered.
    pub fn hold(&self) -> Held<'_> {
        self.gate.hold()
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        let tables = self.tables();
        let children = tables.launch_children.iter();
        Snapshot {
            adopted: tables.adopted.clone(),
            foreign_born: tables.foreign_born.clone(),
            launch_children: children.map(|(p, c)| (*p, c.start_ticks.clone())).collect(),
            excluded: tables.excluded.clone(),
            idle_reaper: tables.idle_reaper.is_some(),
        }
    }

    /// For the parity cases: records as an earlier sweep left them.
    pub(crate) fn plant(&self, adopted: BTreeMap<i32, PyInt>, foreign_born: BTreeMap<i32, PyInt>) {
        let mut tables = self.tables();
        tables.adopted.extend(adopted);
        tables.foreign_born.extend(foreign_born);
    }

    fn tables(&self) -> MutexGuard<'_, Tables> {
        locked(&self.tables)
    }

    fn stat(&self, pid: i32) -> Result<Option<ProcStat>, NoAnswer> {
        read_stat(&self.proc_root.join(pid.to_string()).join("stat"))
    }

    fn protects(&self, pid: i32, stat: &ProcStat) -> bool {
        self.tables().protects(pid, stat, own_session().as_ref())
    }

    /// The only way into the table of adopted children. A number of another namespace stays out: it
    /// could be that of a child here that somebody waits for.
    pub(super) fn record_adopted(&self, pid: i32, stat: &ProcStat) {
        if !self.numbers_own_namespace() {
            return;
        }
        let _held = self.hold();
        if !self.protects(pid, stat) {
            let mut tables = self.tables();
            let ticks = || stat.start_ticks.clone();
            tables.adopted.entry(pid).or_insert_with(ticks);
        }
    }

    /// Reap each adopted child that has ended. One that is gone, whose id names another process
    /// now, or that is protected leaves the table; one that cannot be read stays for later.
    pub fn reap_adopted(&self) {
        let _held = self.hold();
        let adopted = self.tables().adopted.clone();
        for (pid, start_ticks) in adopted {
            let Ok(stat) = self.stat(pid) else { continue };
            let ours = stat
                .is_some_and(|stat| stat.start_ticks == start_ticks && !self.protects(pid, &stat));
            if !ours {
                self.tables().adopted.remove(&pid);
                continue;
            }
            let reaped = match (self.reap)(pid) {
                Ok(reaped) => reaped,
                // No child of ours, or no longer.
                Err(e) => e.raw_os_error() == Some(ECHILD),
            };
            if reaped {
                let mut tables = self.tables();
                tables.adopted.remove(&pid);
                tables.foreign_born.remove(&pid);
            }
        }
    }

    /// Start a child in a session of its own with `spawn` and keep every sweep away from it while
    /// `body`, which waits for it, has it. A child in our own session needs no protection.
    pub fn exclude_from_reaping<C, E, R>(
        &self,
        spawn: impl FnOnce() -> Result<C, E>,
        pid: impl FnOnce(&C) -> i32,
        body: impl FnOnce(C) -> R,
    ) -> Result<R, E> {
        struct Excluded<'a>(&'a Reaper, i32);
        impl Drop for Excluded<'_> {
            fn drop(&mut self) {
                let _held = self.0.hold();
                let mut tables = self.0.tables();
                if let Some(count) = tables.excluded.get_mut(&self.1) {
                    *count -= 1;
                    if *count == 0 {
                        tables.excluded.remove(&self.1);
                    }
                }
            }
        }

        let held = self.hold();
        let child = spawn()?;
        let pid = pid(&child);
        *self.tables().excluded.entry(pid).or_default() += 1;
        let _excluded = Excluded(self, pid);
        drop(held);
        Ok(body(child))
    }

    /// The children of the process `pid`, or of this one, from the `children` file of each of its
    /// threads. `None` where the kernel has no such files; another process that has ended has no
    /// children.
    pub(crate) fn direct_children(&self, pid: Option<i32>) -> Option<BTreeSet<i32>> {
        let missing = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
        let of = pid.unwrap_or_else(own_id);
        let tasks = self.proc_root.join(of.to_string()).join("task");
        let threads = std::fs::read_dir(&tasks).and_then(|entries| {
            let path = |entry: io::Result<std::fs::DirEntry>| Ok(entry?.path());
            entries.map(path).collect::<io::Result<Vec<_>>>()
        });
        let threads = match threads {
            Ok(threads) => threads,
            Err(e) if missing(&e) && pid.is_some() => return Some(BTreeSet::new()),
            Err(_) => return None,
        };
        let mut children = BTreeSet::new();
        let mut supported = false;
        for thread in threads {
            match std::fs::read(thread.join("children")) {
                Ok(list) => {
                    supported = true;
                    let list = String::from_utf8_lossy(&list);
                    children.extend(list.split_whitespace().filter_map(id));
                }
                // The thread is there and the file is not; otherwise the thread has ended.
                Err(e) if missing(&e) && thread.is_dir() => return None,
                Err(_) => {}
            }
        }
        (supported || pid.is_some()).then_some(children)
    }

    /// Every process that can be read; `None` when `/proc` cannot be listed.
    fn all_stats(&self) -> Option<BTreeMap<i32, ProcStat>> {
        let ids = list_ids(&self.proc_root).ok()?;
        Some(self.stats(ids.iter().filter_map(|name| id(name))))
    }

    fn stats(&self, ids: impl IntoIterator<Item = i32>) -> BTreeMap<i32, ProcStat> {
        let read = |pid| Some((pid, self.stat(pid).ok()??));
        ids.into_iter().filter_map(read).collect()
    }

    /// Remember which processes of our session have another child of ours, or its descendant in
    /// our session, as their parent, and forget those that ended. `all` replaces missing
    /// `children` files.
    fn update_foreign_born(
        &self,
        children: &BTreeMap<i32, ProcStat>,
        all: Option<&BTreeMap<i32, ProcStat>>,
    ) {
        let Some(session) = own_session() else { return };
        let ticks = |(pid, stat): (&i32, &ProcStat)| (*pid, stat.start_ticks.clone());
        let mut seen: BTreeMap<i32, PyInt> = children.iter().map(ticks).collect();
        let ours = children.iter().filter(|(_, stat)| stat.session == session);
        let mut walk: Vec<i32> = ours.map(|(pid, _)| *pid).collect();
        while let Some(parent) = walk.pop() {
            let read;
            let candidates = match all {
                Some(all) => all,
                None => {
                    read = self.stats(self.direct_children(Some(parent)).unwrap_or_default());
                    &read
                }
            };
            for (pid, stat) in candidates {
                if is(&stat.ppid, parent) && stat.session == session && !seen.contains_key(pid) {
                    let ticks = &stat.start_ticks;
                    self.tables().foreign_born.insert(*pid, ticks.clone());
                    seen.insert(*pid, ticks.clone());
                    walk.push(*pid);
                }
            }
        }
        let known = self.tables().foreign_born.clone();
        for (pid, ticks) in known {
            if seen.get(&pid) == Some(&ticks) {
                continue;
            }
            let Ok(stat) = self.stat(pid) else { continue };
            if stat.is_none_or(|stat| stat.start_ticks != ticks) {
                self.tables().foreign_born.remove(&pid);
            }
        }
    }

    /// The sweep: record every child of this process but the `baseline`, the ones in `exclude`
    /// (by id alone without start ticks) and the protected ones, then reap those that ended.
    /// Without `children` files it scans `/proc`, at most once in [`FULL_SCAN`] unless
    /// `force_full`.
    pub(crate) fn collect_children(
        &self,
        exclude: &BTreeMap<i32, Option<PyInt>>,
        baseline: &BTreeSet<i32>,
        force_full: bool,
    ) {
        let _held = self.hold();
        let mut all = None;
        let listed = match self.direct_children(None) {
            Some(listed) => self.stats(listed),
            None => {
                let mut tables = self.tables();
                let last = tables.last_full_scan;
                if force_full || last.is_none_or(|last| last.elapsed() >= FULL_SCAN) {
                    tables.last_full_scan = Some(Instant::now());
                    drop(tables);
                    all = self.all_stats();
                }
                all.clone().unwrap_or_default()
            }
        };
        let own = own_id();
        let ours = |(_, stat): &(i32, ProcStat)| is(&stat.ppid, own);
        let children: BTreeMap<i32, ProcStat> = listed.into_iter().filter(ours).collect();
        if !children.is_empty() {
            self.update_foreign_born(&children, all.as_ref());
        }
        for (pid, stat) in &children {
            let excluded = exclude.get(pid).is_some_and(|ticks| {
                let ticks = ticks.as_ref();
                ticks.is_none_or(|ticks| *ticks == stat.start_ticks)
            });
            if !baseline.contains(pid) && !excluded {
                self.record_adopted(*pid, stat);
            }
        }
        self.reap_adopted();
    }

    /// The children of this process now: at the start of a launch, the ones that it did not adopt
    /// for it. Empty when `/proc` cannot be listed.
    pub fn own_children(&self) -> BTreeSet<i32> {
        let own = own_id();
        let all = self.all_stats().unwrap_or_default().into_iter();
        all.filter(|(_, stat)| is(&stat.ppid, own))
            .map(|(pid, _)| pid)
            .collect()
    }

    /// After a kill: reap every zombie that is no child of the `baseline`, until no adopted child
    /// of the group `pgid` or among `others` runs, for at most [`KILL_SETTLE`].
    pub fn reap_killed_children(&self, baseline: &BTreeSet<i32>, pgid: i32, others: &[i32]) {
        let (own, started) = (own_id(), Instant::now());
        loop {
            let Some(all) = self.all_stats() else { return };
            let mut running = false;
            for (pid, stat) in all {
                if baseline.contains(&pid) || !is(&stat.ppid, own) {
                    continue;
                }
                if stat.has_ended() {
                    self.record_adopted(pid, &stat);
                } else if is(&stat.pgrp, pgid) || others.contains(&pid) {
                    running = true;
                }
            }
            self.reap_adopted();
            if !running || started.elapsed() >= KILL_SETTLE {
                return;
            }
            std::thread::sleep(KILL_POLL);
        }
    }

    /// Start the reaper between launches when a child is recorded and none runs. Without a thread
    /// the next sweep reaps.
    fn ensure_idle_reaper(self: &Arc<Self>) {
        let _held = self.hold();
        let id = {
            let mut tables = self.tables();
            if tables.adopted.is_empty() || tables.idle_reaper.is_some() {
                return;
            }
            let id = tables.next_id();
            tables.idle_reaper = Some(id);
            id
        };
        let reaper = Arc::clone(self);
        let thread = std::thread::Builder::new().name(IDLE_REAPER_NAME.to_owned());
        if thread.spawn(move || reaper.idle_reap_loop()).is_err() {
            let mut tables = self.tables();
            tables.idle_reaper = tables.idle_reaper.filter(|running| *running != id);
        }
    }

    /// The end of the loop is decided under the gate: a child recorded meanwhile either keeps it
    /// going or finds no reaper and starts one.
    fn idle_reap_loop(&self) {
        loop {
            {
                let _held = self.hold();
                self.reap_adopted();
                let mut tables = self.tables();
                if tables.adopted.is_empty() || tables.stop_idle_reaper {
                    tables.idle_reaper = None;
                    self.idle.notify_all();
                    return;
                }
            }
            let go_on = |tables: &mut Tables| !tables.stop_idle_reaper;
            drop(
                self.idle
                    .wait_timeout_while(self.tables(), IDLE_REAP, go_on),
            );
        }
    }

    /// Stop the reaper between launches and wait for at most `timeout`: whether none runs. What
    /// is recorded stays recorded.
    pub fn stop_idle_reaper(&self, timeout: Duration) -> bool {
        let mut tables = self.tables();
        let Some(id) = tables.idle_reaper else {
            return true;
        };
        tables.stop_idle_reaper = true;
        self.idle.notify_all();
        let runs = |tables: &mut Tables| tables.idle_reaper == Some(id);
        let waited = self.idle.wait_timeout_while(tables, timeout, runs);
        let (mut tables, _) = waited.unwrap_or_else(PoisonError::into_inner);
        tables.stop_idle_reaper = false;
        tables.idle_reaper != Some(id)
    }
}

/// What the sweeps of one launch leave alone: the children from before it, its worker and its
/// anchor.
///
/// Dropping it runs the last sweep and then starts the reaper between launches if a child is
/// still recorded. That must come after the subreaper was given up, so make this before the
/// [`ChildSubreaper`].
pub struct LaunchChildren {
    reaper: Arc<Reaper>,
    id: u64,
    /// Set once it is known; no sweep runs before.
    pub baseline: Option<BTreeSet<i32>>,
    children: BTreeMap<i32, Option<PyInt>>,
}

impl LaunchChildren {
    pub fn new(reaper: &Arc<Reaper>) -> LaunchChildren {
        LaunchChildren {
            reaper: Arc::clone(reaper),
            id: reaper.tables().next_id(),
            baseline: None,
            children: BTreeMap::new(),
        }
    }

    /// Protect the child `pid`, by its id alone while its start ticks are not known. The caller
    /// holds the gate since before the spawn.
    pub fn add(&mut self, pid: i32, start_ticks: Option<PyInt>) {
        let _held = self.reaper.hold();
        self.children.insert(pid, start_ticks.clone());
        let registered = Registered {
            start_ticks,
            launch: self.id,
        };
        let mut tables = self.reaper.tables();
        tables.launch_children.insert(pid, registered);
    }

    pub fn collect(&self, force_full: bool) {
        if let Some(baseline) = &self.baseline {
            self.reaper
                .collect_children(&self.children, baseline, force_full);
        }
    }
}

impl Drop for LaunchChildren {
    fn drop(&mut self) {
        self.collect(true);
        {
            let _held = self.reaper.hold();
            let mut tables = self.reaper.tables();
            for pid in self.children.keys() {
                let own = |child: &Registered| child.launch == self.id;
                if tables.launch_children.get(pid).is_some_and(own) {
                    tables.launch_children.remove(pid);
                }
            }
        }
        self.reaper.ensure_idle_reaper();
    }
}

/// `None`, which cannot happen, protects every child.
fn own_session() -> Option<PyInt> {
    let session = sys_access::session_of(0).ok()?;
    Some(PyInt::from_i64(session.into()))
}

pub(super) fn own_id() -> i32 {
    std::process::id() as i32
}

/// The kernel's ids all fit.
pub(super) fn id(name: &str) -> Option<i32> {
    let digits = name.bytes().all(|byte| byte.is_ascii_digit());
    name.parse().ok().filter(|_| digits)
}

pub(super) fn is(number: &PyInt, id: i32) -> bool {
    number.to_i64() == Some(id.into())
}
