//! Tests of the job records of `job` that the `c21b-*` parity cases cannot hold: new ids, a reader
//! beside a run, a Ctrl-C, and a value that is no JSON.

mod target_repo;

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value as Json};
use workflow_controller::identity::ControllerIdentity;
use workflow_controller::job::{self, RunRecord, RunStart};
use workflow_controller::runtime;
use workflow_controller::value::{Temporal, Value};
use workflow_core::clock::FixedClock;

use target_repo::Target;

const STAMP: &str = "2026-01-02T03:04:05Z";

fn clock() -> FixedClock {
    FixedClock::from_stamp(STAMP).unwrap()
}

fn identity() -> ControllerIdentity {
    ControllerIdentity {
        generation: None,
        source_root: "/source".into(),
        origin_source_root: None,
        source_kind: "snapshot".to_owned(),
        source_commit: None,
        tree_digest: None,
        generation_source: None,
        pinned_at: STAMP.to_owned(),
        runtime_kind: "source".to_owned(),
        version: "1.35.1".to_owned(),
        build: None,
        runtime_reason: None,
    }
}

fn read(path: &Path) -> Json {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn a_new_id_is_the_time_and_eight_random_digits() {
    let ids = [(); 2].map(|()| job::new_job_id(&clock()).unwrap());
    assert_ne!(ids[0], ids[1]);
    for id in ids {
        let random = id.strip_prefix("20260102T030405Z-").unwrap();
        assert_eq!(random.len(), 8);
        assert!(random.bytes().all(|b| b"0123456789abcdef".contains(&b)));
    }
}

/// `status` and `follow` read the record of a run that another process writes.
#[test]
fn a_reader_beside_the_run_always_finds_a_whole_record() {
    let target = Target::new();
    let (root, clock, identity) = (&target.dir, clock(), identity());
    let start = RunStart {
        command: "run",
        target_repo: target.text(),
        max_steps: &Value::Int("20".to_owned()),
        identity: &identity,
    };
    let mut run = RunRecord::open(root, "run-1".to_owned(), &start, &clock);
    let (path, done) = (root.join("runs/run-1.json"), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut last = 0;
            while !done.load(Ordering::Relaxed) {
                let record = read(&path);
                assert_eq!(record["controller_process"]["pid"], std::process::id());
                let jobs = record["job_ids"].as_array().unwrap().len();
                assert!(jobs >= last, "{jobs} after {last}");
                last = jobs;
            }
        });
        for number in 0..40 {
            let id = format!("job-{number}");
            run.job_started(&id);
            run.job_ended(&id, "FINISHED");
        }
        done.store(true, Ordering::Relaxed);
        reader.join().unwrap();
    });
    // The run is dropped without an end, as when its process is killed.
    drop(run);
    let record = read(&path);
    assert_eq!(record["state"], "running");
    assert_eq!(record["job_ids"].as_array().unwrap().len(), 40);
    let log = fs::read_to_string(root.join("runs/run-1/events.jsonl")).unwrap();
    let numbers = log.lines().map(|line| {
        let line: Json = serde_json::from_str(line).unwrap();
        line["seq"].as_u64().unwrap()
    });
    assert!(numbers.eq(1..=81));
}

/// A Ctrl-C while the state before the gate is read leaves no record, and the run without a job.
#[test]
fn a_ctrl_c_before_the_record_of_a_gate_leaves_none() {
    let target = Target::new();
    let state = json!({"schema_version": 1, "active_work_item_id": null, "work_items": {}});
    target.write("docs/ai-workflow/WORKFLOW_STATE.json", state.to_string());
    let runtime = target.dir.join("runtime");
    let given = json!({
        "root": target.text(), "runtime_root": runtime, "workflow_version": "2.12.0",
        "job_id": "job-1", "run": {"run_id": "run-1", "command": "run"},
        "identity": {"runtime_kind": "source", "version": "1.35.1"},
        "gate": {"code": "dirty_tree", "message": "Look."},
    });
    let args = json!(["branch_gate", given]);
    let stopped = target.call("jobrecord.call", args.clone(), json!({"interrupt_at": [1]}));
    assert!(stopped.is_interrupted(), "{stopped:?}");
    assert!(!runtime.join("jobs").exists());
    let run = read(&runtime.join("runs/run-1.json"));
    assert_eq!(
        (&run["state"], &run["job_ids"]),
        (&json!("running"), &json!([]))
    );

    target.call("jobrecord.call", args, json!({}));
    assert_eq!(read(&runtime.join("jobs/job-1.json"))["event_seq"], 1);
}

#[test]
fn a_value_that_is_no_json_is_refused_before_the_file_is_touched() {
    let target = Target::new();
    let date = Value::Temporal(Temporal::Date {
        year: 2026,
        month: 1,
        day: 2,
    });
    let line = Value::Dict(vec![("detail".to_owned(), date)]);
    let refused = runtime::append_jsonl(&target.dir, "jobs/job-1/events.jsonl", &line);
    assert_eq!(refused.unwrap_err().class_name(), "TypeError");
    assert!(!target.dir.join("jobs").exists());
}
