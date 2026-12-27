//! Tests of `job` that the `c21a-*` parity cases cannot hold: the two runtime roots, a Ctrl-C, and a
//! job of a release without the protocol.

mod target_repo;

use std::fs;
use std::path::Path;

use serde_json::{json, Value as Json};
use workflow_core::pyfmt::digest::sha256_hex;

use target_repo::{Answer, Target, PROTOCOL};

/// Answers `describe` and `reconcile`; the latter with the class of `class.txt`.
const SCRIPT: &str = r#"import json, sys
operation = sys.argv[5]
if operation == "describe":
    names = ("operations", "dispositions", "action_ids", "artifact_kinds", "external_result_kinds",
             "reserved_result_kinds", "error_codes")
    result = {"workflow_release": "2.12.0", "protocol_version": "1.0", "supported_protocol_majors": [1],
              "supported_governing_versions": ["2.2"], "capabilities": {name: [name] for name in names}}
else:
    with open("class.txt", encoding="utf-8") as handle:
        found = handle.read()
    result = {"class": found, "from": None, "to": None, "evidence": {
        "completed_checkpoints": [], "started_checkpoints": [], "recorded_stage": None},
        "invalid_reasons": [], "next": None, "basis": {
            "work_item_id": "wi-1", "state_revision": 1, "state_identity": "sha256:aa", "phase": "PLANNING",
            "head": None, "checkpoints": {}}}
print(json.dumps({"protocol": {"name": "workflow-orchestration", "version": "1.0"},
                  "workflow_release": "2.12.0", "operation": operation, "ok": True, "result": result}))
"#;

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

/// A target at the phase `PLANNING`, whose `reconcile` answers with `class`.
fn target(class: &str) -> Target {
    let target = Target::new();
    target.write(PROTOCOL, SCRIPT);
    target.write("class.txt", class);
    target.record(&json!({
        "schema_version": 1, "workflow_version": "2.12.0", "profile": "runtime",
        "managed": {PROTOCOL: {"sha256": sha256_hex(SCRIPT.as_bytes())}},
    }));
    let item =
        json!({"work_item_id": "wi-1", "phase": "PLANNING", "governing_workflow_version": "2.2"});
    let state =
        json!({"schema_version": 1, "active_work_item_id": null, "work_items": {"wi-1": item}});
    target.write(STATE, state.to_string());
    target.commit("The Workflow");
    target
}

fn record(target: &Target) -> Json {
    let head = target.git(&["rev-parse", "HEAD"]).trim().to_owned();
    json!({
        "job_id": "job-1", "work_item_id": "wi-1", "target_workflow_version": "2.12.0",
        "worker_outcome": "FAILURE",
        "worker": {"stream_diagnosis": {"usage_limit": {"resets_at": 1}}},
        "pre_state": {"phase": "PLANNING", "target_head": head, "tracked_changes": {}},
        "protocol": {
            "decision": {"row": "7"}, "action_id": "implementation.checkpoint",
            "workflow_release": "2.12.0",
            "script_sha256": {PROTOCOL: sha256_hex(SCRIPT.as_bytes())}, "reconcile": null,
        },
        "branch_binding": {"work_item_id": "wi-1", "branch": "main", "pre_step_tip": head},
    })
}

fn ending(target: &Target, record: &Json, outcome: &str, read: &Path, options: Json) -> Answer {
    let args = json!(["ending", target.text(), record, read, outcome]);
    target.call("job.call", args, options)
}

/// A run that only watches writes nothing below the folder of the Controller that it watches.
#[test]
fn the_decision_is_written_below_the_write_root_alone() {
    let target = target("progress");
    let (watched, own) = (target.dir.join("watched"), target.dir.join("own"));
    fs::create_dir(&watched).unwrap();
    let mut job = record(&target);
    for outcome in ["SUCCESS", "INTERRUPTED", "FAILURE"] {
        let done = ending(&target, &job, outcome, &watched, json!({"write_root": own}));
        assert_eq!(done.json()["protocol"]["workflow_release"], "2.12.0");
        let written = fs::read_to_string(own.join("jobs/job-1/decision.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<Json>(&written).unwrap(),
            json!({"row": "7"})
        );
        assert_eq!(fs::read_dir(&watched).unwrap().count(), 0, "{outcome}");
        fs::remove_dir_all(&own).unwrap();
    }
    // A violation of the branch, which also names the watched folder's side.
    job["branch_binding"]["branch"] = json!("milestone/wi-1");
    let done = ending(
        &target,
        &job,
        "SUCCESS",
        &watched,
        json!({"write_root": own}),
    );
    let evidence = &done.json()["reconciliation_evidence"];
    assert_eq!(evidence["code"], "BranchInvariantViolated");
    assert_eq!(fs::read_dir(&watched).unwrap().count(), 0);
}

/// `call` with a Ctrl-C at the first check, then at the second, and so on. Each gives a
/// `KeyboardInterrupt`, until there are no more checks. Returns how many there were.
fn interrupted_at_each_check(call: impl Fn(Json) -> Answer) -> usize {
    for check in 1..100 {
        let answer = call(json!({"interrupt_at": [check]}));
        if !answer.is_interrupted() {
            assert_eq!(answer.tag, "#json", "check {check}: {}", answer.text);
            return check - 1;
        }
    }
    panic!("there is no end of the checks");
}

#[test]
fn a_ctrl_c_ends_every_step_of_an_ending() {
    // Every path through the resolution: the Git facts, the comparison at a usage limit, the branch.
    for (class, outcome) in [("progress", "SUCCESS"), ("no_progress", "FAILURE")] {
        let target = target(class);
        let (job, runtime) = (record(&target), target.dir.join("runtime"));
        let checks =
            interrupted_at_each_check(|options| ending(&target, &job, outcome, &runtime, options));
        assert!(checks >= 5, "{class}: {checks}");
    }
}

#[test]
fn a_ctrl_c_before_the_first_command_writes_no_decision() {
    let target = target("progress");
    let runtime = target.dir.join("runtime");
    let options = json!({"interrupt_at": [1]});
    assert!(ending(&target, &record(&target), "SUCCESS", &runtime, options).is_interrupted());
    assert!(!runtime.exists());
}

/// Git runs in the group of the terminal, so a Ctrl-C ends it too. The pre-state is then not one
/// without a HEAD.
#[test]
fn a_ctrl_c_ends_the_capture_of_the_pre_state() {
    let target = target("progress");
    let capture = |options: Json| {
        let mut options = options;
        options["work_item"] = json!("wi-1");
        target.call(
            "job.call",
            json!(["capture_pre_state", target.text()]),
            options,
        )
    };
    assert_eq!(interrupted_at_each_check(capture), 2);
    // With a Git that fails, each command is followed by another check.
    fs::write(target.root.join(".git/HEAD"), "ref: refs/heads/none\n").unwrap();
    fs::write(target.root.join(".git/index"), "x").unwrap();
    assert_eq!(interrupted_at_each_check(capture), 4);
}

/// A record that a job of Workflow 2.5.1 or 2.6.0 left, or one whose block is no object.
#[test]
fn a_job_without_the_protocol_is_refused() {
    let target = target("progress");
    let runtime = target.dir.join("runtime");
    let mut job = record(&target);
    job["target_workflow_version"] = json!("2.6.0");
    for block in [None, Some(json!(null)), Some(json!([])), Some(json!("x"))] {
        match block {
            None => drop(job.as_object_mut().unwrap().remove("protocol")),
            Some(block) => job["protocol"] = block,
        }
        let (class, message, evidence) =
            ending(&target, &job, "SUCCESS", &runtime, json!({})).refusal();
        assert_eq!(class, "UnsupportedWorkflowVersionError");
        assert!(
            message.contains("launched under Workflow '2.6.0' without"),
            "{message}"
        );
        let expected = json!({
            "root": target.text(), "observed_workflow_version": "2.6.0", "reason": "no_protocol",
        });
        assert_eq!(evidence, expected);
    }
    assert!(!runtime.exists());
}
