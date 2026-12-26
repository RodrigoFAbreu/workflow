use super::*;

#[test]
fn test_worker_initiated_stops_before_the_end_are_success() {
    for name in ["p8_task_stop", "p8_monitor_timeout"] {
        let (outcome, _, diagnosis) = classify(&load(name));
        assert_eq!(outcome, ws::SUCCESS, "{name}");
        let task = only(field(&diagnosis, "tasks_seen"));
        assert_eq!(
            (field(task, "final_status"), field(task, "ended")),
            (&s("stopped"), &s("before_end")),
            "{name}"
        );
    }
}

#[test]
fn test_the_same_stop_after_the_ending_offset_is_owned_work_killed_at_exit() {
    for name in ["p8_task_stop", "p8_monitor_timeout"] {
        let events = load(name);
        let killed = events
            .iter()
            .position(|e| e.get("subtype").and_then(as_str) == Some("task_updated"))
            .unwrap();
        let (outcome, _, diagnosis) =
            classify_at(&events, Ending::Offset(offset_of(&events, killed)));
        assert_eq!(
            (outcome, reason(&diagnosis)),
            (ws::AMBIGUOUS, ws::REASON_OWNED_WORK_KILLED),
            "{name}"
        );
    }
}
