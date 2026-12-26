//! `ReapingSweepTest`, `ReapingPredicateTest`, `ForeignBornTest` and `IdleReaperTest` of
//! `tests/test_worker.py`, each over a table of its own. The parity cases `c13b-reaping-*` compare
//! sequences of sweeps, and `tests/worker_children.rs` reaps real processes.

use std::sync::mpsc;

use super::*;
use crate::value::Value;
use crate::worker::fake_proc::{runs_as_root, FakeProc, Process, BASE, OTHER_SESSION};
use crate::worker::{Ownership, ProcessContext, WorkerProcess};

fn ticks(n: i64) -> PyInt {
    PyInt::from_i64(n)
}

fn table(items: &[(i32, i64)]) -> BTreeMap<i32, PyInt> {
    items.iter().map(|(pid, n)| (*pid, ticks(*n))).collect()
}

fn adopted(fake: &FakeProc) -> BTreeMap<i32, PyInt> {
    fake.reaper.tables().adopted.clone()
}

fn foreign_born(fake: &FakeProc) -> BTreeMap<i32, PyInt> {
    fake.reaper.tables().foreign_born.clone()
}

fn plant(fake: &FakeProc, pid: i32, start_ticks: i64) {
    let mut tables = fake.reaper.tables();
    tables.adopted.insert(pid, ticks(start_ticks));
}

fn sweep(fake: &FakeProc) {
    sweep_without(fake, &[], &[]);
}

fn sweep_without(fake: &FakeProc, exclude: &[(i32, Option<i64>)], baseline: &[i32]) {
    let exclude = exclude.iter().map(|(pid, n)| (*pid, n.map(ticks)));
    let baseline = baseline.iter().copied().collect();
    fake.reaper
        .collect_children(&exclude.collect(), &baseline, false);
}

/// `exclude_from_reaping` for a child that runs already.
fn excluding<R>(fake: &FakeProc, pid: i32, body: impl FnOnce() -> R) -> R {
    let spawn = || Ok::<_, std::convert::Infallible>(pid);
    let Ok(out) = fake
        .reaper
        .exclude_from_reaping(spawn, |pid| *pid, |_| body());
    out
}

fn launch(fake: &FakeProc) -> LaunchChildren {
    let mut launch = LaunchChildren::new(&fake.reaper);
    launch.baseline = Some(BTreeSet::new());
    launch
}

fn registered(fake: &FakeProc) -> Vec<(i32, Option<PyInt>)> {
    let tables = fake.reaper.tables();
    let children = tables.launch_children.iter();
    children.map(|(p, c)| (*p, c.start_ticks.clone())).collect()
}

// ---- ReapingSweepTest ----

#[test]
fn test_children_of_every_thread_are_recorded_and_a_zombie_is_reaped() {
    let mut fake = FakeProc::new();
    let first = fake.child(BASE + 1, "Z");
    let second = fake.child(BASE + 2, "S");
    let own = own_id();
    fake.threads = BTreeMap::from([(own, vec![first]), (own + 1, vec![second])]);
    fake.write_children(own, own, &[first]);
    fake.write_children(own, own + 1, &[second]);
    fake.end(first);
    sweep(&fake);
    assert_eq!(adopted(&fake), table(&[(second, 500)]));
    assert_eq!(fake.waited(), [first, second]);
}

#[test]
fn test_the_worker_anchor_baseline_and_every_exclusion_are_never_recorded() {
    let mut fake = FakeProc::new();
    let [worker, anchor, old, other_launch, excluded] =
        [1, 2, 3, 5, 6].map(|n| fake.child(BASE + n, "Z"));
    fake.child_in(BASE + 4, "Z", fake.session, 500);
    let mut other = launch(&fake);
    other.add(other_launch, Some(ticks(500)));
    excluding(&fake, excluded, || {
        sweep_without(&fake, &[(worker, Some(500)), (anchor, None)], &[old]);
    });
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

#[test]
fn test_a_final_sweep_leaves_the_exclusions_of_a_launch_that_reused_its_pids() {
    let mut fake = FakeProc::new();
    let (reused_anchor, reused_worker) = (BASE + 1, BASE + 2);
    let (mut a, mut b) = (launch(&fake), launch(&fake));
    a.add(reused_worker, None);
    a.add(reused_worker, Some(ticks(400)));
    a.add(reused_anchor, None);
    b.add(fake.child(reused_anchor, "Z"), None); // The worker of b ended; b waits for it.
    b.add(fake.child(reused_worker, "S"), None); // The anchor of b.
    drop(a);
    let both = [(reused_anchor, None), (reused_worker, None)];
    assert_eq!(registered(&fake), both);
    b.add(reused_anchor, Some(ticks(500)));
    sweep(&fake);
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
    drop(b);
    assert_eq!(registered(&fake), []);
}

#[test]
fn test_the_worker_pid_with_unknown_start_ticks_is_never_recorded() {
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "Z");
    sweep_without(&fake, &[(pid, None)], &[]);
    assert_eq!(adopted(&fake), table(&[]));
    // Another start: the id was given to another process.
    sweep_without(&fake, &[(pid, Some(499))], &[]);
    assert_eq!(fake.waited(), [pid]);
}

#[test]
fn test_an_unreadable_stat_is_skipped_until_it_can_be_read() {
    if runs_as_root() {
        return;
    }
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "S");
    fake.mode(&format!("{pid}/stat"), 0);
    sweep(&fake);
    assert_eq!(adopted(&fake), table(&[]));
    fake.mode(&format!("{pid}/stat"), 0o600);
    sweep(&fake);
    assert_eq!(adopted(&fake), table(&[(pid, 500)]));
}

#[test]
fn test_exclude_from_reaping_nests_and_removes_its_entry() {
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "Z");
    let count = || fake.reaper.tables().excluded.get(&pid).copied();
    excluding(&fake, pid, || {
        excluding(&fake, pid, || assert_eq!(count(), Some(2)));
        assert_eq!(count(), Some(1));
        sweep(&fake);
        assert_eq!(adopted(&fake), table(&[]));
    });
    assert_eq!(count(), None);
    sweep(&fake);
    assert_eq!(fake.waited(), [pid]);
}

#[test]
fn an_exclusion_ends_with_a_panic_and_a_failed_spawn_leaves_none() {
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "Z");
    let failed = fake
        .reaper
        .exclude_from_reaping(|| Err::<i32, _>("no"), |pid| *pid, |_| ());
    assert_eq!(failed, Err("no"));
    let body = || excluding(&fake, pid, || std::panic::resume_unwind(Box::new(())));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
    assert!(panicked.is_err());
    assert!(fake.reaper.tables().excluded.is_empty());
    let other = Arc::clone(&fake.reaper);
    std::thread::spawn(move || drop(other.hold()))
        .join()
        .unwrap();
}

#[test]
fn test_without_children_files_the_full_scan_is_used_and_rate_limited() {
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "S");
    std::fs::remove_dir_all(fake.root.join(own_id().to_string())).unwrap();
    assert_eq!(fake.reaper.direct_children(None), None);
    sweep(&fake);
    assert_eq!(adopted(&fake), table(&[(pid, 500)]));
    let first = fake.reaper.tables().last_full_scan.unwrap();

    let second = BASE + 2;
    let late = Process {
        state: "S",
        ppid: own_id(),
        pgrp: second,
        session: OTHER_SESSION,
        start_ticks: 500,
    };
    fake.process(second, late);
    // The clock of a loaded machine may jump, so the last scan is far ahead.
    let ahead = first.checked_add(Duration::from_secs(3600));
    fake.reaper.tables().last_full_scan = ahead;
    sweep(&fake);
    assert_eq!(adopted(&fake), table(&[(pid, 500)]), "a second full scan");
    let none = BTreeMap::new();
    fake.reaper.collect_children(&none, &BTreeSet::new(), true);
    assert_eq!(adopted(&fake), table(&[(pid, 500), (second, 500)]));

    fake.reaper.tables().last_full_scan = first.checked_sub(FULL_SCAN);
    sweep(&fake);
    let last = fake.reaper.tables().last_full_scan;
    assert!(last.unwrap() > first, "no full scan after the interval");
}

// ---- ReapingPredicateTest ----

/// A child of our session, one of another launch and one that is excluded, all in `state`.
fn protected(fake: &mut FakeProc, state: &'static str) -> [i32; 3] {
    let own = fake.child_in(BASE + 1, state, fake.session, 500);
    let [other_launch, excluded] = [2, 3].map(|n| fake.child(BASE + n, state));
    let mut tables = fake.reaper.tables();
    let child = Registered {
        start_ticks: Some(ticks(500)),
        launch: 0,
    };
    tables.launch_children.insert(other_launch, child);
    tables.excluded.insert(excluded, 1);
    [own, other_launch, excluded]
}

#[test]
fn test_the_ownership_scan_records_none_of_them() {
    let mut fake = FakeProc::new();
    protected(&mut fake, "S");
    let worker = WorkerProcess {
        pid: BASE + 99,
        pgid: Some(BASE + 99),
        start_ticks: Some(ticks(1)),
        context: ProcessContext::default(),
    };
    let mut ownership = Ownership::new("c13b-no-tag", &worker, None, BTreeSet::new(), true);
    ownership.scan(&fake.reaper);
    let entries = ownership.entries();
    let adopted_by_us = Value::Str("adopted".to_owned());
    assert_eq!(entries.len(), 3); // They are still owned.
    assert!(entries.iter().all(|e| e.source == adopted_by_us));
    assert_eq!(adopted(&fake), table(&[]));
    fake.reaper.reap_adopted();
    assert!(fake.waited().is_empty());
}

#[test]
fn test_the_killed_children_reaper_records_none_of_them() {
    let mut fake = FakeProc::new();
    protected(&mut fake, "Z");
    let none = BTreeSet::new();
    fake.reaper.reap_killed_children(&none, BASE + 99, &[]);
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

#[test]
fn test_a_planted_record_that_is_excluded_is_dropped_without_a_waitpid() {
    let mut fake = FakeProc::new();
    for pid in protected(&mut fake, "Z") {
        plant(&fake, pid, 500);
    }
    fake.reaper.reap_adopted();
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

#[test]
fn test_a_record_made_before_its_registration_is_dropped_once_registered() {
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "Z");
    plant(&fake, pid, 500);
    excluding(&fake, pid, || fake.reaper.reap_adopted());
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

#[test]
fn test_a_record_whose_pid_now_names_another_process_is_dropped() {
    let mut fake = FakeProc::new();
    let pid = fake.child_in(BASE + 1, "Z", OTHER_SESSION, 501);
    plant(&fake, pid, 500);
    plant(&fake, BASE + 2, 500); // It is gone.
    fake.reaper.reap_adopted();
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

#[test]
fn a_child_that_somebody_else_reaped_leaves_the_table() {
    let mut fake = FakeProc::new();
    let pid = fake.child(BASE + 1, "Z");
    let reap = |errno| move |_| Err(io::Error::from_raw_os_error(errno));
    for (errno, stays) in [(ECHILD, false), (22, true)] {
        let reaper = Reaper::new(&fake.root, Box::new(reap(errno)));
        reaper.collect_children(&BTreeMap::new(), &BTreeSet::new(), false);
        assert_eq!(reaper.tables().adopted.contains_key(&pid), stays);
    }
}

// ---- ForeignBornTest ----

#[test]
fn test_a_same_session_child_never_seen_as_a_descendant_is_left_alone() {
    let mut fake = FakeProc::new();
    let pid = fake.child_in(BASE + 1, "Z", fake.session, 500);
    sweep(&fake);
    plant(&fake, pid, 500);
    fake.reaper.reap_adopted();
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

/// A running child of our session with a child of its own, which a sweep has seen.
fn grandchild(fake: &mut FakeProc) -> (i32, i32) {
    let parent = fake.child_in(BASE + 1, "S", fake.session, 500);
    let grandchild = fake.descendant(parent, BASE + 2, parent, fake.session);
    sweep(fake);
    assert_eq!(foreign_born(fake), table(&[(grandchild, 700)]));
    assert_eq!(adopted(fake), table(&[]));
    (parent, grandchild)
}

#[test]
fn test_one_seen_as_a_descendant_is_recorded_and_reaped_once_reparented() {
    let mut fake = FakeProc::new();
    let (parent, grandchild) = grandchild(&mut fake);
    fake.gone(parent);
    fake.child_in(grandchild, "Z", fake.session, 700);
    fake.end(grandchild);
    sweep(&fake);
    assert_eq!(fake.waited(), [grandchild]);
    assert_eq!(adopted(&fake), table(&[]));
    assert_eq!(foreign_born(&fake), table(&[]));
}

#[test]
fn test_a_reused_pid_does_not_inherit_the_entry() {
    let mut fake = FakeProc::new();
    let (parent, grandchild) = grandchild(&mut fake);
    fake.gone(parent);
    fake.child_in(grandchild, "Z", fake.session, 701);
    sweep(&fake);
    assert_eq!(foreign_born(&fake), table(&[]));
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().is_empty());
}

#[test]
fn test_the_walk_does_not_descend_into_a_setsid_descendant() {
    let mut fake = FakeProc::new();
    let parent = fake.child_in(BASE + 1, "S", fake.session, 500);
    let escaped = fake.descendant(parent, BASE + 2, parent, OTHER_SESSION);
    fake.descendant(escaped, BASE + 3, escaped, fake.session);
    sweep(&fake);
    assert_eq!(foreign_born(&fake), table(&[]));
}

#[test]
fn test_a_listed_pid_reused_by_a_child_of_this_process_is_not_admitted() {
    let mut fake = FakeProc::new();
    let parent = fake.child_in(BASE + 1, "S", fake.session, 500);
    let reused = fake.descendant(parent, BASE + 2, own_id(), fake.session);
    sweep(&fake);
    assert_eq!(foreign_born(&fake), table(&[]));
    plant(&fake, reused, 700);
    fake.reaper.reap_adopted();
    assert!(fake.waited().is_empty());
    fake.descendant(parent, reused, parent, fake.session);
    sweep(&fake);
    assert_eq!(foreign_born(&fake), table(&[(reused, 700)]));
}

#[test]
fn test_the_pruning_pass_drops_gone_and_reused_entries_and_keeps_unreadable_ones() {
    let mut fake = FakeProc::new();
    let known = table(&[(BASE + 1, 700), (BASE + 2, 700), (BASE + 3, 700)]);
    fake.reaper.tables().foreign_born = known;
    for (pid, start_ticks) in [(BASE + 2, 701), (BASE + 3, 700)] {
        let process = Process {
            state: "S",
            ppid: 1,
            pgrp: 1,
            session: fake.session,
            start_ticks,
        };
        fake.process(pid, process);
    }
    fake.child_in(BASE + 9, "S", fake.session, 500); // Without a child no sweep looks.
    if !runs_as_root() {
        fake.mode(&format!("{}/stat", BASE + 3), 0);
    }
    sweep(&fake);
    assert_eq!(foreign_born(&fake), table(&[(BASE + 3, 700)]));
}

// ---- IdleReaperTest ----

const LONG: Duration = Duration::from_secs(20);

fn idle_reaper(fake: &FakeProc) -> Option<u64> {
    fake.reaper.tables().idle_reaper
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < LONG, "not in time: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn test_it_starts_only_while_something_is_recorded_and_ends_once_nothing_is() {
    let mut fake = FakeProc::new();
    drop(launch(&fake));
    assert_eq!(idle_reaper(&fake), None);
    let pid = fake.child(BASE + 1, "S");
    drop(launch(&fake));
    assert_eq!(adopted(&fake), table(&[(pid, 500)]));
    let running = idle_reaper(&fake);
    assert!(running.is_some());
    fake.reaper.ensure_idle_reaper();
    drop(launch(&fake));
    assert_eq!(idle_reaper(&fake), running, "a second reaper started");
    fake.end(pid);
    wait_until("the reaper's end", || idle_reaper(&fake).is_none());
    assert_eq!(adopted(&fake), table(&[]));
    assert!(fake.waited().iter().all(|waited| *waited == pid));
}

#[test]
fn test_a_sweep_during_the_reapers_exit_iteration_starts_a_new_reaper() {
    // The wait that empties the table blocks, so the reaper keeps the gate in its last round.
    let (in_exit, exits) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let mut fake = FakeProc::with(move |pid| {
        if pid == BASE + 1 {
            in_exit.send(()).unwrap();
            let _ = locked(&released).recv_timeout(LONG);
        }
    });
    let first = fake.child(BASE + 1, "Z");
    fake.end(first);
    plant(&fake, first, 500);
    fake.reaper.ensure_idle_reaper();
    let old = idle_reaper(&fake);
    exits.recv_timeout(LONG).unwrap();

    fake.gone(first);
    let second = fake.child(BASE + 2, "S");
    let last_sweep = launch(&fake);
    let sweeper = std::thread::spawn(move || drop(last_sweep));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!sweeper.is_finished(), "the sweep did not wait");
    release.send(()).unwrap();
    sweeper.join().unwrap();
    assert_eq!(adopted(&fake), table(&[(second, 500)]));
    let new = idle_reaper(&fake);
    assert!(new.is_some() && new != old, "a child without a reaper");
    fake.end(second);
    wait_until("the reaper's end", || idle_reaper(&fake).is_none());
}

#[test]
fn test_a_sweep_before_the_exit_iteration_keeps_the_running_reaper() {
    let mut fake = FakeProc::new();
    let first = fake.child(BASE + 1, "S");
    plant(&fake, first, 500);
    fake.reaper.ensure_idle_reaper();
    let running = idle_reaper(&fake);
    let second = fake.child(BASE + 2, "S");
    drop(launch(&fake));
    assert_eq!(adopted(&fake), table(&[(first, 500), (second, 500)]));
    fake.end(first);
    wait_until("the first child", || !adopted(&fake).contains_key(&first));
    assert_eq!(idle_reaper(&fake), running);
    fake.end(second);
    wait_until("the reaper's end", || idle_reaper(&fake).is_none());
}

#[test]
fn the_idle_reaper_stops_when_asked_and_leaves_the_records() {
    let mut fake = FakeProc::new();
    assert!(fake.reaper.stop_idle_reaper(Duration::ZERO));
    let pid = fake.child(BASE + 1, "S");
    drop(launch(&fake));
    assert!(fake.reaper.stop_idle_reaper(LONG));
    assert_eq!(idle_reaper(&fake), None);
    assert_eq!(adopted(&fake), table(&[(pid, 500)]));
    // It can run again.
    fake.reaper.ensure_idle_reaper();
    let waits = fake.waited().len();
    wait_until("two more rounds", || fake.waited().len() > waits + 1);
    assert!(fake.reaper.stop_idle_reaper(LONG));
}

// ---- the gate ----

#[test]
fn the_gate_is_taken_again_by_its_thread_and_keeps_others_out() {
    let fake = FakeProc::new();
    let reaper = Arc::clone(&fake.reaper);
    let (done, finished) = mpsc::channel();
    let outer = fake.reaper.hold();
    let inner = fake.reaper.hold();
    let other = std::thread::spawn(move || {
        let _held = reaper.hold();
        done.send(()).unwrap();
    });
    let short = Duration::from_millis(100);
    assert!(finished.recv_timeout(short).is_err());
    drop(inner);
    assert!(finished.recv_timeout(short).is_err());
    drop(outer);
    finished.recv_timeout(LONG).unwrap();
    other.join().unwrap();
}
