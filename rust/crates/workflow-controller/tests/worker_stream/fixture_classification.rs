use super::*;

#[test]
fn test_the_six_observed_failures_are_owned_work_killed_at_exit() {
    let jobs: [(&str, Option<&[&str]>); 6] = [
        (
            "job_8b244f42_implementing",
            Some(&["b2o2rkery", "bxc45j6ci"]),
        ),
        ("job_5d4a976a_implementing", Some(&["b7ut3yyj7"])),
        ("job_66988e17_self_reviewing", None),
        ("job_6082a90b_self_reviewing", None),
        ("job_cb43fe49_self_reviewing", None),
        ("job_12a9f268_applying_review_feedback", None),
    ];
    for (name, killed) in jobs {
        let (outcome, terminal, diagnosis) = classify_bytes(&raw(name), ws::PRINT, Some(0), None);
        assert_eq!(outcome, ws::AMBIGUOUS, "{name}");
        assert_eq!(reason(&diagnosis), ws::REASON_OWNED_WORK_KILLED, "{name}");
        assert!(
            list(field(&diagnosis, "command_lifecycle_anomalies")).is_empty(),
            "{name}"
        );
        assert!(terminal.is_some(), "{name}");
        let ids = list(field(&diagnosis, "tasks_killed_after_end"));
        assert!(!ids.is_empty(), "{name}");
        if let Some(killed) = killed {
            let actual: BTreeSet<_> = ids.iter().map(|id| as_str(id).unwrap()).collect();
            assert_eq!(actual, killed.iter().copied().collect(), "{name}");
        }
        for task_id in ids {
            let task = by_id(
                &diagnosis,
                "tasks_seen",
                "task_id",
                as_str(task_id).unwrap(),
            );
            assert!(
                matches!(
                    as_str(field(task, "final_status")),
                    Some("killed" | "stopped")
                ),
                "{name}"
            );
            assert_eq!(field(task, "ended"), &s("after_end"), "{name}");
            assert!(as_str(field(task, "description")).is_some(), "{name}");
        }
    }
}

#[test]
fn test_8b244f42_holds_a_pending_wakeup_at_exit_with_the_harness_stated_due_time() {
    let (_, _, diagnosis) =
        classify_bytes(&raw("job_8b244f42_implementing"), ws::PRINT, Some(0), None);
    let wakeup = only(field(&diagnosis, "wakeups_seen"));
    assert_eq!(field(wakeup, "state"), &s(ws::PENDING));
    assert_eq!(field(wakeup, "due_source"), &s("harness_stated"));
    assert_eq!(
        field(wakeup, "scheduled_at"),
        &s("2026-09-25T10:12:02.518Z")
    );
    assert_eq!(field(wakeup, "due_at"), &s("2026-09-25T10:32:59.518Z"));
    assert_eq!(
        list(field(&diagnosis, "owned_work_at_exit.pending_wakeups")),
        [field(wakeup, "tool_use_id").clone()]
    );
}

#[test]
fn test_2857a730_is_success_with_two_results() {
    let (outcome, terminal, diagnosis) =
        classify_bytes(&raw("job_2857a730_two_results"), ws::PRINT, Some(0), None);
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::SUCCESS, ws::REASON_QUIESCENT)
    );
    assert_eq!(field(&diagnosis, "result_count"), &Value::int(2));
    assert_eq!(field(&terminal.unwrap(), "origin.kind"), &s("peer"));
    assert_eq!(
        field(&list(field(&diagnosis, "results"))[1], "origin.kind"),
        &s("peer")
    );
}

#[test]
fn test_5d4a976a_mid_session_monitor_stop_ends_before_the_last_result() {
    let (_, _, diagnosis) =
        classify_bytes(&raw("job_5d4a976a_implementing"), ws::PRINT, Some(0), None);
    let monitor = by_id(&diagnosis, "tasks_seen", "task_id", "bw1ao4690");
    assert_eq!(
        (field(monitor, "final_status"), field(monitor, "ended")),
        (&s("stopped"), &s("before_end"))
    );
    let suite = by_id(&diagnosis, "tasks_seen", "task_id", "b7ut3yyj7");
    assert_eq!(
        (field(suite, "final_status"), field(suite, "ended")),
        (&s("stopped"), &s("after_end"))
    );
    assert_eq!(
        field(&diagnosis, "tasks_killed_after_end"),
        &strings(["b7ut3yyj7"])
    );
}

#[test]
fn test_p3_and_p4_are_success_after_a_waiting_phase() {
    for name in ["p3_streaming_background_bash", "p4_monitor"] {
        let events = load(name);
        let mut stream = WorkerStream::new();
        let mut waited = false;
        for event in &events {
            feed(&mut stream, event);
            waited |= !stream.turn_open()
                && stream.results().next().is_some()
                && !stream.open_tasks().is_empty();
        }
        assert!(waited, "{name}");
        let (outcome, _, diagnosis) = classify(&events);
        assert_eq!(
            (outcome, reason(&diagnosis)),
            (ws::SUCCESS, ws::REASON_QUIESCENT),
            "{name}"
        );
    }
}

#[test]
fn test_p5_wakeups_match_only_at_their_brackets_completed_and_stay_owned() {
    let events = p5();
    let mut stream = WorkerStream::new();
    let mut states = Vec::new();
    for event in &events {
        feed(&mut stream, event);
        states.push((
            find_wakeup(&stream, ALPHA).map(|w| w.state),
            find_wakeup(&stream, BRAVO).map(|w| w.state),
            stream.quiescent(),
        ));
    }
    assert_eq!(states[6].0, Some(ws::PENDING));
    assert_eq!(states[23].0, Some(ws::PENDING));
    assert_eq!(states[24].0, Some(ws::FIRE_MATCHED));
    assert_eq!(states[31].1, Some(ws::PENDING));
    assert_eq!(states[32].1, Some(ws::FIRE_MATCHED));
    assert!(states.iter().all(|(_, _, quiescent)| !quiescent));
    assert!(stream.anomalies().is_empty());
    let brackets: Vec<_> = stream
        .brackets()
        .iter()
        .map(|b| {
            (
                b.command_uuid.as_str(),
                b.state,
                b.matched_wakeup.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        brackets,
        [
            (X_UUID, ws::CLOSED_REGULAR, Some(ALPHA)),
            (Y_UUID, ws::CLOSED_REGULAR, Some(BRAVO))
        ]
    );
    settle(&mut stream, [ALPHA]);
    assert!(!stream.quiescent());
    settle(&mut stream, [BRAVO]);
    assert!(stream.quiescent());
    let (outcome, _, diagnosis) = classify_settled(&events, [ALPHA, BRAVO]);
    assert_eq!(outcome, ws::SUCCESS);
    let methods: BTreeSet<_> = list(field(&diagnosis, "wakeups_seen"))
        .iter()
        .map(|w| as_str(field(w, "settled_by")).unwrap())
        .collect();
    assert_eq!(methods, BTreeSet::from(["settle_window"]));
}

#[test]
fn test_p9_settles_by_stop_with_agreeing_counts() {
    let (outcome, _, diagnosis) = classify(&load("p9_wakeup_cancel"));
    assert_eq!(outcome, ws::SUCCESS);
    assert!(list(field(&diagnosis, "command_lifecycle_anomalies")).is_empty());
    let stop_entry = only(field(&diagnosis, "wakeup_stops"));
    assert_eq!(
        (
            field(stop_entry, "cancelled_wakeups"),
            field(stop_entry, "expected_count")
        ),
        (&Value::int(1), &Value::int(1))
    );
    let wakeup = only(field(&diagnosis, "wakeups_seen"));
    assert_eq!(
        (field(wakeup, "state"), field(wakeup, "settled_by")),
        (&s(ws::SETTLED), &s("stop"))
    );
}

#[test]
fn test_the_p12_fixtures_settle_by_a_stop_inside_the_fire_with_no_anomaly() {
    for (name, expected) in [
        ("p12_stop_inside_fire_single", 0),
        ("p12_stop_inside_fire_nested", 1),
    ] {
        let events = load(name);
        let alpha = events
            .iter()
            .filter(|e| e.get("type") == Some(&s("assistant")))
            .flat_map(|e| list(field(e, "message.content")))
            .find(|b| b.get("type") == Some(&s("tool_use")))
            .unwrap();
        let alpha = as_str(field(alpha, "id")).unwrap();
        let completed = events
            .iter()
            .position(|e| {
                e.get("type") == Some(&s("command_lifecycle"))
                    && e.get("state") == Some(&s("completed"))
            })
            .unwrap();
        let stream = stream_of(&events[..=completed]);
        assert!(stream.anomalies().is_empty(), "{name}");
        assert!(stream.quiescent(), "{name}");
        let [bracket] = stream.brackets() else {
            panic!("{name}: expected one bracket");
        };
        assert_eq!(
            (
                bracket.state,
                bracket.provisional.as_deref(),
                bracket.matched_wakeup.as_deref()
            ),
            (ws::CLOSED_REGULAR, Some(alpha), Some(alpha)),
            "{name}"
        );
        let [entry] = stream.wakeup_stops() else {
            panic!("{name}: expected one stop");
        };
        assert_eq!(
            field(entry, "expected_count"),
            &Value::int(expected),
            "{name}"
        );
        assert_eq!(
            field(entry, "cancelled_wakeups"),
            &Value::int(expected),
            "{name}"
        );
        assert_eq!(
            field(entry, "command_uuid"),
            &s(&bracket.command_uuid),
            "{name}"
        );
        let states: BTreeSet<_> = stream.wakeups().iter().map(|w| w.state).collect();
        let methods: BTreeSet<_> = stream.wakeups().iter().map(|w| w.settled_by).collect();
        assert_eq!(states, BTreeSet::from([ws::SETTLED]), "{name}");
        assert_eq!(methods, BTreeSet::from([Some("stop")]), "{name}");
        assert_eq!(
            field(&wakeup(&stream, alpha).settle_detail, "command_uuid"),
            &s(&bracket.command_uuid),
            "{name}"
        );
        let (outcome, _, diagnosis) = classify(&events);
        assert_eq!(
            (outcome, reason(&diagnosis)),
            (ws::SUCCESS, ws::REASON_QUIESCENT),
            "{name}"
        );
    }
}

/// Dropping non-structural events preserves the state and classification.
#[test]
fn test_dropping_the_six_non_structural_kinds_changes_no_state_or_classification() {
    fn dropped(event: &Value) -> bool {
        let kind = as_str(field(event, "type")).unwrap();
        let subtype = (kind == "system")
            .then(|| event.get("subtype").and_then(as_str))
            .flatten();
        ws::NON_STRUCTURAL_EVENTS.contains(&(kind, subtype))
    }

    fn summary<'a>(
        outcome: &'static str,
        diagnosis: &'a Value,
    ) -> (&'static str, [&'a Value; 3], Vec<&'a str>) {
        (
            outcome,
            ["reason", "secondary_reasons", "tasks_killed_after_end"]
                .map(|key| field(diagnosis, key)),
            kinds(list(field(diagnosis, "command_lifecycle_anomalies"))),
        )
    }

    for name in FIXTURES {
        let events = load(name);
        let kept: Vec<_> = events.iter().filter(|e| !dropped(e)).cloned().collect();
        assert!(kept.len() < events.len(), "{name}");
        assert_eq!(
            stream_of(&kept).snapshot(),
            stream_of(&events).snapshot(),
            "{name}"
        );
        let mode = if ["job_", "p1_", "p2_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            ws::PRINT
        } else {
            ws::STREAMING
        };
        let (kept_outcome, _, kept_diagnosis) = replay(
            &kept,
            mode,
            Ending::End,
            Some(0),
            SupervisorFacts::default(),
        );
        let (outcome, _, diagnosis) = replay(
            &events,
            mode,
            Ending::End,
            Some(0),
            SupervisorFacts::default(),
        );
        assert_eq!(
            summary(kept_outcome, &kept_diagnosis),
            summary(outcome, &diagnosis),
            "{name}"
        );
    }
}

#[test]
fn test_only_the_wakeup_fixtures_hold_brackets_and_none_holds_an_anomaly() {
    for name in FIXTURES {
        let stream = stream_of(&load(name));
        assert!(stream.anomalies().is_empty(), "{name}");
        assert!(stream.malformed_lines().is_empty(), "{name}");
        assert!(stream.unknown_events().is_empty(), "{name}");
        assert_eq!(
            !stream.brackets().is_empty(),
            name.starts_with("p5_") || name.starts_with("p12_"),
            "{name}"
        );
    }
}

#[test]
fn test_print_mode_never_gives_stdin_closed_while_waiting() {
    for name in FIXTURES {
        let (_, _, diagnosis) = replay(
            &load(name),
            ws::PRINT,
            Ending::End,
            Some(0),
            SupervisorFacts::default(),
        );
        assert_ne!(
            reason(&diagnosis),
            ws::REASON_STDIN_CLOSED_WHILE_WAITING,
            "{name}"
        );
        assert!(
            !list(field(&diagnosis, "secondary_reasons"))
                .contains(&s(ws::REASON_STDIN_CLOSED_WHILE_WAITING)),
            "{name}"
        );
    }
}
