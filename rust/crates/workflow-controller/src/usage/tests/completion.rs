use super::*;

#[test]
fn completion_ignores_stale_readings() {
    let root = Root::new();
    root.seed(10, 0);
    let token = root.token();
    let stale = obj([(FIVE_HOUR, reading(FIVE_HOUR, 12.0, FIVE_RESET, NOW))]);
    let entry = root
        .complete(&token, NOW + 600, &stale, &Value::None, &Value::None)
        .entry
        .unwrap();
    assert_eq!(field(&entry, "delta"), &text("unknown"));
    assert_eq!(field(&entry, "charged"), &n(8));
}

#[test]
fn completion_rejects_invalid_end_figures() {
    let after = FIVE_RESET + 60;
    let invalid_streams = [
        Value::List(vec![reading(FIVE_HOUR, -0.5, NEXT_FIVE, after)]),
        claude_event_readings(
            &json(&format!(r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","rateLimitType":"five_hour","utilization":1e10,"resetsAt":{NEXT_FIVE}}}}}"#)),
            &n(after),
            &text("test"),
        )
        .unwrap(),
    ];
    for (stream, percent) in invalid_streams.into_iter().zip([-0.5, 1e12]) {
        let weekly = if percent < 0.0 { -2.0 } else { percent };
        let block = obj([
            ("five_hour_end", Value::Float(percent)),
            ("weekly_end", Value::Float(weekly)),
            ("end_window_resets_at", n(NEXT_FIVE)),
            ("weekly_end_resets_at", n(WEEK_RESET)),
            ("end_observed_at", n(after)),
        ]);
        for (end, block) in [(&stream, &Value::None), (&Value::None, &block)] {
            let root = Root::new();
            root.seed(10, 20);
            let token = root.token();
            let entry = root
                .complete(&token, after, end, block, &Value::None)
                .entry
                .unwrap();
            for key in ["five_hour_after_reset", "weekly_after_reset"] {
                let value = field(&entry, key);
                assert!(
                    matches!(value, Value::None)
                        || value.py_repr().unwrap().parse::<f64>().unwrap() >= 0.0
                );
            }
            let record = root.record();
            let stored = list(field(&record, "ledger")).last().unwrap();
            let charge = field(stored, "charged")
                .py_repr()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!((0.0..=PERCENT_LIMIT).contains(&charge));
            assert!(
                repo_charge(&record, after)
                    .py_repr()
                    .unwrap()
                    .parse::<f64>()
                    .unwrap()
                    >= 0.0
            );
        }
    }
}

#[test]
fn completion_rolls_and_charges_the_correct_window() {
    let after = FIVE_RESET + 60;
    for (renew_first, give_end, expected_delta, expected_repo) in [
        (false, true, "after_reset", 3),
        (true, true, "after_reset", 3),
        (false, false, "unknown", 8),
    ] {
        let root = Root::new();
        root.seed(10, 20);
        let token = root.token();
        if renew_first || !give_end {
            record_reading(root.path(), &[reading(FIVE_HOUR, 2.0, NEXT_FIVE, after)]).unwrap();
        }
        let now = if renew_first {
            renew(root.path(), &token, &n(7200), &n(after)).unwrap();
            after + 5
        } else {
            after
        };
        let end = if give_end {
            Value::List(end_at(3, 21, now, NEXT_FIVE, WEEK_RESET).into())
        } else {
            json("{}")
        };
        let entry = root
            .complete(&token, now, &end, &Value::None, &Value::None)
            .entry
            .unwrap();
        assert_eq!(field(&entry, "delta"), &text(expected_delta));
        assert_eq!(field(&entry, "charged"), &n(8));
        assert_eq!(field(&entry, FIVE_HOUR), &Value::None);
        if give_end {
            assert_eq!(field(&entry, "five_hour_after_reset"), &n(3));
            assert_eq!(field(&entry, WEEKLY), &n(1));
        }
        assert_eq!(repo_charge(&root.record(), now), n(expected_repo));
        assert_eq!(run_charge(&root.record()), n(8));
    }
}

#[test]
fn completion_noops_ignore_the_job_block() {
    let root = Root::new();
    root.seed(0, 0);
    let block = json(r#"{"accounting":"pending","five_hour_end":50,"weekly_end":50,"charged":40}"#);
    let result = root.complete("ghost", NOW, &Value::None, &block, &Value::None);
    assert_eq!(
        (result.status, result.reason),
        (COMPLETE_NOOP, Some("unknown_token"))
    );
    let record = root.record();
    assert_eq!(field(&record, "ledger"), &json("[]"));
    assert_eq!(at(&record, &["spend", "run"]), &json("{}"));
    let history = || tail_lines(&root.path().join(EVENTS_FILE));
    assert_eq!(
        history()
            .iter()
            .map(|line| field(line, "event"))
            .collect::<Vec<_>>(),
        [&text("usage_complete_unknown_token")]
    );

    let root = Root::new();
    root.seed(0, 0);
    let token = root.token();
    root.complete(
        &token,
        NOW + 60,
        &end(12, 3, NOW + 60),
        &Value::None,
        &Value::None,
    );
    root.complete(&token, NOW + 70, &Value::None, &block, &Value::None);
    let events = tail_lines(&root.path().join(EVENTS_FILE));
    assert_eq!(
        events
            .iter()
            .map(|line| field(line, "event"))
            .collect::<Vec<_>>(),
        [&text("usage_complete_already_settled")]
    );

    let root = Root::new();
    root.seed(10, 0);
    let token = root.token();
    let result = complete(
        root.path(),
        &token,
        Completion {
            end_readings: &Value::None,
            outcome: OUTCOME_NOT_STARTED,
            now: &n(NOW + 5),
            usage_block: &Value::None,
            stream_start: &Value::None,
        },
    )
    .unwrap();
    assert_eq!(result.status, COMPLETE_NOT_STARTED);
    let record = root.record();
    assert_eq!(field(&record, "reservations"), &json("{}"));
    assert_eq!(field(&record, "ledger"), &json("[]"));
    assert_eq!(field(&record, "settled"), &json("{}"));
    assert_eq!(run_charge(&record), n(0));
}

#[test]
fn repeated_completion_ignores_new_end_readings() {
    for lease in [60, 7200] {
        let root = Root::new();
        root.seed(10, 0);
        let limits = Limits {
            reservation_seconds: n(lease),
            ..Limits::default()
        };
        let token = root.admit(NOW, &limits).token.unwrap();
        let first = root.complete(
            &token,
            NOW + 600,
            &end(16, 21, NOW + 600),
            &Value::None,
            &Value::None,
        );
        assert_eq!(first.status, COMPLETE_CHARGED);
        let repeat = root.complete(
            &token,
            NOW + 700,
            &end(30, 30, NOW + 700),
            &Value::None,
            &Value::None,
        );
        assert_eq!(
            (repeat.status, repeat.reason),
            (COMPLETE_NOOP, Some("already_settled"))
        );
        let record = root.record();
        assert_eq!(list(field(&record, "ledger")).len(), 1);
        assert_eq!(run_charge(&record), n(6));
    }
}

#[test]
fn completion_uses_only_end_figures_from_legacy_block() {
    let root = Root::new();
    root.seed(10, 20);
    let token = root.token();
    let block = obj([
        ("five_hour_end", n(15)),
        ("weekly_end", n(22)),
        ("end_window_resets_at", n(FIVE_RESET)),
        ("weekly_end_resets_at", n(WEEK_RESET)),
        ("end_observed_at", n(NOW + 300)),
        ("five_hour_start", n(99)),
    ]);
    let entry = root
        .complete(&token, NOW + 600, &Value::None, &block, &Value::None)
        .entry
        .unwrap();
    assert_eq!(field(&entry, "delta"), &text("measured"));
    assert_eq!(field(&entry, FIVE_HOUR), &n(5));
    assert_eq!(field(&entry, WEEKLY), &n(2));
}

#[test]
fn first_stream_reading_after_reset() {
    let finished = FIVE_RESET + 600;
    for (admitted, first, last, expected_delta, measured, after_reset, expected_charge) in [
        (FIVE_RESET + 60, 2, 7, "measured", n(5), Value::None, 5),
        (NOW, 5, 5, "after_reset", Value::None, n(5), 8),
    ] {
        for replay in [false, true] {
            let root = Root::new();
            root.seed(40, 20);
            let token = root.admit(admitted, &Limits::default()).token.unwrap();
            let block = obj([
                ("five_hour_end", n(last)),
                ("end_window_resets_at", n(NEXT_FIVE)),
                ("end_observed_at", n(finished)),
                ("weekly_end", n(21)),
                ("weekly_end_resets_at", n(WEEK_RESET)),
                ("five_hour_first", n(first)),
                ("five_hour_first_resets_at", n(NEXT_FIVE)),
            ]);
            let end = Value::List(end_at(last, 21, finished, NEXT_FIVE, WEEK_RESET).into());
            let start = obj([(
                FIVE_HOUR,
                reading(FIVE_HOUR, first as f64, NEXT_FIVE, FIVE_RESET + 70),
            )]);
            let entry = if replay {
                root.complete(&token, finished, &Value::None, &block, &Value::None)
            } else {
                root.complete(&token, finished, &end, &Value::None, &start)
            }
            .entry
            .unwrap();
            assert_eq!(field(&entry, "delta"), &text(expected_delta));
            assert_eq!(field(&entry, FIVE_HOUR), &measured);
            assert_eq!(field(&entry, "five_hour_after_reset"), &after_reset);
            assert_eq!(field(&entry, "charged"), &n(expected_charge));
            assert_eq!(
                current_forecast(&root.record(), &Limits::default())[0],
                n(expected_charge)
            );
        }
    }
}

#[test]
fn repository_spend_is_per_window() {
    let root = Root::new();
    root.seed(0, 0);
    for i in 0..2 {
        let token = root
            .admit_as(
                NOW,
                &Limits::default(),
                &text("/repo"),
                &text(format!("r{i}")),
                &[],
            )
            .token
            .unwrap();
        root.complete(
            &token,
            NOW + 600 + i,
            &end(4 * (i + 1), 1, NOW + 600 + i),
            &Value::None,
            &Value::None,
        );
    }
    let mut record = root.record();
    assert_eq!(repo_charge(&record, NOW + 700), n(8));
    assert_eq!(repo_charge(&record, FIVE_RESET + 1), n(0));
    charge_repository(
        &mut record,
        PROVIDER_CLAUDE,
        &text("/repo"),
        &n(FIVE_RESET - 5 * HOUR),
        &n(50),
        &n(NOW + 700),
    )
    .unwrap();
    assert_eq!(repo_charge(&record, NOW + 700), n(8));
    charge_repository(
        &mut record,
        PROVIDER_CLAUDE,
        &text("/repo"),
        &n(NEXT_FIVE),
        &n(2),
        &n(NOW + 700),
    )
    .unwrap();
    assert_eq!(repo_charge(&record, NOW + 700), n(2));
}
