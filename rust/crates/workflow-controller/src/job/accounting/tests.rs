//! What the `c21c-*` parity cases cannot show of the accounts: threads.

use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Barrier;
use std::thread;
use std::time::Instant;

use serde_json::{json, Value as Json};
use workflow_core::clock::FixedClock;

use super::*;
use crate::job::STATUS_FINISHED;

const NOW: f64 = 1_760_000_000.0;
const LIMIT: Duration = Duration::from_secs(20);

/// A runtime root, removed at the end, with a reservation `t1` of the job `job-1`.
struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wc-job-accounts-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(dir.join("jobs")).unwrap();
        let root = Root(dir);
        let window = json!({"start": 10, "window_resets_at": NOW + 3600.0});
        let part = json!({"amount": 8, "start": 10, "window_resets_at": NOW + 3600.0});
        let reservation = json!({
            "provider": "claude", "role": "implementer", "model": "m", "repository": "/r",
            "run_id": "run-1", "job_id": "job-1", "created_at": NOW, "renewed_at": NOW,
            "expires_at": NOW + 7200.0, "rolled_over": 0, "five_hour": part, "weekly": part,
            "baseline": {"five_hour": window, "weekly": window},
        });
        let shared = json!({
            "version": 2, "readings": {}, "reservations": {"t1": reservation}, "lapsed": {},
            "ledger": [], "settled": {}, "spend": {"run": {}, "repository": {}},
        });
        root.write("usage.json", &shared);
        root
    }

    fn write(&self, name: &str, value: &Json) {
        fs::write(self.0.join(name), value.to_string()).unwrap();
    }

    fn read(&self, name: &str) -> Json {
        serde_json::from_slice(&fs::read(self.0.join(name)).unwrap()).unwrap()
    }

    /// Whether nobody holds the lock of the usage record.
    fn is_unlocked(&self) -> bool {
        let lock = File::open(self.0.join("usage.lock")).unwrap();
        lock.try_lock().is_ok()
    }

    fn renewed_at(&self) -> f64 {
        let renewed = &self.read("usage.json")["reservations"]["t1"]["renewed_at"];
        renewed.as_f64().unwrap()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A clock that counts its readings: the n-th one is `NOW + n`.
fn counting() -> (Arc<AtomicU32>, impl Fn() -> f64 + Send + Sync + 'static) {
    let count = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&count);
    let now = move || NOW + f64::from(counted.fetch_add(1, Ordering::SeqCst) + 1);
    (count, now)
}

#[track_caller]
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < LIMIT, "not in time: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn the_time_of_the_budget_is_the_system_time() {
    let seconds = || {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.unwrap().as_secs_f64()
    };
    let before = seconds();
    let now = usage_now();
    assert!(before <= now && now <= seconds());
}

#[test]
fn the_ticker_holds_no_lock_while_it_waits() {
    let root = Root::new();
    let (count, now) = counting();
    let ticker = UsageTicker::new(&root.0, &string("t1"), &Value::int(12), now).unwrap();
    ticker.start().unwrap();
    wait_until("the first renewal", || root.renewed_at() > NOW);
    // The next renewal is three seconds away.
    wait_until("the lock is free", || root.is_unlocked());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let stopping = Instant::now();
    drop(ticker);
    assert!(stopping.elapsed() < Duration::from_secs(2));
}

/// The end of a job is charged after the ticker stopped, so no renewal comes in between.
#[test]
fn the_owner_waits_for_a_renewal_that_is_under_way() {
    let root = Root::new();
    let (count, now) = counting();
    let held = runtime::usage_lock(&root.0).unwrap();
    let ticker = UsageTicker::new(&root.0, &string("t1"), &Value::Float(0.004), now).unwrap();
    ticker.start().unwrap();
    wait_until("a renewal begins", || count.load(Ordering::SeqCst) == 1);
    let stopping = thread::spawn(move || drop(ticker));
    thread::sleep(Duration::from_millis(50));
    assert!(!stopping.is_finished());
    assert_eq!(root.renewed_at(), NOW);
    drop(held);
    stopping.join().unwrap();
    assert_eq!(root.renewed_at(), NOW + 1.0);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_ticker_that_never_started_ends_at_once() {
    let root = Root::new();
    let (count, now) = counting();
    drop(UsageTicker::new(&root.0, &string("t1"), &Value::Float(0.004), now).unwrap());
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[test]
fn a_renewal_that_panics_is_an_event_and_the_next_one_comes() {
    let root = Root::new();
    let first = AtomicBool::new(true);
    let now = move || {
        assert!(!first.swap(false, Ordering::SeqCst), "no time");
        NOW + 5.0
    };
    let ticker = UsageTicker::new(&root.0, &string("t1"), &Value::Float(0.004), now).unwrap();
    ticker.start().unwrap();
    wait_until("the next renewal", || root.renewed_at() > NOW);
    drop(ticker);
    let events = fs::read_to_string(root.0.join(usage::EVENTS_FILE)).unwrap();
    let events: Vec<Json> = events
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "usage_renew_failed");
    assert_eq!(events[0]["token"], "t1");
    assert_eq!(events[0]["reason"], "panic: no time");
}

/// The Controller of the job, a sweep of another one and a `resume` meet at the same job.
#[test]
fn a_job_is_charged_once_whoever_comes_first() {
    for _ in 0..20 {
        let root = Root::new();
        let block = json!({
            "token": "t1", "accounting": "pending", "five_hour_end": 15,
            "end_window_resets_at": NOW + 3600.0, "five_hour_start": 10,
        });
        let record = json!({
            "job_id": "job-1", "status": STATUS_FINISHED, "event_seq": 4, "usage": block,
        });
        root.write("jobs/job-1.json", &record);
        let start = Barrier::new(6);
        thread::scope(|scope| {
            for n in 0..6 {
                let (root, start) = (&root, &start);
                scope.spawn(move || {
                    let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
                    let accounts = Accounts {
                        runtime_root: &root.0,
                        now: &|| NOW + 1.0,
                        clock: &clock,
                    };
                    let record = read_job_record(&root.0.join("jobs/job-1.json")).unwrap();
                    start.wait();
                    let readings = EndReadings::OF_THE_RECORD;
                    match n % 3 {
                        0 => drop(accounts.settle(false).unwrap()),
                        1 => drop(accounts.dispatch(vec![record], false).unwrap()),
                        _ => drop(
                            accounts
                                .account(record, readings, &TERMINAL_STATUSES)
                                .unwrap(),
                        ),
                    }
                });
            }
        });
        let shared = root.read("usage.json");
        assert_eq!(shared["ledger"].as_array().unwrap().len(), 1);
        assert_eq!(shared["ledger"][0]["charged"], 5.0);
        assert_eq!(shared["spend"]["run"]["claude"]["run-1"]["charged"], 5.0);
        assert_eq!(shared["reservations"], json!({}));
        let block = &root.read("jobs/job-1.json")["usage"];
        assert_eq!(block["accounting"], "done");
    }
}
