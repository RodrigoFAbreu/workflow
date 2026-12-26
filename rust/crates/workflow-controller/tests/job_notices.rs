//! The notices of `job` against a server with SignalHub's rule for a repeated key: the `c21d-*`
//! parity cases have the texts and the keys, and here the server compares the bodies.

#[allow(dead_code)] // the tests of the sender use the rest
mod notify_hub;
mod target_repo;

use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use notify_hub::{Hub, Seen};
use workflow_controller::job;
use workflow_controller::milestone_branch::{events_rel, record_rel, repo_key};
use workflow_controller::notify::{self, Credentials, Notifier, NotifierConfig, Seams};
use workflow_controller::value::{loads, Value};
use workflow_platform::process::Interrupts;

use target_repo::Target;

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

/// The process ended when the server had the notices and their outcomes were not written. The next
/// one sends each again, with the same key and the same body: for a body that differs the server
/// would answer 422, and the outcome would be `duplicate`.
#[test]
fn a_recovered_notice_is_the_same_one_for_the_server() {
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
    let first = told(&hub, &runtime, || job::notify_job_record(&record, None));
    assert_eq!(first.len(), 3);
    assert_eq!(outcomes(&runtime), ["sent"; 3]);

    fs::remove_file(&log).unwrap();
    let recover = || {
        let now = UNIX_EPOCH + Duration::from_secs(1800);
        job::recover_job_notices(std::slice::from_ref(&record), &runtime, root, now);
    };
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
