use super::*;

fn cap(percent: i64, lease: i64) -> Limits {
    Limits {
        repository_cap_percent: n(percent),
        reservation_seconds: n(lease),
        ..Limits::default()
    }
}

#[test]
fn unknown_completion_replaces_current_liability() {
    for cached in [false, true] {
        let root = Root::new();
        root.seed(10, 2);
        let token = root.admit(NOW, &cap(10, 5 * HOUR)).token.unwrap();
        let after = FIVE_RESET + 60;
        renew(root.path(), &token, &n(5 * HOUR), &n(after)).unwrap();
        let outstanding = |record: &Value| {
            repository_outstanding(record, PROVIDER_CLAUDE, &text("/repo"), &n(after)).unwrap()
        };
        assert_eq!(outstanding(&root.record()), n(8));
        let end = if cached {
            obj([(FIVE_HOUR, reading(FIVE_HOUR, 12.0, FIVE_RESET, NOW))])
        } else {
            json("{}")
        };
        let entry = root
            .complete(&token, after, &end, &Value::None, &Value::None)
            .entry
            .unwrap();
        assert_eq!(field(&entry, "delta"), &text("unknown"));
        let record = root.record();
        assert_eq!(outstanding(&record), n(0));
        assert_eq!(repo_charge(&record, after), n(8));
        let second = root.admit_as(after, &cap(10, 7200), &text("/repo"), &text("run-2"), &[]);
        assert_eq!(second.hold.unwrap().window, "repository_cap");
    }
}

#[test]
fn replay_matches_stream_completion() {
    for (first, last, week_reset, seed_five, seed_weekly) in [
        (Some(10), 25, WEEK_RESET, 20, 20),
        (None, 12, NEXT_WEEK, 10, 2),
    ] {
        let finished = NOW + 600;
        let mut block = obj([
            ("five_hour_end", n(last)),
            ("end_window_resets_at", n(FIVE_RESET)),
            ("end_observed_at", n(finished)),
            ("weekly_end", n(if first.is_some() { 21 } else { 3 })),
            ("weekly_end_resets_at", n(week_reset)),
        ]);
        let start = if let Some(first) = first {
            edit(&mut block, &["five_hour_first"], Some(n(first)));
            edit(
                &mut block,
                &["five_hour_first_resets_at"],
                Some(n(FIVE_RESET)),
            );
            obj([(
                FIVE_HOUR,
                reading(FIVE_HOUR, first as f64, FIVE_RESET, NOW + 10),
            )])
        } else {
            json("{}")
        };
        let run = |end: &Value, block: &Value, start: &Value| {
            let root = Root::new();
            root.seed(seed_five, seed_weekly);
            root.complete(&root.token(), finished, end, block, start)
                .entry
                .unwrap()
        };
        let weekly = if first.is_some() { 21 } else { 3 };
        let end = Value::List(end_at(last, weekly, finished, FIVE_RESET, week_reset).into());
        let normal = run(&end, &Value::None, &start);
        let replay = run(&Value::None, &block, &Value::None);
        if first.is_some() {
            assert_eq!(field(&normal, "charged"), &n(15));
        } else {
            assert_eq!(field(&normal, WEEKLY), &Value::None);
            assert_eq!(field(&normal, "weekly_after_reset"), &n(3));
        }
        for field_name in [
            FIVE_HOUR,
            WEEKLY,
            "five_hour_after_reset",
            "weekly_after_reset",
            "charged",
            "delta",
        ] {
            assert_eq!(
                field(&replay, field_name),
                field(&normal, field_name),
                "{field_name}"
            );
        }
    }
}

#[test]
fn unknown_charge_accumulates_with_later_measurement() {
    for (lapse, replay) in [(false, false), (true, false), (true, true)] {
        let root = Root::new();
        root.seed(10, 2);
        let token = root
            .admit(NOW, &cap(18, if lapse { HOUR } else { 5 * HOUR }))
            .token
            .unwrap();
        if lapse {
            root.admit_as(
                FIVE_RESET - HOUR,
                &Limits::default(),
                &text("/other"),
                &text("run-other"),
                &[],
            );
            assert!(field(&root.record(), "lapsed").get(&token).is_some());
        }
        let after = FIVE_RESET + 600;
        if replay {
            assert!(bind_job(root.path(), &token, "j1", &n(NOW)).unwrap());
            let job = json(
                r#"{"status":"FAILED","expected_transition":{},"usage":{"accounting":"open"}}"#,
            );
            let settled = settle_pending(
                root.path(),
                &|_| Ok(Some(job.clone())),
                &|job| Ok(job.get("expected_transition").is_none()),
                &|job| Ok(field(job, "status") == &text("FAILED")),
                &n(after),
            )
            .unwrap();
            assert_eq!(
                settled.iter().map(|s| s.action).collect::<Vec<_>>(),
                ["unknown"]
            );
        } else {
            root.complete(&token, after, &json("{}"), &Value::None, &Value::None);
        }
        let record = root.record();
        let reset = at(
            &record,
            &[
                "spend",
                "repository",
                PROVIDER_CLAUDE,
                "/repo",
                "window_resets_at",
            ],
        );
        assert!(same_window(reset, &n(NEXT_FIVE)).unwrap());
        let readings = end_at(0, 2, after, NEXT_FIVE, WEEK_RESET);
        let second = root
            .admit_as(
                after,
                &cap(100, 7200),
                &text("/repo"),
                &text("run-2"),
                &readings,
            )
            .token
            .unwrap();
        let end = Value::List(end_at(8, 3, after + 60, NEXT_FIVE, WEEK_RESET).into());
        root.complete(&second, after + 60, &end, &Value::None, &Value::None);
        assert_eq!(repo_charge(&root.record(), after + 60), n(16));
        let third = root.admit_as(
            after + 60,
            &cap(18, 7200),
            &text("/repo"),
            &text("run-3"),
            &[],
        );
        assert_eq!(third.hold.unwrap().window, "repository_cap");
    }
}

#[test]
fn legacy_block_omits_weekly_sample() {
    let root = Root::new();
    root.seed(10, 2);
    let block = obj([
        ("five_hour_end", n(12)),
        ("end_window_resets_at", n(FIVE_RESET)),
        ("end_observed_at", n(NOW + 600)),
        ("weekly_end", n(20)),
    ]);
    let entry = root
        .complete(&root.token(), NOW + 600, &Value::None, &block, &Value::None)
        .entry
        .unwrap();
    assert_eq!(field(&entry, WEEKLY), &Value::None);
    assert_eq!(field(&entry, "weekly_after_reset"), &Value::None);
    assert_eq!(field(&entry, FIVE_HOUR), &n(2));
    assert_eq!(
        current_forecast(&root.record(), &Limits::default())[1],
        Limits::default().default_job_weekly_percent
    );
}

fn pending_job() -> Value {
    obj([
        ("status", text("FAILED")),
        ("expected_transition", json("{}")),
        (
            "usage",
            obj([
                ("accounting", text("pending")),
                ("five_hour_end", n(16)),
                ("weekly_end", n(21)),
                ("end_window_resets_at", n(FIVE_RESET)),
            ]),
        ),
    ])
}

fn sweep_job(root: &Root, job: &Value, now: i64) -> Vec<Settled> {
    settle_pending(
        root.path(),
        &|id| Ok((id == "j1").then(|| job.clone())),
        &|job| Ok(job.get("expected_transition").is_none()),
        &|job| Ok(field(job, "status") == &text("FAILED")),
        &n(now),
    )
    .unwrap()
}

#[test]
fn sweep_after_completed_write_leaves_one_charge() {
    let root = Root::new();
    root.seed(10, 20);
    let token = root.token();
    assert!(bind_job(root.path(), &token, "j1", &n(NOW)).unwrap());
    let job = pending_job();
    root.complete(
        &token,
        NOW + 500,
        &Value::None,
        field(&job, "usage"),
        &Value::None,
    );
    assert!(sweep_job(&root, &job, NOW + 600).is_empty());
    assert_eq!(list(field(&root.record(), "ledger")).len(), 1);
    assert_eq!(
        token_state(root.path(), &token, &n(NOW + 600)).unwrap(),
        "settled"
    );
}

#[test]
fn pruned_settled_token_never_charges_twice() {
    let root = Root::new();
    root.seed(10, 20);
    let token = root.token();
    assert!(bind_job(root.path(), &token, "j1", &n(NOW)).unwrap());
    let job = pending_job();
    assert_eq!(sweep_job(&root, &job, NOW + 600)[0].action, "charged");
    let late = NOW + 95 * DAY;
    renew(root.path(), "nobody", &n(60), &n(late)).unwrap();
    assert_eq!(
        token_state(root.path(), &token, &n(late)).unwrap(),
        "orphan"
    );
    let result = root.complete(
        &token,
        late,
        &Value::None,
        field(&job, "usage"),
        &Value::None,
    );
    assert_eq!(result.status, COMPLETE_NOOP);
    assert!(list(field(&root.record(), "ledger")).is_empty());
}
