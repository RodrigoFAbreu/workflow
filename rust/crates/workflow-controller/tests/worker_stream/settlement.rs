use super::*;

#[test]
fn test_a_stop_after_a_clean_fire_settles_the_matched_wakeup() {
    let events = [
        turn(0, schedule("W", 0)),
        fire("f", 101, vec![]),
        turn(130, stop("S", 130, 0)),
    ]
    .concat();
    let stream = stream_of(&events);
    assert!(stream.anomalies().is_empty());
    let wakeup = wakeup(&stream, "W");
    assert_eq!(
        (wakeup.state, wakeup.settled_by),
        (ws::SETTLED, Some("stop"))
    );
    assert!(stream.quiescent());
}

fn p5_stop_inside_alpha(nested: bool, cancelled: i64) -> Vec<Value> {
    let mut events = p5();
    events.truncate(25);
    let mut stop_pair = stop("toolu_stop", 0, cancelled);
    for event in &mut stop_pair {
        set(event, "timestamp", s("2026-09-25T15:38:03.500Z"));
    }
    events.splice(20..20, stop_pair);
    if !nested {
        events.drain(18..20);
    }
    events
}

#[test]
fn test_a_stop_inside_a_fire_turn_settles_with_its_provisional_match() {
    for (nested, cancelled) in [(true, 1), (false, 0)] {
        let events = p5_stop_inside_alpha(nested, cancelled);
        let stream = stream_of(&events);
        assert!(stream.anomalies().is_empty(), "nested: {nested}");
        let [bracket] = stream.brackets() else {
            panic!("expected one bracket, nested: {nested}");
        };
        assert_eq!(
            (
                bracket.state,
                bracket.provisional.as_deref(),
                bracket.matched_wakeup.as_deref()
            ),
            (ws::CLOSED_REGULAR, Some(ALPHA), Some(ALPHA)),
            "nested: {nested}"
        );
        assert_eq!(
            field(&stream.wakeup_stops()[0], "expected_count"),
            &Value::int(cancelled),
            "nested: {nested}"
        );
        let alpha = wakeup(&stream, ALPHA);
        assert_eq!(
            (
                alpha.settled_by,
                field(&alpha.settle_detail, "command_uuid")
            ),
            (Some("stop"), &s(X_UUID)),
            "nested: {nested}"
        );
        if nested {
            let bravo = wakeup(&stream, BRAVO);
            assert_eq!(bravo.settled_by, Some("stop"));
            assert!(bravo.settle_detail.get("command_uuid").is_none());
        }
        assert!(stream.quiescent(), "nested: {nested}");
        assert_eq!(classify(&events).0, ws::SUCCESS, "nested: {nested}");
    }
}

#[test]
fn test_a_harness_still_counting_the_running_wakeup_is_a_count_mismatch() {
    let events = p5_stop_inside_alpha(false, 1);
    let stream = stream_of(&events);
    assert_eq!(kinds(stream.anomalies()), [ws::WAKEUP_COUNT_MISMATCH]);
    assert_eq!(field(&stream.anomalies()[0], "command_uuid"), &s(X_UUID));
    assert_eq!(stream.brackets()[0].state, ws::CLOSED_REGULAR);
    assert_eq!(reason(&classify(&events).2), ws::REASON_LIFECYCLE_IRREGULAR);
}

#[test]
fn test_the_wrong_match_variant_has_no_candidate_and_no_mismatch_but_is_unmatched() {
    let events = [
        dangerous_prefix(150, false, None),
        fire("real", 200, stop("S", 200, 0)),
    ]
    .concat();
    let stream = stream_of(&events);
    assert_eq!(kinds(stream.anomalies()), [ws::UNMATCHED_BRACKET]);
    assert_eq!(
        field(&stream.wakeup_stops()[0], "expected_count"),
        &Value::int(0)
    );
    assert!(stream.brackets().last().unwrap().provisional.is_none());
    assert_eq!(reason(&classify(&events).2), ws::REASON_LIFECYCLE_IRREGULAR);
}

#[test]
fn test_the_spurious_bracket_variant_is_a_count_mismatch() {
    let stream = stream_of(&dangerous_prefix(150, false, Some(1)));
    assert_eq!(stream.brackets()[0].provisional.as_deref(), Some("W"));
    assert_eq!(kinds(stream.anomalies()), [ws::WAKEUP_COUNT_MISMATCH]);
    assert_eq!(
        field(&stream.wakeup_stops()[0], "expected_count"),
        &Value::int(0)
    );
}

#[test]
fn test_a_stop_inside_an_already_broken_bracket_fixes_no_provisional_match() {
    let second_turn = [
        turn(0, schedule("W", 0)),
        vec![lc("b", "started")],
        turn(None, vec![]),
        turn(120, stop("S", 120, 0)),
        vec![lc("b", "completed")],
    ]
    .concat();
    let second_bracket = [
        turn(0, schedule("W", 0)),
        vec![lc("b", "started"), lc("c", "started")],
        turn(120, stop("S", 120, 0)),
        vec![lc("b", "completed"), lc("c", "completed")],
    ]
    .concat();
    for (name, events) in [
        ("second turn", second_turn),
        ("second open bracket", second_bracket),
    ] {
        let stream = stream_of(&events);
        assert!(stream.brackets()[0].provisional.is_none(), "{name}");
        assert_eq!(
            field(&stream.wakeup_stops()[0], "expected_count"),
            &Value::int(1),
            "{name}"
        );
        assert!(
            kinds(stream.anomalies()).contains(&ws::WAKEUP_COUNT_MISMATCH),
            "{name}"
        );
    }
}

#[test]
fn test_the_count_comparison() {
    let base = turn(0, schedule("W", 0));
    let cases = [
        ("higher", Some(Value::int(2)), true, true),
        ("lower", Some(Value::int(0)), true, true),
        ("equal", Some(Value::int(1)), false, true),
        ("missing", None, false, false),
        ("non-integer", Some(s("1")), false, false),
        ("boolean", Some(Value::Bool(true)), false, false),
        ("float", Some(Value::Float(1.0)), false, false),
    ];
    for (name, cancelled, mismatch, compared) in cases {
        let events = [base.clone(), turn(10, stop_with("S", 10, cancelled, false))].concat();
        let stream = stream_of(&events);
        let expected: &[_] = if mismatch {
            &[ws::WAKEUP_COUNT_MISMATCH]
        } else {
            &[]
        };
        assert_eq!(kinds(stream.anomalies()), expected, "{name}");
        assert_eq!(wakeup(&stream, "W").state, ws::SETTLED, "{name}");
        assert_eq!(
            field(&stream.wakeup_stops()[0], "compared"),
            &Value::Bool(compared),
            "{name}"
        );
    }
}

#[test]
fn test_an_is_error_stop_settles_nothing() {
    let events = [
        turn(0, schedule("W", 0)),
        turn(10, stop_with("S", 10, Some(Value::int(0)), true)),
    ]
    .concat();
    let stream = stream_of(&events);
    assert_eq!(wakeup(&stream, "W").state, ws::PENDING);
    assert_eq!(
        field(&stream.wakeup_stops()[0], "is_error"),
        &Value::Bool(true)
    );
}

#[test]
fn test_a_successful_stop_settles_pending_and_fire_matched_alike() {
    let events = [
        turn(0, schedule("A", 0)),
        fire("f", 100, schedule("B", 101)),
        turn(110, stop("S", 110, 1)),
    ]
    .concat();
    let stream = stream_of(&events);
    let states: BTreeSet<_> = stream.wakeups().iter().map(|w| w.state).collect();
    assert_eq!(states, BTreeSet::from([ws::SETTLED]));
    assert!(stream.anomalies().is_empty());
}

#[test]
fn test_settled_wakeups_naming_a_pending_or_unknown_wakeup_is_ignored() {
    let events = turn(0, schedule("W", 0));
    let stream =
        ws::read_stream(text(&events).as_bytes(), Some(&settlements(["W", "nope"]))).unwrap();
    assert_eq!(wakeup(&stream, "W").state, ws::PENDING);
    let (_, _, diagnosis) = classify_settled(&events, ["W", "nope"]);
    assert_eq!(
        field(&diagnosis, "ignored_settlements"),
        &Value::List(vec![
            obj([("tool_use_id", s("W")), ("wakeup_state", s(ws::PENDING))]),
            obj([("tool_use_id", s("nope")), ("wakeup_state", Value::None)]),
        ])
    );
}

#[test]
fn test_an_unsettled_matched_wakeup_at_exit_is_row_7() {
    let events = [turn(0, schedule("W", 0)), fire("f", 100, vec![])].concat();
    assert_eq!(reason(&classify(&events).2), ws::REASON_OWNED_WORK_KILLED);
    let (_, _, diagnosis) = classify_at(&events, Ending::Eof);
    assert_eq!(
        (reason(&diagnosis), field(&diagnosis, "secondary_reasons")),
        (
            ws::REASON_STDIN_CLOSED_WHILE_WAITING,
            &strings([ws::REASON_OWNED_WORK_KILLED])
        )
    );
    assert_eq!(classify_settled(&events, ["W"]).0, ws::SUCCESS);
}

#[test]
fn test_an_errored_schedule_is_not_pending() {
    let stream = stream_of(&turn(0, schedule_with("W", 0, Some(100), 60, true)));
    assert!(stream.wakeups().is_empty());
    assert!(stream.quiescent());
}
