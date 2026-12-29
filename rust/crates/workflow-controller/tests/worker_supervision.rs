//! Real workers under supervision: turns, background tasks, wakeups, command brackets, and the
//! processes that a worker leaves behind. A test with a `test_` name mirrors the Python test of
//! that name. The parity cases `c13c-*` compare the same rules second by second.

#[macro_use]
mod namespace;
mod fake_worker;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use workflow_controller::anchor;
use workflow_controller::pynum::Num;
use workflow_controller::worker::{
    launch, reaper, Launch, AMBIGUOUS, FAILURE, INTERRUPTED, OWNED_PROCESS_SAMPLE, SUCCESS,
};
use workflow_core::sys_access::{self, Signal};
use workflow_platform::process::start_launcher_if_asked;

use fake_worker::*;
use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    test_a_background_task_keeps_the_worker_waiting_until_its_completion_turn,
    test_a_monitor_runs_one_turn_per_tick_and_one_at_its_end,
    test_a_wakeup_whose_fire_turn_stops_it_settles_by_the_stop_with_no_anomaly,
    test_a_fallback_wakeup_cancelled_from_the_fire_turn_counts_one,
    test_a_matched_wakeup_with_no_stop_settles_after_the_window,
    test_a_fallback_wakeup_cancelled_before_the_final_turn_ends_the_session_promptly,
    test_without_the_stop_the_worker_waits_for_the_wakeup,
    test_an_anchor_killed_while_waiting_is_stdin_closed_while_waiting,
    test_an_overdue_wakeup_ends_the_session_as_not_delivered,
    test_a_fire_does_not_end_the_session_before_its_completed,
    test_an_unterminated_bracket_is_declared_and_flushed_with_ending,
    test_a_stalled_bracket_is_not_declared_while_a_task_is_open,
    test_a_long_bracketed_turn_is_never_declared,
    test_an_irregular_bracket_matches_nothing_and_the_wakeup_becomes_overdue,
    test_a_bracketed_task_turn_with_no_wakeup_ends_at_quiescence_irregular,
    test_the_real_fire_inside_the_window_is_observed_and_fails_the_run_closed,
    test_a_stop_inside_the_spurious_bracket_exposes_the_wrong_match_through_the_count,
    test_a_turn_inside_the_window_restarts_it,
    test_an_open_task_pauses_the_window,
    test_the_double_breach_residue,
    test_a_setsid_escapee_is_owned_by_tag_and_adopted_and_waited_for,
    test_a_reparented_group_escapee_is_owned_and_adopted,
    test_a_gated_escapee_is_published_as_group_then_as_tag,
    test_the_record_stays_bounded_over_many_short_lived_children,
    test_the_adopted_zombie_reaper_never_reaps_the_worker,
    test_a_recognised_daemon_is_excluded_and_left_running,
    test_an_unrecognised_daemon_detaches_after_the_drain_bound_and_ends_nothing,
    test_a_timeout_while_waiting_ends_the_group_the_tagged_processes_and_the_anchor,
    test_a_timeout_while_draining_ends_the_escapee_and_the_anchor,
    test_a_nested_worker_carries_both_tags_and_the_outer_launch_waits_for_it,
    test_a_leaked_inner_anchor_holds_the_outer_job_only_until_it_ends_itself,
    test_orphans_made_while_running_are_reaped_within_the_bound,
    test_orphans_made_while_waiting_are_reaped_within_the_bound,
    test_orphans_made_while_draining_are_reaped_within_the_bound,
    test_a_child_a_callback_starts_and_another_thread_waits_for_keeps_its_status,
    test_a_new_session_child_under_exclude_from_reaping_keeps_its_status,
    test_overlapping_launches_never_record_each_others_worker_or_anchor,
    test_a_recorded_orphan_alive_at_the_end_of_a_launch_is_collected_between_launches,
];

fn main() -> ExitCode {
    start_launcher_if_asked();
    anchor::start_if_asked();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "inner") {
        return inner_controller(&args[2]);
    }
    namespace::main(TESTS)
}

fn anomalies(diagnosis: &Json) -> Vec<&str> {
    let list = diagnosis["command_lifecycle_anomalies"].as_array().unwrap();
    list.iter().map(|a| a["kind"].as_str().unwrap()).collect()
}

fn only(list: &Json) -> &Json {
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    &list[0]
}

const TO_THE_END: [&str; 5] = ["RUNNING", "WAITING", "RUNNING", "ENDING", "ENDED"];

// ---- turns, tasks and wakeups ----

fn test_a_background_task_keeps_the_worker_waiting_until_its_completion_turn() {
    let job = Job::new("turn begun b1; sleep 1; notified b1; eof");
    let mut seen = Seen::default();
    let result = run(&job.launch(), &mut seen);
    assert_eq!(result.outcome, SUCCESS);
    assert_eq!(seen.states(), TO_THE_END);
    let waiting = &seen.of("WAITING")[0].details["waiting_on"];
    assert_eq!(
        waiting["tasks"],
        json!([{"task_id": "b1", "description": "suite"}])
    );
    let diagnosis = diagnosis(&result);
    assert_eq!(diagnosis["turns"], 2);
    assert_eq!(diagnosis["reason"], "quiescent_terminal_turn");
}

fn test_a_monitor_runs_one_turn_per_tick_and_one_at_its_end() {
    let job = Job::new(
        "turn begun m1; for n in 1 2 3; do sleep 0.4; turn; done; sleep 0.4; notified m1; eof",
    );
    let mut seen = Seen::default();
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    let expected = [
        &["RUNNING", "WAITING"].repeat(4)[..],
        &["RUNNING", "ENDING", "ENDED"],
    ]
    .concat();
    assert_eq!(seen.states(), expected);
}

fn test_a_wakeup_whose_fire_turn_stops_it_settles_by_the_stop_with_no_anomaly() {
    let job = Job::new("turn wakeup w1 1; sleep 1; fire c1 stop w2 0; eof");
    let mut seen = Seen::default();
    let result = run(&job.launch(), &mut seen);
    assert_eq!(result.outcome, SUCCESS);
    assert_eq!(seen.states(), TO_THE_END);
    let diagnosis = diagnosis(&result);
    let wakeup = only(&diagnosis["wakeups_seen"]);
    assert_eq!(
        (&wakeup["state"], &wakeup["settled_by"]),
        (&json!("settled"), &json!("stop"))
    );
    assert_eq!(
        wakeup["command_uuid"],
        only(&diagnosis["command_lifecycles"])["command_uuid"]
    );
    assert_eq!(anomalies(&diagnosis), [""; 0]);
}

fn test_a_fallback_wakeup_cancelled_from_the_fire_turn_counts_one() {
    let job = Job::new(
        "both() { wakeup w1 1200; wakeup w2 1; }; turn both; sleep 1; fire c1 stop w3 1; eof",
    );
    let result = run(&job.launch(), &mut Seen::default());
    assert_eq!(result.outcome, SUCCESS);
    let diagnosis = diagnosis(&result);
    let stop = only(&diagnosis["wakeup_stops"]);
    assert_eq!(
        (&stop["cancelled_wakeups"], &stop["expected_count"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(anomalies(&diagnosis), [""; 0]);
}

fn matched(change: &Change) -> bool {
    let wakeups = change.details["waiting_on"]["wakeups"].as_array().unwrap();
    change.state == "WAITING" && wakeups.iter().any(|w| w["state"] == "fire_matched")
}

fn test_a_matched_wakeup_with_no_stop_settles_after_the_window() {
    let job = Job::new("turn wakeup w1 1; sleep 1; fire c1; eof");
    let mut launch = job.launch();
    launch.timing.wakeup_settle_seconds = 1.0;
    let mut seen = Seen::default();
    let result = run(&launch, &mut seen);
    assert_eq!(result.outcome, SUCCESS);
    assert_eq!(
        seen.states(),
        ["RUNNING", "WAITING", "RUNNING", "WAITING", "ENDING", "ENDED"]
    );
    let change = seen.log.iter().find(|change| matched(change)).unwrap();
    let entry = only(&change.details["waiting_on"]["wakeups"]);
    assert_eq!(entry["command_uuid"], "c1");
    assert!(entry["settle_seconds_left"].is_number());
    assert!(seen.ending().at - change.at >= 0.9);
    let diagnosis = diagnosis(&result);
    let wakeup = only(&diagnosis["wakeups_seen"]);
    assert_eq!(
        (&wakeup["settled_by"], &wakeup["command_uuid"]),
        (&json!("settle_window"), &json!("c1"))
    );
    assert_eq!(
        seen.ending().details["supervisor_facts"]["settled_wakeups"],
        json!(["w1"])
    );
}

fn test_a_fallback_wakeup_cancelled_before_the_final_turn_ends_the_session_promptly() {
    let job = Job::new(
        "both() { wakeup w1 1200; begun b1; }; turn both; sleep 0.5; ended b1; continuation stop w2 1; eof",
    );
    let started = Instant::now();
    assert_eq!(run(&job.launch(), &mut Seen::default()).outcome, SUCCESS);
    assert!(started.elapsed() < Duration::from_secs(10));
}

fn test_without_the_stop_the_worker_waits_for_the_wakeup() {
    let job = Job::new(
        "both() { wakeup w1 2; begun b1; }; turn both; sleep 0.3; notified b1; sleep 1.7; fire c1; eof",
    );
    let mut launch = job.launch();
    launch.timing.wakeup_settle_seconds = 1.0;
    let mut seen = Seen::default();
    let started = now();
    assert_eq!(run(&launch, &mut seen).outcome, SUCCESS);
    let waiting = seen.of("WAITING");
    let last = &waiting.last().unwrap().details["waiting_on"]["wakeups"];
    assert!(!last.as_array().unwrap().is_empty());
    assert!(seen.ending().at - started >= 2.0);
}

fn test_an_anchor_killed_while_waiting_is_stdin_closed_while_waiting() {
    let job = Job::new("turn begun b1; eof");
    let mut seen = Seen {
        on_state: Some(Box::new(|spawn, state, _| {
            if state == "WAITING" {
                sys_access::signal_process(spawn.anchor.pid, Signal::Kill).unwrap();
            }
            Ok(())
        })),
        ..Seen::default()
    };
    let result = run(&job.launch(), &mut seen);
    assert_eq!(result.outcome, AMBIGUOUS);
    assert_eq!(diagnosis(&result)["reason"], "stdin_closed_while_waiting");
    assert!(!seen.states().contains(&"ENDING"));
    assert_eq!(state(seen.anchor()), None);
}

fn test_an_overdue_wakeup_ends_the_session_as_not_delivered() {
    let job = Job::new("turn wakeup w1 1; eof");
    let mut launch = job.launch();
    launch.timing.wakeup_grace_seconds = 1.0;
    let mut seen = Seen::default();
    let started = Instant::now();
    let result = run(&launch, &mut seen);
    assert!(started.elapsed() > Duration::from_millis(1900));
    assert_eq!(result.outcome, AMBIGUOUS);
    assert_eq!(diagnosis(&result)["reason"], "wakeup_not_delivered");
    let facts = &seen.ending().details["supervisor_facts"];
    assert!(facts["wakeup_overdue_declared_at"].is_string());
}

// ---- command brackets ----

fn test_a_fire_does_not_end_the_session_before_its_completed() {
    let job = Job::new(
        "turn wakeup w1 1; sleep 1; bracket c1 started; turn; sleep 2; bracket c1 completed; eof",
    );
    let mut launch = job.launch();
    launch.timing.wakeup_settle_seconds = 1.0;
    let mut seen = Seen::default();
    let result = run(&launch, &mut seen);
    assert_eq!(result.outcome, SUCCESS);
    let open = |change: &&Change| {
        let brackets = &change.details["waiting_on"]["command_lifecycles"];
        change.state == "WAITING" && brackets[0]["turn_seen"] == true
    };
    let open = seen.log.iter().find(open).unwrap().at;
    let fired = seen.log.iter().find(|change| matched(change)).unwrap().at;
    assert!(fired - open >= 1.5 && seen.ending().at > fired);
    let diagnosis = diagnosis(&result);
    assert_eq!(
        only(&diagnosis["wakeups_seen"])["settled_by"],
        "settle_window"
    );
}

fn test_an_unterminated_bracket_is_declared_and_flushed_with_ending() {
    let job = Job::new("turn wakeup w1 1; sleep 1; bracket c1 started; turn; eof");
    let mut launch = job.launch();
    launch.timing.command_lifecycle_grace_seconds = 1.0;
    let mut seen = Seen::default();
    let result = run(&launch, &mut seen);
    assert_eq!(result.outcome, AMBIGUOUS);
    assert_eq!(
        diagnosis(&result)["reason"],
        "command_lifecycle_unterminated"
    );
    let facts = &seen.ending().details["supervisor_facts"];
    assert!(facts["command_lifecycle_overdue_declared_at"].is_string());
    assert_eq!(facts["command_lifecycle_overdue_command_uuid"], "c1");
}

fn test_a_stalled_bracket_is_not_declared_while_a_task_is_open() {
    let job = Job::new(
        "turn wakeup w1 1; sleep 1; bracket c1 started; turn begun b1; sleep 2; date +%s.%N > done; notified b1; eof",
    );
    let mut launch = job.launch();
    launch.timing.command_lifecycle_grace_seconds = 1.0;
    let mut seen = Seen::default();
    let result = run(&launch, &mut seen);
    assert_eq!(
        diagnosis(&result)["reason"],
        "command_lifecycle_unterminated"
    );
    assert!(seen.ending().at >= job.time("done"));
}

fn test_a_long_bracketed_turn_is_never_declared() {
    let job =
        Job::new("turn wakeup w1 1; sleep 1; long() { sleep 2.5; stop w2 0; }; fire c1 long; eof");
    let mut launch = job.launch();
    launch.timing.command_lifecycle_grace_seconds = 1.0;
    let mut seen = Seen::default();
    assert_eq!(run(&launch, &mut seen).outcome, SUCCESS);
    let facts = &seen.ending().details["supervisor_facts"];
    assert!(facts["command_lifecycle_overdue_declared_at"].is_null());
}

fn test_an_irregular_bracket_matches_nothing_and_the_wakeup_becomes_overdue() {
    let cases = [
        // No `started`.
        "turn wakeup w1 1; sleep 1; turn; bracket c1 completed; eof",
        // An id that was used before.
        "turn wakeup w1 1; sleep 1; fire c1 wakeup w2 1; sleep 1; fire c1; eof",
        // A second bracket inside the first.
        "turn wakeup w1 1; sleep 1; bracket c1 started; bracket c2 started; turn; bracket c2 completed; bracket c1 completed; eof",
        // Around the turn of a task, before the wakeup is due.
        "both() { wakeup w1 10; begun b1; }; turn both; sleep 0.3; ended b1; bracket c1 started; \
         continuation; bracket c1 completed; eof",
    ];
    for script in cases {
        let job = Job::new(script);
        let mut launch = job.launch();
        launch.timing.wakeup_grace_seconds = 1.0;
        launch.timing.wakeup_settle_seconds = 3.0;
        let result = run(&launch, &mut Seen::default());
        let diagnosis = diagnosis(&result);
        assert_eq!(result.outcome, AMBIGUOUS, "{script}");
        assert_eq!(
            diagnosis["reason"], "command_lifecycle_irregular",
            "{script}"
        );
        let more = diagnosis["secondary_reasons"].as_array().unwrap();
        assert!(
            more.contains(&json!("wakeup_not_delivered")),
            "{script}: {diagnosis}"
        );
        assert!(!anomalies(&diagnosis).is_empty());
    }
}

fn test_a_bracketed_task_turn_with_no_wakeup_ends_at_quiescence_irregular() {
    let job = Job::new(
        "turn begun b1; sleep 0.3; ended b1; bracket c1 started; continuation; bracket c1 completed; eof",
    );
    let mut seen = Seen::default();
    let result = run(&job.launch(), &mut seen);
    let diagnosis = diagnosis(&result);
    assert_eq!(result.outcome, AMBIGUOUS);
    assert_eq!(diagnosis["reason"], "command_lifecycle_irregular");
    assert_eq!(anomalies(&diagnosis), ["unmatched_bracket"]);
    let facts = &seen.ending().details["supervisor_facts"];
    assert!(facts["wakeup_overdue_declared_at"].is_null());
}

// ---- a bracket that matches the wrong wakeup ----

/// The bracket of a task's turn matches the due wakeup, whose own fire comes after `rest`.
fn wrongly_matched(task_turn: &str, rest: &str) -> String {
    format!(
        "both() {{ wakeup w1 1; begun A; }}; turn both; sleep 2; ended A; bracket spurious started; \
         continuation {task_turn}; bracket spurious completed; {rest}; eof"
    )
}

fn settling(job: &Job) -> Launch<'_> {
    let mut launch = job.launch();
    launch.timing.wakeup_settle_seconds = 3.0;
    launch
}

fn test_the_real_fire_inside_the_window_is_observed_and_fails_the_run_closed() {
    let job = Job::new(&wrongly_matched("", "sleep 1; fire real"));
    let mut seen = Seen::default();
    let result = run(&settling(&job), &mut seen);
    let diagnosis = diagnosis(&result);
    assert_eq!(result.outcome, AMBIGUOUS);
    assert_eq!(diagnosis["reason"], "command_lifecycle_irregular");
    let brackets = diagnosis["command_lifecycles"].as_array().unwrap();
    assert_eq!(
        (brackets.len(), &brackets[0]["state"]),
        (2, &json!("closed_regular"))
    );
    let anomaly = only(&diagnosis["command_lifecycle_anomalies"]);
    assert_eq!(
        (&anomaly["kind"], &anomaly["command_uuid"]),
        (&json!("unmatched_bracket"), &json!("real"))
    );
    let completed = brackets[1]["completed_offset"].as_i64().unwrap();
    assert!(seen.ending().details["ending_offset"].as_i64().unwrap() > completed);
    assert!(job.time("eof") >= seen.ending().at);
    assert_eq!(diagnosis["turns"], 3);
}

fn test_a_stop_inside_the_spurious_bracket_exposes_the_wrong_match_through_the_count() {
    let job = Job::new(&wrongly_matched("stop w2 1", ":"));
    let started = Instant::now();
    let result = run(&settling(&job), &mut Seen::default());
    let diagnosis = diagnosis(&result);
    assert_eq!(result.outcome, AMBIGUOUS);
    assert_eq!(diagnosis["reason"], "command_lifecycle_irregular");
    assert!(anomalies(&diagnosis).contains(&"wakeup_count_mismatch"));
    let stop = only(&diagnosis["wakeup_stops"]);
    assert_eq!(
        (&stop["cancelled_wakeups"], &stop["expected_count"]),
        (&json!(1), &json!(0))
    );
    // At quiescence, not after the window.
    assert!(started.elapsed() < Duration::from_millis(4500));
}

fn test_a_turn_inside_the_window_restarts_it() {
    let job = Job::new(
        "both() { wakeup w1 1; begun m; }; turn both; sleep 1; fire c1; sleep 0.5; turn; sleep 1.5; notified m; eof",
    );
    let mut seen = Seen::default();
    assert_eq!(run(&settling(&job), &mut seen).outcome, SUCCESS);
    let last = seen.of("RUNNING").last().unwrap().at;
    assert!(seen.ending().at - last >= 2.9);
}

fn test_an_open_task_pauses_the_window() {
    // The second task runs longer than the window.
    let job = Job::new(&wrongly_matched(
        "begun B",
        "sleep 4; notified B; sleep 1; fire real",
    ));
    let mut seen = Seen::default();
    let result = run(&settling(&job), &mut seen);
    let diagnosis = diagnosis(&result);
    assert_eq!(diagnosis["reason"], "command_lifecycle_irregular");
    assert_eq!(anomalies(&diagnosis), ["unmatched_bracket"]);
    let real = &diagnosis["command_lifecycles"][1];
    assert_eq!(real["command_uuid"], "real");
    let ending = seen.ending().details["ending_offset"].as_i64().unwrap();
    assert!(ending > real["completed_offset"].as_i64().unwrap());
}

fn test_the_double_breach_residue() {
    let job = Job::new(&wrongly_matched("", ":"));
    let result = run(&settling(&job), &mut Seen::default());
    assert_eq!(result.outcome, SUCCESS);
    let diagnosis = diagnosis(&result);
    let wakeup = only(&diagnosis["wakeups_seen"]);
    assert_eq!(
        (&wakeup["settled_by"], &wakeup["command_uuid"]),
        (&json!("settle_window"), &json!("spurious"))
    );
}

// ---- what a worker leaves behind ----

fn parent(pid: i32) -> Option<i32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = &stat[stat.rfind(')').unwrap() + 2..];
    after.split(' ').nth(1)?.parse().ok()
}

fn own_id() -> i32 {
    std::process::id() as i32
}

/// Launch a worker that leaves the process of `left` behind, and return its sources and whether it
/// became our child.
fn escaped(left: &str) -> (Vec<String>, bool) {
    let job = Job::new(&format!("turn; ({left} & echo $! > left); eof"));
    let adopted = Cell::new(false);
    let mut seen = Seen {
        on_state: Some(Box::new(|_, state, _| {
            if state == "DRAINING" {
                adopted.set(adopted.get() || parent(job.id("left")) == Some(own_id()));
            }
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    let pid = job.id("left");
    assert_eq!(state(pid), None);
    (seen.sources(pid), adopted.get())
}

fn test_a_setsid_escapee_is_owned_by_tag_and_adopted_and_waited_for() {
    let (sources, adopted) = escaped("setsid sleep 1.5");
    assert_eq!(sources.last().unwrap(), "tag");
    assert!(adopted);
}

fn test_a_reparented_group_escapee_is_owned_and_adopted() {
    assert_eq!(escaped("sleep 1.5"), (vec!["group".to_owned()], true));
}

fn test_a_gated_escapee_is_published_as_group_then_as_tag() {
    let gated = "bash -c 'until [ -e gate ]; do sleep 0.01; done; exec setsid sleep 2'";
    let script = format!(
        "turn begun b1; ({gated} & echo $! > left); file gate; sleep 0.2; notified b1; eof"
    );
    let job = Job::new(&script);
    let mut seen = Seen {
        on_state: Some(Box::new(|_, _, details| {
            let owned = details["owned_processes"].as_array().unwrap();
            if job.has("left") && owned.iter().any(|e| e["pid"] == job.id("left")) {
                job.touch("gate");
            }
            Ok(())
        })),
        ..Seen::default()
    };
    let result = run(&job.launch(), &mut seen);
    assert_eq!(result.outcome, SUCCESS);
    let sources = seen.sources(job.id("left"));
    assert_eq!((&*sources[0], &**sources.last().unwrap()), ("group", "tag"));
    let sample = json(result.owned_processes_seen.as_ref().unwrap());
    let sample = sample["sample"].as_array().unwrap();
    let first = sample.iter().find(|e| e["pid"] == job.id("left")).unwrap();
    assert_eq!(first["source"], "group"); // As it was first seen.
}

fn test_the_record_stays_bounded_over_many_short_lived_children() {
    let job = Job::new(
        "turn begun b1; for i in $(seq 500); do sleep 0.02 & [ $((i % 4)) -ne 0 ] || wait; done; wait; notified b1; eof",
    );
    let mut seen = Seen::default();
    let result = run(&job.launch(), &mut seen);
    assert_eq!(result.outcome, SUCCESS);
    let mut published = BTreeSet::new();
    for change in &seen.log {
        let owned = change.details["owned_processes"].as_array().unwrap();
        assert!(owned.len() <= 8);
        published.extend(
            owned
                .iter()
                .map(|e| (e["pid"].as_i64(), e["start_ticks"].as_i64())),
        );
        assert!(
            published.len() as i64
                <= change.details["owned_processes_seen_count"]
                    .as_i64()
                    .unwrap()
        );
    }
    let record = json(result.owned_processes_seen.as_ref().unwrap());
    let count = record["count"].as_i64().unwrap();
    assert!((published.len() as i64..=510).contains(&count), "{count}");
    assert!(record["sample"].as_array().unwrap().len() <= OWNED_PROCESS_SAMPLE);
}

fn test_the_adopted_zombie_reaper_never_reaps_the_worker() {
    let job = Job::new("turn; (sleep 0.5 &); eof; exit 3");
    let result = run(&job.launch(), &mut Seen::default());
    assert_eq!((result.outcome, result.returncode), (FAILURE, Some(3)));
}

/// A daemon of these tests is a shell that waits at a pipe: it runs under any name, which not every `sleep`
/// does, and it starts no program.
fn test_a_recognised_daemon_is_excluded_and_left_running() {
    let job = Job::new(
        "mkfifo pipe; turn begun b1; (setsid bash -c 'exec -a gpg-agent bash -c \"read -rt 60 <> pipe\"' & echo $! > left); \
         sleep 0.5; notified b1; eof",
    );
    let mut seen = Seen::default();
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    let daemon = only(&seen.of("ENDED")[0].details["excluded_processes"]);
    assert_eq!(daemon["pid"], job.id("left"));
    assert_eq!(
        (&daemon["pattern"], &daemon["cmdline"]),
        (
            &json!("gpg-agent"),
            &json!("gpg-agent -c read -rt 60 <> pipe")
        )
    );
    assert!(runs(job.id("left")));
}

fn test_an_unrecognised_daemon_detaches_after_the_drain_bound_and_ends_nothing() {
    let job = Job::new(
        "mkfifo pipe; turn; (setsid bash -c 'exec -a some-daemon bash -c \"read -rt 60 <> pipe\"' & echo $! > left); eof",
    );
    let mut launched = job.launch();
    launched.timing.drain_detach_seconds = Num::from(2);
    let mut seen = Seen::default();
    let end = detached(launch(&launched, &mut seen).unwrap());
    let left = job.id("left");
    assert_eq!(end.remaining.len(), 1);
    assert_eq!(end.remaining[0].pid.to_i64(), Some(left.into()));
    assert!(runs(left) && runs(seen.anchor()));
    assert_eq!(seen.states().last(), Some(&"DRAINING"));
    assert!(now() - seen.of("DRAINING")[0].at >= 1.9);
    let shown = json(&end.worker_state);
    assert_eq!(shown["owned_processes"][0]["pid"], left);
    assert_eq!(
        shown["ending_offset"],
        seen.ending().details["ending_offset"]
    );
}

fn test_a_timeout_while_waiting_ends_the_group_the_tagged_processes_and_the_anchor() {
    let job = Job::new(
        "turn begun b1; sleep 60 & echo $! > near; (setsid sleep 60 & echo $! > far); wait",
    );
    let mut launch = job.launch();
    launch.timeout = Some(2.0);
    let mut seen = Seen::default();
    let result = run(&launch, &mut seen);
    assert_eq!((result.outcome, result.returncode), (INTERRUPTED, Some(-9)));
    let pids = [job.id("near"), job.id("far"), seen.worker(), seen.anchor()];
    assert_eq!(pids.map(state), [None; 4]);
}

fn test_a_timeout_while_draining_ends_the_escapee_and_the_anchor() {
    let job = Job::new("turn; (setsid sleep 60 & echo $! > far); eof");
    let mut launch = job.launch();
    launch.timeout = Some(2.0);
    let mut seen = Seen::default();
    let result = run(&launch, &mut seen);
    assert_eq!((result.outcome, result.returncode), (INTERRUPTED, Some(0)));
    assert_eq!([job.id("far"), seen.anchor()].map(state), [None; 2]);
}

// ---- a worker that starts a Controller ----

/// It launches a worker that leaves a process behind. In the mode `die` it is killed meanwhile.
fn inner_controller(mode: &str) -> ExitCode {
    let job = Job::new("turn; (setsid sleep 2 & echo $! > left); eof");
    let mut launch = job.launch();
    launch.timing.anchor_poll_seconds = 0.2;
    launch.timing.anchor_orphan_seconds = 1.0;
    let mut seen = Seen {
        on_state: Some(Box::new(|spawn, state, _| {
            if state == "DRAINING" {
                let mut environ = Vec::new();
                until(|| {
                    environ = fs::read(format!("/proc/{}/environ", job.id("left"))).unwrap();
                    !environ.is_empty()
                });
                fs::write("environ", environ).unwrap();
                fs::write("inner", format!("{}\n{}\n", spawn.tag, spawn.anchor.pid)).unwrap();
                if mode == "die" {
                    fs::remove_dir_all(&job.dir.0).unwrap(); // Nothing is dropped.
                    sys_access::signal_process(own_id(), Signal::Kill).unwrap();
                }
            }
            Ok(())
        })),
        ..Seen::default()
    };
    run(&launch, &mut seen);
    ExitCode::SUCCESS
}

/// The outer job, its record, and the tag and the anchor of the inner one.
fn nested(mode: &str) -> (Job, Seen<'static>, String, i32) {
    let program = exe();
    let script = format!(
        "turn begun b1; {} inner {mode}; notified b1; eof",
        program.display()
    );
    let job = Job::new(&script);
    let mut seen = Seen::default();
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    let inner = job.text("inner");
    let (tag, anchor) = inner.split_once('\n').unwrap();
    let anchor = anchor.parse().unwrap();
    let tag = tag.to_owned();
    (job, seen, tag, anchor)
}

fn test_a_nested_worker_carries_both_tags_and_the_outer_launch_waits_for_it() {
    let (job, seen, inner, _) = nested("keep");
    let outer = &seen.spawn.as_ref().unwrap().tag;
    // This test may itself run in a job, whose tag then comes first.
    let environ = fs::read(job.path("environ")).unwrap();
    let environ = String::from_utf8_lossy(&environ);
    let mut variables = environ.split('\0');
    let tags = variables.find_map(|v| v.strip_prefix("WORKFLOW_CONTROLLER_OWNERSHIP="));
    let last: Vec<&str> = tags.unwrap().rsplitn(3, ':').take(2).collect();
    assert_eq!(last, [inner.as_str(), outer.as_str()]);
}

fn test_a_leaked_inner_anchor_holds_the_outer_job_only_until_it_ends_itself() {
    let (_job, seen, _, anchor) = nested("die");
    assert_eq!(state(anchor), None);
    // It has no tag of its own.
    assert_eq!(seen.sources(anchor), ["adopted"]);
}

// ---- reaping during a launch ----

fn zombies() -> usize {
    let children = reaper().own_children();
    children
        .iter()
        .filter(|pid| state(**pid) == Some('Z'))
        .count()
}

/// 150 orphans, one each 20 ms, while the worker is in `during`.
fn burst(script: &str, during: &str) {
    const BOUND: usize = 30;
    let burst = "burst() { file gate; echo > begun; \
        for i in $(seq 150); do (setsid sleep 0.01 &); sleep 0.02; done; echo > over; }";
    let script = format!("{burst}; export -f file burst; {script}");
    let job = Job::new(&script);
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, begun, over) = (stop.clone(), job.path("begun"), job.path("over"));
    let sampler = std::thread::spawn(move || {
        let mut samples = Vec::new();
        while !stopped.load(Ordering::SeqCst) {
            if begun.exists() && !over.exists() {
                samples.push(zombies());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        samples
    });
    let in_effect = RefCell::new(BTreeSet::new());
    let mut seen = Seen {
        on_state: Some(Box::new(|_, state, _| {
            if state == during {
                job.touch("gate");
            }
            if job.has("begun") && !job.has("over") {
                in_effect.borrow_mut().insert(state.to_owned());
            }
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    stop.store(true, Ordering::SeqCst);
    let samples = sampler.join().unwrap();
    assert!(samples.len() >= 75, "{}", samples.len());
    let above = samples.iter().filter(|count| **count > BOUND).count();
    assert!(above <= 5, "{samples:?}");
    assert!(in_effect.borrow().iter().all(|state| state == during));
    assert_eq!(reaper().own_children(), BTreeSet::new());
}

fn test_orphans_made_while_running_are_reaped_within_the_bound() {
    burst("init; burst; result; eof", "RUNNING");
}

fn test_orphans_made_while_waiting_are_reaped_within_the_bound() {
    burst("turn begun b1; burst; notified b1; eof", "WAITING");
}

fn test_orphans_made_while_draining_are_reaped_within_the_bound() {
    burst("turn; (setsid bash -c burst &); eof", "DRAINING");
}

fn test_a_child_a_callback_starts_and_another_thread_waits_for_keeps_its_status() {
    let job = Job::new("turn begun b1; file ended; sleep 0.5; notified b1; eof");
    let waited = RefCell::new(None);
    let ended = job.path("ended");
    let mut seen = Seen {
        on_state: Some(Box::new(|_, state, _| {
            if state == "WAITING" && waited.borrow().is_none() {
                let mut child = sh("sleep 1.5; exit 45").spawn().unwrap();
                let ended = ended.clone();
                *waited.borrow_mut() = Some(std::thread::spawn(move || {
                    // A zombie through several sweeps.
                    until(|| state_of(&child) == Some('Z'));
                    std::thread::sleep(Duration::from_millis(500));
                    fs::write(ended, "").unwrap();
                    child.wait().unwrap().code()
                }));
            }
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    drop(seen);
    assert_eq!(waited.into_inner().unwrap().join().unwrap(), Some(45));
}

fn state_of(child: &std::process::Child) -> Option<char> {
    state(id(child))
}

fn test_a_new_session_child_under_exclude_from_reaping_keeps_its_status() {
    let job = Job::new("turn begun b1; file ended; sleep 0.5; notified b1; eof");
    let waited = RefCell::new(None);
    let ended = job.path("ended");
    let mut seen = Seen {
        on_state: Some(Box::new(|_, state, _| {
            if state == "WAITING" && waited.borrow().is_none() {
                let ended = ended.clone();
                *waited.borrow_mut() = Some(std::thread::spawn(move || {
                    let spawn = || in_session("exit 45").spawn();
                    let wait = |mut child: std::process::Child| {
                        until(|| state_of(&child) == Some('Z'));
                        std::thread::sleep(Duration::from_millis(500));
                        fs::write(ended, "").unwrap();
                        child.wait().unwrap().code()
                    };
                    reaper().exclude_from_reaping(spawn, id, wait).unwrap()
                }));
            }
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    drop(seen);
    assert_eq!(waited.into_inner().unwrap().join().unwrap(), Some(45));
}

fn test_overlapping_launches_never_record_each_others_worker_or_anchor() {
    // The second starts and ends inside the first.
    let outer = Job::new("turn begun b1; file inner-ended; notified b1; eof; exit 3");
    let inner = Job::new("turn begun b1; sleep 0.7; notified b1; eof; exit 5");
    let statuses = std::thread::scope(|scope| {
        let first = scope.spawn(|| run(&outer.launch(), &mut Seen::default()).returncode);
        until(|| fs::metadata(&outer.stdout).unwrap().len() > 0);
        let second = scope.spawn(|| {
            let result = run(&inner.launch(), &mut Seen::default());
            outer.touch("inner-ended");
            result.returncode
        });
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(statuses, (Some(3), Some(5)));
    assert_eq!(reaper().own_children(), BTreeSet::new());
}

fn test_a_recorded_orphan_alive_at_the_end_of_a_launch_is_collected_between_launches() {
    let first = Job::new(
        "mkfifo pipe; turn; (setsid bash -c 'exec -a gpg-agent bash -c \"read -rt 1.5 <> pipe\"' & echo $! > left); eof",
    );
    assert_eq!(run(&first.launch(), &mut Seen::default()).outcome, SUCCESS);
    let orphan = first.id("left");
    assert!(runs(orphan) && Path::new(&format!("/proc/{orphan}")).exists());
    assert!(reaper().own_children().contains(&orphan));
    let second = Job::new("turn begun b1; sleep 2; notified b1; eof");
    assert_eq!(run(&second.launch(), &mut Seen::default()).outcome, SUCCESS);
    assert_eq!(state(orphan), None);
}
