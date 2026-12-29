//! The notices of `job` against a server with SignalHub's rule for a repeated key: the `c21d-*`
//! parity cases have the texts and the keys, and here the server compares the bodies.

#[allow(dead_code)] // the tests of the sender use the rest
mod notify_hub;
mod target_repo;

use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use notify_hub::{Hub, Seen};
use workflow_controller::evidence::STATE_REL_PATH;
use workflow_controller::job;
use workflow_controller::milestone_branch::{events_rel, record_rel, repo_key};
use workflow_controller::notify::{self, Credentials, Notifier, NotifierConfig, Seams};
use workflow_controller::value::{loads, Value};
use workflow_platform::process::Interrupts;

use target_repo::Target;

/// A process has one notifier: the tests take turns.
static TURN: Mutex<()> = Mutex::new(());

/// Installs the notifier of a new process and returns the requests that `tell` made.
fn told(hub: &Hub, runtime: &Path, tell: impl FnOnce()) -> Vec<Seen> {
    let credentials = Credentials {
        url: Some(hub.url.clone()),
        key: Some("made-up-key-of-the-tests".to_owned()),
        ..Credentials::default()
    };
    let config = NotifierConfig::default();
    notify::install(Notifier::new(
        config,
        runtime,
        credentials,
        Seams::default(),
    ));
    notify::note_run_opened("run-1");
    tell();
    assert!(notify::flush(None, false, &Interrupts::never()));
    notify::uninstall();
    hub.take()
}

/// The outcomes in the log of `run-1`.
fn outcomes(runtime: &Path) -> Vec<String> {
    let log = fs::read_to_string(runtime.join("runs/run-1/notifications.jsonl")).unwrap();
    let status = |line: &str| match loads(line).unwrap().get("status") {
        Some(Value::Str(status)) => status.clone(),
        other => panic!("{other:?}"),
    };
    let all = log.lines().map(status);
    all.filter(|status| status != "notifier_active").collect()
}

/// Records and commits, or only records, that the milestone of `wi-1` is complete.
fn complete(target: &Target, is_committed: bool) {
    let path = target.root.join(STATE_REL_PATH);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let state = r#"{"work_items": {"wi-1": {"phase": "MILESTONE_COMPLETE"}}}"#;
    fs::write(path, state).unwrap();
    if is_committed {
        target.commit("complete");
    }
}

/// Only a text names the folder of a run.
#[test]
fn the_outcome_for_a_run_id_that_names_no_run_is_in_the_log_of_no_run() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    for id in ["5", r#""../jobs/plain""#] {
        outcome_in_the_log_of_no_run(id);
    }
}

fn outcome_in_the_log_of_no_run(id: &str) {
    let (target, hub) = (Target::new(), Hub::new());
    let runtime = target.dir.join("runtime");
    let record = format!(
        r#"{{"job_id": "job-1", "run_id": {id}, "status": "FINISHED", "work_item_id": "wi-1",
            "selected_action": {{"command": "/satisfy-gate wi-1"}}, "target_repo": "{}",
            "observed_phase_before": "A", "observed_phase_after": "B"}}"#,
        target.text()
    );
    let record = loads(&record).unwrap();
    let seen = told(&hub, &runtime, || {
        job::notify_job_record(&record, Some("run-1"))
    });
    assert!(!seen.is_empty());
    assert!(!runtime.join("runs/5").exists() && !runtime.join("jobs/plain").exists());
    let log = fs::read_to_string(runtime.join("notifications.jsonl")).unwrap();
    let is_told = |seen: &Seen| log.contains(&seen.headers["idempotency-key"]);
    assert!(seen.iter().all(is_told), "{log}");
}

/// The process ended when the server had the notices and their outcomes were not written. The next
/// one sends each again, with the same key and the same body: for a body that differs the server
/// would answer 422, and the outcome would be `duplicate`.
#[test]
fn a_recovered_notice_is_the_same_one_for_the_server() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let (target, hub) = (Target::new(), Hub::new());
    let (root, runtime) = (target.root.as_path(), target.dir.join("runtime"));
    let log = runtime.join("runs/run-1/notifications.jsonl");
    let record = format!(
        r#"{{"job_id": "job-1", "run_id": "run-1", "status": "FINISHED", "work_item_id": "wi-1",
            "selected_action": {{"command": "/satisfy-gate wi-1"}}, "target_repo": "{}",
            "observed_phase_before": "A", "observed_phase_after": "MILESTONE_COMPLETE",
            "updated_at": "1970-01-01T00:00:00Z"}}"#,
        target.text()
    );
    let record = loads(&record).unwrap();
    // The milestone is accepted when its state is committed, and not before.
    complete(&target, false);
    let early = told(&hub, &runtime, || job::notify_job_record(&record, None));
    assert_eq!(early.len(), 2);
    assert!(!early
        .iter()
        .any(|seen| seen.body.contains("milestone_accepted")));
    let recover = || {
        let now = UNIX_EPOCH + Duration::from_secs(1800);
        job::recover_job_notices(std::slice::from_ref(&record), &runtime, root, now);
    };
    assert!(told(&hub, &runtime, recover).is_empty());
    complete(&target, true);
    let late = told(&hub, &runtime, recover);
    assert_eq!(late.len(), 1);
    assert!(late[0].body.contains("milestone_accepted"));

    fs::remove_file(&log).unwrap();
    let first = told(&hub, &runtime, || job::notify_job_record(&record, None));
    assert_eq!(first.len(), 3);
    assert_eq!(outcomes(&runtime), ["sent"; 3]);

    fs::remove_file(&log).unwrap();
    let again = told(&hub, &runtime, recover);
    let keys = |seen: &[Seen]| -> Vec<(String, String)> {
        let key = |seen: &Seen| (seen.headers["idempotency-key"].clone(), seen.body.clone());
        seen.iter().map(key).collect()
    };
    assert_eq!(keys(&again), keys(&first));
    assert_eq!(outcomes(&runtime), ["sent"; 3]);
    assert!(told(&hub, &runtime, recover).is_empty());

    let common = root.join(".git");
    let key = repo_key(&common).unwrap();
    let binding = r#"{"schema_version": 1, "state": "MERGED", "work_item_id": "wi-1",
        "branch": "b", "trunk": "main", "binding_generation": 1,
        "pr": {"number": 5, "url": "https://example.test/5"}}"#;
    let merged = r#"{"event": "merged", "at": "2026-01-02T03:04:05Z", "binding_generation": 1}"#;
    let events = runtime.join(events_rel(&key, "wi-1"));
    fs::create_dir_all(events.parent().unwrap()).unwrap();
    fs::write(runtime.join(record_rel(&key, "wi-1")), binding).unwrap();
    fs::write(events, merged).unwrap();
    fs::remove_file(&log).unwrap();
    let since = "2026-01-02T03:04:05Z";
    let first = told(&hub, &runtime, || {
        job::notify_merge_events(root, &runtime, since, &["merged"], Some("run-1"));
    });
    let again = told(&hub, &runtime, || {
        job::recover_merge_notices(root, &runtime, Some("run-1"));
    });
    assert_eq!(first.len(), 1);
    assert_eq!(keys(&again), keys(&first));
    assert_eq!(outcomes(&runtime), ["sent"; 2]);
}
