use super::*;

#[test]
fn test_the_spurious_match_leaves_w_owned_so_the_worker_is_never_quiescent() {
    let events = dangerous_prefix(150, false, None);
    let spurious_completed = events.len() - 1;
    let mut stream = WorkerStream::new();
    for (index, event) in events.iter().enumerate() {
        feed(&mut stream, event);
        if index >= spurious_completed {
            assert_eq!(wakeup(&stream, "W").state, ws::FIRE_MATCHED);
            assert_eq!(
                field(&stream.owned_work(), "fire_matched_wakeups"),
                &strings(["W"])
            );
        }
        if index >= 1 {
            assert!(!stream.quiescent(), "line {index}");
        }
    }
}

#[test]
fn test_the_real_fire_then_is_unmatched_bracket() {
    let events = [
        dangerous_prefix(150, false, None),
        fire("real", 200, vec![]),
    ]
    .concat();
    assert_eq!(
        kinds(stream_of(&events).anomalies()),
        [ws::UNMATCHED_BRACKET]
    );
    let (outcome, _, diagnosis) = classify_settled(&events, ["W"]);
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::AMBIGUOUS, ws::REASON_LIFECYCLE_IRREGULAR)
    );
}

#[test]
fn test_a_stop_then_reporting_the_still_held_wakeup_is_a_count_mismatch() {
    let events = [
        dangerous_prefix(150, false, None),
        turn(160, stop("S", 160, 1)),
    ]
    .concat();
    let (outcome, _, diagnosis) = classify(&events);
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::AMBIGUOUS, ws::REASON_LIFECYCLE_IRREGULAR)
    );
    let anomaly = only(field(&diagnosis, "command_lifecycle_anomalies"));
    assert_eq!(
        (
            field(anomaly, "kind"),
            field(anomaly, "expected_count"),
            field(anomaly, "cancelled_wakeups")
        ),
        (
            &s(ws::WAKEUP_COUNT_MISMATCH),
            &Value::int(0),
            &Value::int(1)
        )
    );
    let wakeup = by_id(&diagnosis, "wakeups_seen", "tool_use_id", "W");
    assert_eq!(
        (
            field(wakeup, "state"),
            field(wakeup, "settled_by"),
            field(wakeup, "cancelled_wakeups"),
            field(wakeup, "expected_count")
        ),
        (&s(ws::SETTLED), &s("stop"), &Value::int(1), &Value::int(0))
    );
}

#[test]
fn test_the_settle_fact_alone_makes_the_prefix_quiescent() {
    let events = dangerous_prefix(150, false, None);
    let stream = ws::read_stream(text(&events).as_bytes(), Some(&settlements(["W"]))).unwrap();
    assert!(stream.quiescent());
    assert_eq!(wakeup(&stream, "W").settled_by, Some("settle_window"));
}

#[test]
fn test_with_a_second_due_wakeup_the_real_fire_matches_it() {
    let events = [dangerous_prefix(150, true, None), fire("real", 200, vec![])].concat();
    let mut stream = stream_of(&events);
    assert!(stream.anomalies().is_empty());
    let matches: Vec<_> = stream
        .brackets()
        .iter()
        .map(|b| b.matched_wakeup.as_deref())
        .collect();
    assert_eq!(matches, [Some("W"), Some("W2")]);
    settle(&mut stream, ["W"]);
    assert!(!stream.quiescent());
    settle(&mut stream, ["W2"]);
    assert!(stream.quiescent());
}

#[test]
fn test_the_twin_before_the_due_time_is_unmatched_and_the_real_fire_matches() {
    let prefix = dangerous_prefix(90, false, None);
    let events = [prefix.clone(), fire("real", 200, vec![])].concat();
    let mut stream = WorkerStream::new();
    stream.feed(text(&prefix).as_bytes()).unwrap();
    assert_eq!(kinds(stream.anomalies()), [ws::UNMATCHED_BRACKET]);
    assert_eq!(wakeup(&stream, "W").state, ws::PENDING);
    stream
        .feed(text(&events[prefix.len()..]).as_bytes())
        .unwrap();
    assert_eq!(
        stream.brackets().last().unwrap().matched_wakeup.as_deref(),
        Some("W")
    );
    assert_eq!(
        reason(&classify_settled(&events, ["W"]).2),
        ws::REASON_LIFECYCLE_IRREGULAR
    );
}
