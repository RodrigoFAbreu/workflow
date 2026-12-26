use std::{sync::Barrier, thread};

use super::*;

#[test]
fn merge_preserves_window_and_observation_order() {
    let codex =
        |percent, reset, observed| reading_for(PROVIDER_CODEX, WEEKLY, percent, reset, observed);
    let merged = merge_reading(
        &codex(17.0, WEEK_RESET + 1, 100),
        &codex(18.0, WEEK_RESET, 200),
    )
    .unwrap();
    assert_eq!(field(&merged, "percent"), &n(18));
    assert_eq!(field(&merged, "resets_at"), &n(WEEK_RESET + 1));

    let stored = reading(FIVE_HOUR, 5.0, NEXT_FIVE, NOW);
    let delayed = reading(FIVE_HOUR, 99.0, FIVE_RESET, NOW + 999);
    assert_eq!(merge_reading(&stored, &delayed).unwrap(), stored);
    let incoming = reading(FIVE_HOUR, 10.0, FIVE_RESET, NOW);
    for observed in [None, Some(Value::None), Some(n(NOW - 1))] {
        let mut stored = incoming.clone();
        edit(&mut stored, &["observed_at"], observed);
        assert_eq!(merge_reading(&stored, &incoming).unwrap(), incoming);
        assert_eq!(merge_reading(&incoming, &stored).unwrap(), incoming);
    }
}

#[test]
fn concurrent_reading_writers_preserve_the_higher_value() {
    let root = Root::new();
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        for percent in [30.0, 70.0] {
            let (root, barrier) = (&root, &barrier);
            scope.spawn(move || {
                barrier.wait();
                record_reading(root.path(), &[reading(FIVE_HOUR, percent, FIVE_RESET, NOW)])
                    .unwrap();
            });
        }
    });
    assert_eq!(
        at(
            &root.record(),
            &["readings", PROVIDER_CLAUDE, FIVE_HOUR, "percent"]
        ),
        &n(70)
    );
}

#[test]
fn unreadable_record_rejects_reading_update() {
    let root = Root::new();
    let path = root.path().join(USAGE_FILE);
    fs::write(&path, "{not json").unwrap();
    assert_refusal(record_reading(
        root.path(),
        &[reading(FIVE_HOUR, 1.0, FIVE_RESET, NOW)],
    ));
    assert_eq!(fs::read_to_string(path).unwrap(), "{not json");
}

fn refuse_damage(root: &Root, token: &str, damage: &Value) {
    let path = root.path().join(USAGE_FILE);
    let bytes = value::dumps(damage).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert_refusal(load_record(root.path()));
    assert_refusal(complete(
        root.path(),
        token,
        Completion {
            end_readings: &end(16, 21, NOW + 600),
            outcome: OUTCOME_OK,
            now: &n(NOW + 600),
            usage_block: &Value::None,
            stream_start: &Value::None,
        },
    ));
    assert_refusal(admit(
        root.path(),
        AdmissionRequest {
            provider: PROVIDER_CLAUDE,
            role: &text("implement"),
            model: &text("opus"),
            repository: &text("/repo"),
            run_id: &text("run-1"),
            limits: &Limits::default(),
            now: &n(NOW + 600),
            readings: &[],
            reserve: true,
        },
    ));
    assert_eq!(fs::read_to_string(path).unwrap(), bytes);
}

#[test]
fn damaged_records_are_refused_without_writes() {
    let root = Root::new();
    root.seed(10, 0);
    let finished = root.token();
    let live_before_completion = root.record();
    root.complete(
        &finished,
        NOW + 60,
        &end(8, 21, NOW + 60),
        &Value::None,
        &Value::None,
    );
    let token = root.admit(NOW + 120, &Limits::default()).token.unwrap();
    let good = root.record();

    for malformed in [
        r#"{"version":2,"spend":[]}"#,
        r#"{"version":2,"readings":[]}"#,
        r#"{"version":2,"ledger":{}}"#,
        r#"{"version":2,"reservations":{"t":5}}"#,
        r#"{"version":2,"settled":{"t":"now"}}"#,
        r#"{"version":2,"spend":{"run":{"claude":{"r":[]}}}}"#,
        r#"{"version":2,"readings":{"claude":{"five_hour":{"percent":"x"}}}}"#,
    ] {
        refuse_damage(&root, &token, &json(malformed));
    }

    let five = ["readings", PROVIDER_CLAUDE, FIVE_HOUR];
    let oversized = Value::Int(format!("1{}", "0".repeat(400)));
    let mutate = |path: &[&str], value| {
        let mut corrupt = good.clone();
        edit(&mut corrupt, path, value);
        refuse_damage(&root, &token, &corrupt);
    };
    for (field, invalid) in [
        ("observed_at", oversized.clone()),
        ("resets_at", n(1_790_000_000_000)),
        ("percent", Value::Float(f64::INFINITY)),
        ("percent", Value::Float(f64::NAN)),
    ] {
        mutate(&[five[0], five[1], five[2], field], Some(invalid));
    }
    for (path, invalid) in [
        (vec!["baseline"], Some(json("{}"))),
        (vec![FIVE_HOUR], None),
        (vec![FIVE_HOUR], Some(json(r#"{"amount":8}"#))),
        (vec!["baseline", FIVE_HOUR], Some(json("{}"))),
        (vec!["run_id"], Some(json(r#"["x"]"#))),
        (vec!["repository"], Some(n(5))),
        (vec![FIVE_HOUR, "amount"], Some(n(-8))),
        (vec!["rolled_over"], Some(n(-1))),
    ] {
        let mut full = vec!["reservations", &token];
        full.extend(path);
        mutate(&full, invalid);
    }
    for (key, invalid) in [
        (FIVE_HOUR, text("9")),
        ("model", json("[]")),
        (FIVE_HOUR, oversized),
        (FIVE_HOUR, n(-8)),
        ("charged", n(-8)),
    ] {
        let mut entry = list(field(&good, "ledger"))[0].clone();
        edit(&mut entry, &[key], Some(invalid));
        mutate(&["ledger"], Some(Value::List(vec![entry])));
    }
    mutate(
        &["spend", "run", PROVIDER_CLAUDE, "run-1", "charged"],
        Some(n(-8)),
    );
    mutate(
        &["spend", "repository", PROVIDER_CLAUDE, "/repo", "charged"],
        Some(n(-8)),
    );
    refuse_damage(&root, &token, &Value::None);
    for key in [
        "readings",
        "reservations",
        "lapsed",
        "ledger",
        "settled",
        "spend",
    ] {
        mutate(&[key], None);
    }
    for scope in ["run", "repository"] {
        mutate(&["spend", scope], None);
    }

    let original = at(&live_before_completion, &["reservations", &finished]);
    let mut settled_and_live = good.clone();
    edit(
        &mut settled_and_live,
        &["reservations", &finished],
        Some(original.clone()),
    );
    refuse_damage(&root, &finished, &settled_and_live);
    let mut lapsed = original.clone();
    edit(&mut lapsed, &["lapsed_at"], Some(n(NOW + 1)));
    let mut live_and_lapsed = live_before_completion;
    edit(&mut live_and_lapsed, &["lapsed", &finished], Some(lapsed));
    refuse_damage(&root, &finished, &live_and_lapsed);
    assert_eq!(list(field(&good, "ledger")).len(), 1);
}

#[test]
fn invalid_persisted_percent_is_refused() {
    let root = Root::new();
    root.seed(10, 0);
    let original = root.record();
    for invalid in [-0.5, PERCENT_LIMIT * 2.0] {
        let mut raw = original.clone();
        edit(
            &mut raw,
            &["readings", PROVIDER_CLAUDE, FIVE_HOUR, "percent"],
            Some(Value::Float(invalid)),
        );
        let path = root.path().join(USAGE_FILE);
        let bytes = value::dumps(&raw).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert_refusal(load_record(root.path()));
        assert_eq!(fs::read_to_string(path).unwrap(), bytes);
    }
}

fn shared_readings(root: &Root, now: i64) -> Value {
    let record = snapshot(root.path(), &n(now)).unwrap();
    current_readings(&record, PROVIDER_CLAUDE).unwrap()
}

#[test]
fn untimed_shared_readings_charge_the_forecast() {
    for (observed, claim_job_source) in [(None, false), (Some(Value::None), false), (None, true)] {
        let root = Root::new();
        root.seed(10, 0);
        let token = root.token();
        let mut raw = root.record();
        edit(
            &mut raw,
            &["readings", PROVIDER_CLAUDE, FIVE_HOUR, "observed_at"],
            observed,
        );
        if claim_job_source {
            edit(
                &mut raw,
                &["readings", PROVIDER_CLAUDE, FIVE_HOUR, "source"],
                Some(text("job-record")),
            );
        }
        save(root.path(), &raw).unwrap();
        if claim_job_source {
            assert_eq!(
                at(
                    &root.record(),
                    &["readings", PROVIDER_CLAUDE, FIVE_HOUR, "source"]
                ),
                &text("shared-record")
            );
        }
        let readings = shared_readings(&root, NOW + 60);
        let entry = root
            .complete(&token, NOW + 60, &readings, &Value::None, &Value::None)
            .entry
            .unwrap();
        assert_eq!(field(&entry, "delta"), &text("unknown"));
        assert_eq!(field(&entry, "charged"), &n(8));
        assert_eq!(run_charge(&root.record()), n(8));
        let again = root.complete(&token, NOW + 61, &readings, &Value::None, &Value::None);
        assert_eq!(
            (again.status, again.reason),
            (COMPLETE_NOOP, Some("already_settled"))
        );
        assert_eq!(run_charge(&root.record()), n(8));
    }
}

#[test]
fn persisted_identity_comes_from_keys() {
    for (key, damaged) in [
        ("window", None),
        ("window", Some(Value::None)),
        ("window", Some(json(r#"["x"]"#))),
        ("provider", Some(json(r#"["x"]"#))),
        ("provider", None),
    ] {
        let root = Root::new();
        root.seed(10, 0);
        let token = root.token();
        let mut raw = root.record();
        edit(
            &mut raw,
            &["readings", PROVIDER_CLAUDE, FIVE_HOUR, key],
            damaged,
        );
        save(root.path(), &raw).unwrap();
        let record = root.record();
        let restored = at(&record, &["readings", PROVIDER_CLAUDE, FIVE_HOUR]);
        assert_eq!(field(restored, "provider"), &text(PROVIDER_CLAUDE));
        assert_eq!(field(restored, "window"), &text(FIVE_HOUR));
        let result = root.complete(
            &token,
            NOW + 60,
            &shared_readings(&root, NOW + 60),
            &Value::None,
            &Value::None,
        );
        assert_eq!(result.status, COMPLETE_CHARGED);
    }
}

#[test]
fn forecast_defaults_and_measured_history() {
    let root = Root::new();
    let defaults = Limits::default();
    let custom = Limits {
        default_job_percent: n(3),
        default_job_weekly_percent: Value::Float(0.5),
        ..Limits::default()
    };
    assert_eq!(current_forecast(&root.record(), &defaults), [n(8), n(1)]);
    assert_eq!(
        current_forecast(&root.record(), &custom),
        [n(3), Value::Float(0.5)]
    );
    root.seed(0, 0);
    let token = root.token();
    root.complete(
        &token,
        NOW + 11,
        &end(4, 1, NOW + 11),
        &Value::None,
        &Value::None,
    );
    let record = root.record();
    assert_eq!(current_forecast(&record, &defaults), [n(4), n(1)]);
    for (provider, role) in [
        (PROVIDER_CLAUDE, "review-plan"),
        (PROVIDER_CODEX, "implement"),
    ] {
        assert_eq!(
            forecast(&record, provider, &text(role), &text("opus"), &defaults).unwrap(),
            [n(8), n(1)]
        );
    }
}

#[test]
fn forecast_history_changes_admission() {
    let root = Root::new();
    root.seed(0, 0);
    let token = root.token();
    root.complete(
        &token,
        NOW + 11,
        &end(30, 2, NOW + 11),
        &Value::None,
        &Value::None,
    );
    root.seed(60, 2);
    let admission = root.admit(NOW, &Limits::default());
    assert_eq!(admission.forecast, [n(30), n(2)]);
    assert!(admission.hold.is_some());
}

#[test]
fn forecast_ignores_absent_window_measurements() {
    let mut record = empty_record();
    let entries = [
        ("measured", n(2), Value::Float(0.5)),
        ("unknown", Value::None, Value::None),
        ("after_reset", Value::None, Value::None),
        ("abandoned", Value::None, Value::None),
        ("measured", n(4), Value::None),
    ];
    let ledger = entries.map(|(delta, five, weekly)| {
        obj([
            ("provider", text(PROVIDER_CLAUDE)),
            ("role", text("implement")),
            ("model", text("opus")),
            ("finished_at", n(NOW)),
            ("delta", text(delta)),
            (FIVE_HOUR, five),
            (WEEKLY, weekly),
        ])
    });
    edit(&mut record, &["ledger"], Some(Value::List(ledger.into())));
    assert_eq!(
        current_forecast(&record, &Limits::default()),
        [n(3), Value::Float(0.5)]
    );
}

#[test]
fn shared_caps_use_spend_and_outstanding_liability() {
    let root = Root::new();
    root.seed(0, 0);
    let limits = Limits {
        repository_cap_percent: n(20),
        ..Limits::default()
    };
    let token = admit(
        root.path(),
        AdmissionRequest {
            provider: PROVIDER_CLAUDE,
            role: &text("seed"),
            model: &text("opus"),
            repository: &text("/repo"),
            run_id: &text("x"),
            limits: &limits,
            now: &n(NOW),
            readings: &[],
            reserve: true,
        },
    )
    .unwrap()
    .token
    .unwrap();
    root.complete(
        &token,
        NOW + 5,
        &end(10, 1, NOW + 5),
        &Value::None,
        &Value::None,
    );
    let next = |run| root.admit_as(NOW + 10, &limits, &text("/repo"), &text(run), &[]);
    assert!(next("a").token.is_some());
    let hold = next("b").hold.unwrap();
    assert_eq!(
        (hold.window, hold.percent, hold.forecast, hold.outstanding),
        ("repository_cap", n(18), n(8), true)
    );

    let root = Root::new();
    root.seed(0, 0);
    let limits = Limits {
        run_cap_percent: n(10),
        ..Limits::default()
    };
    assert!(root.admit(NOW, &limits).token.is_some());
    assert_eq!(root.admit(NOW, &limits).hold.unwrap().window, "run_cap");
}

#[test]
fn completion_replaces_liability_with_charge() {
    let root = Root::new();
    root.seed(0, 0);
    let token = root
        .admit(
            NOW,
            &Limits {
                run_cap_percent: n(100),
                ..Limits::default()
            },
        )
        .token
        .unwrap();
    let totals = || {
        let record = root.record();
        (
            run_outstanding(&record, PROVIDER_CLAUDE, &text("run-1")).unwrap(),
            run_charge(&record),
        )
    };
    assert_eq!(totals(), (n(8), n(0)));
    root.complete(
        &token,
        NOW + 5,
        &end(3, 1, NOW + 5),
        &Value::None,
        &Value::None,
    );
    assert_eq!(totals(), (n(0), n(3)));
}

#[test]
fn run_spend_survives_reset_and_ledger_removal() {
    let root = Root::new();
    root.seed(0, 0);
    let token = root.token();
    root.complete(
        &token,
        NOW + 5,
        &end(6, 1, NOW + 5),
        &Value::None,
        &Value::None,
    );
    assert_eq!(
        run_charge(&snapshot(root.path(), &n(FIVE_RESET + 10)).unwrap()),
        n(6)
    );
    let mut record = root.record();
    edit(&mut record, &["ledger"], Some(json("[]")));
    save(root.path(), &record).unwrap();
    assert_eq!(run_charge(&root.record()), n(6));
}

#[test]
fn renewal_refreshes_run_activity() {
    let root = Root::new();
    root.seed(0, 0);
    let admission = root.admit_as(NOW, &Limits::default(), &text("/repo"), &text("long"), &[]);
    let token = admission.token.unwrap();
    let mut record = root.record();
    let activity = &["spend", "run", PROVIDER_CLAUDE, "long", "updated_at"];
    assert_eq!(at(&record, activity), &n(NOW));
    edit(&mut record, activity, Some(n(NOW - 80 * DAY)));
    save(root.path(), &record).unwrap();
    let later = NOW + 20 * DAY;
    renew(root.path(), &token, &n(60), &n(later)).unwrap();
    assert_eq!(at(&root.record(), activity), &n(later));
}

#[test]
fn retention_keeps_spend_and_settled_when_a_full_ledger_is_pruned() {
    let mut record = empty_record();
    let old = NOW - 31 * DAY;
    let mut ledger = vec![obj([("id", text("old")), ("finished_at", n(old))])];
    ledger.extend((0..1005).map(|id| obj([("id", n(id)), ("finished_at", n(NOW))])));
    edit(&mut record, &["ledger"], Some(Value::List(ledger)));
    edit(&mut record, &["settled", "tok"], Some(n(old)));
    charge_run(&mut record, PROVIDER_CLAUDE, &text("run-1"), &n(9), &n(NOW)).unwrap();
    prune(&mut record, &n(NOW)).unwrap();
    let ledger = list(field(&record, "ledger"));
    assert_eq!(ledger.len(), LEDGER_MAX_ENTRIES);
    assert!(ledger
        .iter()
        .all(|entry| field(entry, "id") != &text("old")));
    assert_eq!(at(&record, &["settled", "tok"]), &n(old));
    assert_eq!(run_charge(&record), n(9));
}
