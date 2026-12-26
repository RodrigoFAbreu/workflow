use super::*;

#[test]
fn test_an_overdue_wakeup_whose_ending_killed_a_task_is_wakeup_not_delivered() {
    let mut body = schedule("W", 0);
    body.push(tasks_changed(&["t1"]));
    let mut events = turn(0, body);
    let ending = offset_of(&events, events.len());
    events.push(tasks_changed(&[]));
    events.extend(task_end("t1", "killed"));
    let (outcome, _, diagnosis) = replay(
        &events,
        ws::STREAMING,
        Ending::Offset(ending),
        Some(0),
        SupervisorFacts {
            wakeup_overdue_declared_at: s(&ts(500)),
            ..SupervisorFacts::default()
        },
    );
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::AMBIGUOUS, ws::REASON_WAKEUP_NOT_DELIVERED)
    );
    assert!(list(field(&diagnosis, "secondary_reasons")).contains(&s(ws::REASON_OWNED_WORK_KILLED)));
}

#[test]
fn test_a_streaming_eof_with_no_ending_offset_is_stdin_closed_while_waiting() {
    let killed = [
        turn(0, vec![tasks_changed(&["t1"])]),
        vec![tasks_changed(&[])],
        task_end("t1", "killed"),
    ]
    .concat();
    let pending = turn(0, schedule("W", 0));
    for (name, events) in [("killed task", killed), ("pending wakeup", pending)] {
        let (outcome, _, diagnosis) = classify_at(&events, Ending::Eof);
        assert_eq!(
            (outcome, reason(&diagnosis)),
            (ws::AMBIGUOUS, ws::REASON_STDIN_CLOSED_WHILE_WAITING),
            "{name}"
        );
        assert_eq!(
            field(&diagnosis, "secondary_reasons"),
            &strings([ws::REASON_OWNED_WORK_KILLED]),
            "{name}"
        );
    }
}

#[test]
fn test_an_overdue_second_wakeup_with_an_unsettled_matched_one_records_it_as_secondary() {
    let events = [
        turn(0, schedule("W", 0)),
        fire("fw", 100, schedule("W2", 101)),
    ]
    .concat();
    let stream = stream_of(&events);
    assert_eq!(wakeup(&stream, "W").state, ws::FIRE_MATCHED);
    let (_, _, diagnosis) = classify_with_facts(
        &events,
        SupervisorFacts {
            wakeup_overdue_declared_at: s(&ts(600)),
            ..SupervisorFacts::default()
        },
    );
    assert_eq!(reason(&diagnosis), ws::REASON_WAKEUP_NOT_DELIVERED);
    assert_eq!(
        field(&diagnosis, "secondary_reasons"),
        &strings([ws::REASON_OWNED_WORK_KILLED])
    );
    assert_eq!(
        field(&diagnosis, "owned_work_at_exit.fire_matched_wakeups"),
        &strings(["W"])
    );
}

#[test]
fn test_an_unterminated_bracket_fact_is_row_4_with_a_killed_task_secondary() {
    let mut events = turn(0, vec![tasks_changed(&["t1"])]);
    events.push(lc("open", "started"));
    let ending = offset_of(&events, events.len());
    events.push(tasks_changed(&[]));
    events.extend(task_end("t1", "killed"));
    let (outcome, _, diagnosis) = replay(
        &events,
        ws::STREAMING,
        Ending::Offset(ending),
        Some(0),
        SupervisorFacts {
            command_lifecycle_overdue_declared_at: s(&ts(400)),
            ..SupervisorFacts::default()
        },
    );
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::AMBIGUOUS, ws::REASON_LIFECYCLE_UNTERMINATED)
    );
    assert_eq!(
        field(&diagnosis, "secondary_reasons"),
        &strings([ws::REASON_OWNED_WORK_KILLED])
    );
}

#[test]
fn test_timeout_signal_and_exit_status_come_first() {
    let clean = turn(0, vec![]);
    let timed_out = SupervisorFacts {
        timed_out: Value::Bool(true),
        ..SupervisorFacts::default()
    };
    assert_eq!(
        reason(&classify_with_facts(&clean, timed_out).2),
        ws::REASON_TIMEOUT
    );
    let with_status = |status| {
        replay(
            &clean,
            ws::STREAMING,
            Ending::End,
            status,
            SupervisorFacts::default(),
        )
    };
    assert_eq!(reason(&with_status(Some(-9)).2), ws::REASON_SIGNAL);
    assert_eq!(with_status(Some(3)).0, ws::FAILURE);
    let unknown = with_status(None).2;
    assert_eq!(
        (reason(&unknown), field(&unknown, "exit_status_known")),
        (ws::REASON_QUIESCENT, &Value::Bool(false))
    );
}
