use super::*;

fn assert_row_3(events: &[Value]) {
    let (outcome, _, diagnosis) = classify_settled(events, [ALPHA, BRAVO]);
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::AMBIGUOUS, ws::REASON_LIFECYCLE_IRREGULAR)
    );
}

#[test]
fn test_a_missing_started_is_completed_without_started_and_the_wakeup_stays_pending() {
    let mut events = p5();
    events.remove(13);
    let stream = stream_of(&events[..24]);
    assert_eq!(kinds(stream.anomalies()), [ws::COMPLETED_WITHOUT_STARTED]);
    assert_eq!(wakeup(&stream, ALPHA).state, ws::PENDING);
    assert_row_3(&events);
}

#[test]
fn test_a_missing_completed_leaves_the_bracket_open_and_owned() {
    let mut events = p5();
    events.remove(32);
    let stream = stream_of(&events);
    assert!(stream.anomalies().is_empty());
    assert_eq!(
        field(&stream.owned_work(), "open_brackets"),
        &strings([Y_UUID])
    );
    assert!(!stream.quiescent());
    assert_eq!(
        reason(&classify_at(&events, Ending::Eof).2),
        ws::REASON_STDIN_CLOSED_WHILE_WAITING
    );
    let (_, _, diagnosis) = classify_settled(&events, [ALPHA]);
    assert_eq!(reason(&diagnosis), ws::REASON_OWNED_WORK_KILLED);
    assert!(list(field(&diagnosis, "command_lifecycle_anomalies")).is_empty());
}

#[test]
fn test_a_duplicated_started_while_open_and_after_completed() {
    let mut while_open = p5();
    while_open.insert(14, while_open[13].clone());
    let mut after = p5();
    after.extend([lc(X_UUID, "started"), lc(X_UUID, "completed")]);
    for (name, events) in [("while open", &while_open), ("after completed", &after)] {
        let stream = stream_of(events);
        assert_eq!(kinds(stream.anomalies()), [ws::DUPLICATE_STARTED], "{name}");
        assert_row_3(events);
    }
    assert_eq!(
        wakeup(&stream_of(&while_open[..26]), ALPHA).state,
        ws::PENDING
    );
    assert_eq!(
        stream_of(&after).brackets().last().unwrap().state,
        ws::IRREGULAR
    );
}

#[test]
fn test_a_duplicated_completed_is_completed_without_started() {
    let mut events = p5();
    events.insert(25, events[24].clone());
    let stream = stream_of(&events);
    assert_eq!(kinds(stream.anomalies()), [ws::COMPLETED_WITHOUT_STARTED]);
    assert_eq!(wakeup(&stream, ALPHA).state, ws::FIRE_MATCHED);
    assert_row_3(&events);
}

#[test]
fn test_a_command_uuid_reused_by_a_later_fire() {
    let mut events = p5();
    for index in [25, 32] {
        set(&mut events[index], "command_uuid", s(X_UUID));
    }
    let stream = stream_of(&events);
    assert_eq!(kinds(stream.anomalies()), [ws::DUPLICATE_STARTED]);
    assert_eq!(wakeup(&stream, BRAVO).state, ws::PENDING);
    assert_row_3(&events);
}

#[test]
fn test_completed_before_started() {
    let mut events = p5();
    let completed = events.remove(24);
    events.insert(13, completed);
    let stream = stream_of(&events);
    assert_eq!(
        kinds(stream.anomalies())[..2],
        [ws::COMPLETED_WITHOUT_STARTED, ws::DUPLICATE_STARTED]
    );
    assert_eq!(wakeup(&stream, ALPHA).state, ws::PENDING);
    assert_row_3(&events);
}

#[test]
fn test_a_completed_delayed_past_the_next_turns_opening() {
    let mut events = p5();
    events.truncate(25);
    events.splice(24..24, turn(None, vec![]));
    let stream = stream_of(&events);
    assert_eq!(kinds(stream.anomalies()), [ws::MULTIPLE_BRACKETED_TURNS]);
    assert_eq!(wakeup(&stream, ALPHA).state, ws::PENDING);
    assert_row_3(&events);
}

#[test]
fn test_a_completed_delayed_but_in_order_is_regular_and_matches_only_at_completed() {
    let mut events = p5();
    events.splice(
        24..24,
        [
            tasks_changed(&[]),
            json(r#"{"type":"rate_limit_event"}"#),
            json(r#"{"type":"system","subtype":"status"}"#),
        ],
    );
    let mut stream = WorkerStream::new();
    for (index, event) in events.iter().enumerate() {
        feed(&mut stream, event);
        if (24..=26).contains(&index) {
            assert_eq!(wakeup(&stream, ALPHA).state, ws::PENDING, "line {index}");
        }
    }
    assert_eq!(wakeup(&stream, ALPHA).state, ws::FIRE_MATCHED);
    assert!(stream.anomalies().is_empty());
}

#[test]
fn test_started_inside_an_open_turn() {
    let mut events = p5();
    let started = events.remove(13);
    events.insert(15, started);
    let stream = stream_of(&events);
    assert_eq!(kinds(stream.anomalies()), [ws::STARTED_MID_TURN]);
    assert_eq!(stream.brackets()[0].state, ws::IRREGULAR);
    assert_row_3(&events);
}

#[test]
fn test_two_overlapping_brackets_are_both_irregular_and_both_owned() {
    let mut events = p5();
    events.truncate(25);
    events.insert(14, lc("Z", "started"));
    events.push(lc("Z", "completed"));
    let mut stream = WorkerStream::new();
    for (index, event) in events.iter().enumerate() {
        feed(&mut stream, event);
        if index == 25 {
            assert_eq!(
                field(&stream.owned_work(), "open_brackets"),
                &strings(["Z"])
            );
            assert!(!stream.quiescent());
        }
    }
    assert_eq!(
        kinds(stream.anomalies()),
        [ws::OVERLAPPING_BRACKETS, ws::OVERLAPPING_BRACKETS]
    );
    let states: BTreeSet<_> = stream.brackets().iter().map(|b| b.state).collect();
    assert_eq!(states, BTreeSet::from([ws::IRREGULAR]));
    assert!(stream.brackets()[0].matched_wakeup.is_none());
    assert_eq!(wakeup(&stream, ALPHA).state, ws::PENDING);
    assert_row_3(&events);
}

#[test]
fn test_a_pair_with_no_turn_and_a_pair_around_two_turns() {
    let empty = [p5(), vec![lc("Z", "started"), lc("Z", "completed")]].concat();
    assert_eq!(
        kinds(stream_of(&empty).anomalies()),
        [ws::NO_BRACKETED_TURN]
    );
    let two = [
        p5(),
        vec![lc("Z", "started")],
        turn(None, vec![]),
        turn(None, vec![]),
        vec![lc("Z", "completed")],
    ]
    .concat();
    assert_eq!(
        kinds(stream_of(&two).anomalies()),
        [ws::MULTIPLE_BRACKETED_TURNS]
    );
    assert_row_3(&empty);
    assert_row_3(&two);
}

#[test]
fn test_a_bracket_around_a_task_completion_turn_with_no_wakeup_is_unmatched() {
    let mut events = load("p3_streaming_background_bash");
    events.insert(16, lc("T", "started"));
    events.push(lc("T", "completed"));
    assert_eq!(
        kinds(stream_of(&events).anomalies()),
        [ws::UNMATCHED_BRACKET]
    );
    assert_row_3(&events);
}

#[test]
fn test_a_malformed_lifecycle_event_opens_and_closes_nothing() {
    let cases = [
        ("no command_uuid", lifecycle(None, Some("started"))),
        (
            "a non-string command_uuid",
            lifecycle(Some(Value::int(7)), Some("started")),
        ),
        ("an empty command_uuid", lc("", "started")),
        ("state running", lc("Z", "running")),
        ("no state", lifecycle(Some(s("Z")), None)),
    ];
    for (name, event) in cases {
        let mut events = p5();
        events.insert(24, event);
        let stream = stream_of(&events);
        assert_eq!(
            kinds(stream.anomalies()),
            [ws::MALFORMED_LIFECYCLE_EVENT],
            "{name}"
        );
        let ids: Vec<_> = stream
            .brackets()
            .iter()
            .map(|b| b.command_uuid.as_str())
            .collect();
        assert_eq!(ids, [X_UUID, Y_UUID], "{name}");
        let states: BTreeSet<_> = stream.brackets().iter().map(|b| b.state).collect();
        assert_eq!(states, BTreeSet::from([ws::CLOSED_REGULAR]), "{name}");
        assert_row_3(&events);
    }
}

#[test]
fn test_an_early_anomaly_is_sticky_with_the_later_rows_secondary() {
    let events = [vec![lc("Z", "completed")], turn(0, vec![])].concat();
    let (outcome, _, diagnosis) = classify(&events);
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::AMBIGUOUS, ws::REASON_LIFECYCLE_IRREGULAR)
    );
    assert!(list(field(&diagnosis, "secondary_reasons")).is_empty());
    let (_, _, diagnosis) = classify_at(&events, Ending::Eof);
    assert_eq!(reason(&diagnosis), ws::REASON_LIFECYCLE_IRREGULAR);
    assert_eq!(
        field(&diagnosis, "secondary_reasons"),
        &strings([ws::REASON_STDIN_CLOSED_WHILE_WAITING])
    );
    assert_eq!(
        field(
            &list(field(&diagnosis, "command_lifecycle_anomalies"))[0],
            "offset"
        ),
        &Value::int(0)
    );
}

#[test]
fn test_three_sequential_brackets_match_three_wakeups_in_due_order() {
    let body = [
        schedule("A", 0),
        schedule_with("B", 1, Some(199), 60, false),
        schedule_with("C", 2, Some(298), 60, false),
    ]
    .concat();
    let events = [
        turn(0, body),
        fire("f1", 100, vec![]),
        fire("f2", 200, vec![]),
        fire("f3", 300, vec![]),
    ]
    .concat();
    let stream = stream_of(&events);
    let matches: Vec<_> = stream
        .brackets()
        .iter()
        .map(|b| (b.command_uuid.as_str(), b.matched_wakeup.as_deref()))
        .collect();
    assert_eq!(
        matches,
        [("f1", Some("A")), ("f2", Some("B")), ("f3", Some("C"))]
    );
    assert!(stream.anomalies().is_empty());
}

#[test]
fn test_one_bracket_after_two_due_times_matches_the_earliest_and_leaves_the_other() {
    let body = [
        schedule_with("A", 0, Some(150), 60, false),
        schedule_with("B", 1, Some(99), 60, false),
    ]
    .concat();
    let stream = stream_of(&[turn(0, body), fire("f", 200, vec![])].concat());
    assert_eq!(stream.brackets()[0].matched_wakeup.as_deref(), Some("B"));
    assert_eq!(
        (wakeup(&stream, "A").state, wakeup(&stream, "B").state),
        (ws::PENDING, ws::FIRE_MATCHED)
    );
}

/// An open bracket owns work on either side of the turn it encloses.
#[test]
fn test_open_brackets_are_owned_work_at_every_chunking() {
    let data = text(&p5());
    let line_ends: Vec<_> = data
        .bytes()
        .enumerate()
        .filter(|&(_, byte)| byte == b'\n')
        .map(|(i, _)| i + 1)
        .collect();
    let mut seed = 7;
    for size in [
        Some(1),
        Some(5),
        Some(64),
        Some(1000),
        Some(data.len()),
        None,
    ] {
        let mut stream = WorkerStream::new();
        for chunk in chunks(data.as_bytes(), || {
            size.unwrap_or_else(|| random_size(&mut seed, 400))
        }) {
            stream.feed(chunk).unwrap();
            let lines = line_ends.partition_point(|&end| end <= stream.offset());
            if matches!(lines.checked_sub(1), Some(13 | 23 | 31)) {
                assert!(
                    !list(field(&stream.owned_work(), "open_brackets")).is_empty(),
                    "{size:?}"
                );
                assert!(!stream.quiescent(), "{size:?}");
            }
        }
    }
}
