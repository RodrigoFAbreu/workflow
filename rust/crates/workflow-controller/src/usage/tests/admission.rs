use std::{sync::Barrier, thread};

use super::*;

struct DecisionInput {
    settings: Limits,
    provider: &'static str,
    amounts: [i64; 2],
    forecast: [i64; 2],
    run: [i64; 2],
    named: [bool; 2],
}

impl Default for DecisionInput {
    fn default() -> Self {
        Self {
            settings: Limits::default(),
            provider: PROVIDER_CLAUDE,
            amounts: [0, 0],
            forecast: [8, 1],
            run: [0, 0],
            named: [true, true],
        }
    }
}

impl DecisionInput {
    fn evaluate(&self, readings: &Value, notes: Option<&mut Vec<Value>>) -> Decision {
        let reservation = obj([
            (FIVE_HOUR, obj([("amount", n(self.amounts[0]))])),
            (WEEKLY, obj([("amount", n(self.amounts[1]))])),
        ]);
        evaluate(Evaluation {
            provider: self.provider,
            readings,
            reservations: &[reservation],
            settings: &self.settings,
            forecast: [&n(self.forecast[0]), &n(self.forecast[1])],
            run_spent: &n(self.run[0]),
            run_outstanding: &n(self.run[1]),
            repository_spent: &n(0),
            repository_outstanding: &n(0),
            now: &n(NOW),
            notes,
            run_named: self.named[0],
            repository_named: self.named[1],
            repository_window_resets_at: &Value::None,
        })
        .unwrap()
    }
}

fn held(decision: Decision) -> Hold {
    match decision {
        Decision::Hold(hold) => hold,
        Decision::Go => panic!("expected hold"),
    }
}

#[test]
fn evaluation_boundaries() {
    let readings = |five, weekly, reset| {
        obj([
            (FIVE_HOUR, reading(FIVE_HOUR, five, reset, NOW)),
            (WEEKLY, reading(WEEKLY, weekly, WEEK_RESET, NOW)),
        ])
    };
    let mut input = DecisionInput::default();
    assert!(matches!(
        input.evaluate(&readings(76.9, 0.0, FIVE_RESET), None),
        Decision::Go
    ));
    assert!(matches!(
        input.evaluate(&readings(99.0, 0.0, NOW - 1), None),
        Decision::Go
    ));
    input.forecast = [1, 1];
    assert!(matches!(
        input.evaluate(&readings(0.0, 93.0, FIVE_RESET), None),
        Decision::Go
    ));
    let hold = held(input.evaluate(&readings(0.0, 94.0, FIVE_RESET), None));
    assert_eq!((hold.window, hold.resume_at), (WEEKLY, n(WEEK_RESET)));
    input.forecast = [8, 1];
    input.amounts = [8, 0];
    assert_eq!(
        held(input.evaluate(&readings(70.0, 0.0, FIVE_RESET), None)).window,
        FIVE_HOUR
    );
    input.forecast = [1, 4];
    input.amounts = [0, 4];
    assert_eq!(
        held(input.evaluate(&readings(0.0, 90.0, FIVE_RESET), None)).window,
        WEEKLY
    );
}

#[test]
fn evaluation_caps_and_provider() {
    let mut input = DecisionInput {
        settings: Limits {
            run_cap_percent: n(20),
            ..Limits::default()
        },
        run: [10, 3],
        ..DecisionInput::default()
    };
    let empty = json("{}");
    let hold = held(input.evaluate(&empty, None));
    assert_eq!(
        (hold.window, hold.waitable, hold.resume_at, hold.outstanding),
        ("run_cap", false, Value::None, true)
    );
    input.settings.run_cap_percent = n(21);
    assert!(matches!(input.evaluate(&empty, None), Decision::Go));

    input.settings.run_cap_percent = n(5);
    input.settings.repository_cap_percent = n(5);
    input.run = [0, 0];
    for (named, cap) in [
        ([true, false], "run_cap"),
        ([false, true], "repository_cap"),
    ] {
        input.named = named;
        assert_eq!(held(input.evaluate(&empty, None)).window, cap);
    }
    input.settings = Limits::default();
    input.named = [true, true];
    let mut notes = Vec::new();
    let weekly = obj([(WEEKLY, reading(WEEKLY, 99.0, WEEK_RESET, NOW))]);
    assert_eq!(
        held(input.evaluate(&weekly, Some(&mut notes))).window,
        WEEKLY
    );
    assert_eq!(notes, [text("no reading: claude five_hour")]);

    input.settings.pause_at_percent = n(50);
    input.provider = PROVIDER_CODEX;
    let codex = obj([(
        FIVE_HOUR,
        reading_for(PROVIDER_CODEX, FIVE_HOUR, 45.0, FIVE_RESET, NOW),
    )]);
    assert_eq!(held(input.evaluate(&codex, None)).provider, PROVIDER_CODEX);
}

#[test]
fn limits_share_lease_settings() {
    let values = json(
        r#"{"usage.pause_at_percent":70,"usage.codex_pause_at_percent":60,
        "usage.reservation_seconds":600,"usage.codex_run_cap_percent":12,"usage.run_cap_percent":30}"#,
    );
    for (provider, pause, cap) in [(PROVIDER_CLAUDE, 70, 30), (PROVIDER_CODEX, 60, 12)] {
        let limits = limits_from_values(&values, &text(provider), &Value::None).unwrap();
        assert_eq!(limits.pause_at_percent, n(pause));
        assert_eq!(limits.run_cap_percent, n(cap));
        assert_eq!(limits.reservation_seconds, n(600));
    }
}

#[test]
fn admission_shares_headroom() {
    let root = Root::new();
    root.seed(70, 0);
    let first = root.token();
    let next = root.admit_as(NOW, &Limits::default(), &text("/repo"), &text("run-2"), &[]);
    assert!(next.token.is_none());
    let hold = next.hold.unwrap();
    assert_eq!(
        (hold.window, hold.percent, hold.forecast),
        (FIVE_HOUR, n(70), n(8))
    );
    let record = root.record();
    let Value::Dict(reservations) = field(&record, "reservations") else {
        panic!("reservations")
    };
    assert_eq!(reservations.len(), 1);
    assert_eq!(reservations[0].0, first);

    let root = Root::new();
    root.seed(99, 0);
    assert!(root.admit(NOW, &Limits::default()).token.is_none());
    assert_eq!(field(&root.record(), "reservations"), &json("{}"));
}

#[test]
fn concurrent_admissions_share_headroom() {
    let root = Root::new();
    root.seed(70, 0);
    let start = Barrier::new(4);
    let tokens = thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|i| {
                let (start, root) = (&start, &root);
                scope.spawn(move || {
                    start.wait();
                    root.admit_as(
                        NOW,
                        &Limits::default(),
                        &text("/repo"),
                        &text(format!("r{i}")),
                        &[],
                    )
                    .token
                })
            })
            .collect();
        threads
            .into_iter()
            .filter_map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(tokens.len(), 1);
}

#[test]
fn admission_writes_notes_and_isolates_providers() {
    let root = Root::new();
    let admission = root.admit(NOW, &Limits::default());
    let token = admission.token.unwrap();
    assert!(admission
        .notes
        .contains(&text("no reading: claude five_hour")));
    let record = root.record();
    let five = at(&record, &["reservations", &token, FIVE_HOUR]);
    assert_eq!(field(five, "window_resets_at"), &Value::None);
    assert_eq!(field(five, "start"), &Value::None);

    for provider in [PROVIDER_CLAUDE, PROVIDER_CODEX] {
        let root = Root::new();
        let limits = Limits {
            provider: text(provider),
            default_job_weekly_percent: n(2),
            ..Limits::default()
        };
        let readings = [
            reading_for(provider, FIVE_HOUR, 0.0, FIVE_RESET, NOW),
            reading_for(provider, WEEKLY, 94.0, WEEK_RESET, NOW),
        ];
        let result = root.admit_as(NOW, &limits, &text("/repo"), &text("run-1"), &readings);
        assert_eq!(result.hold.unwrap().window, WEEKLY);
    }

    let root = Root::new();
    let readings = [PROVIDER_CLAUDE, PROVIDER_CODEX]
        .map(|provider| reading_for(provider, FIVE_HOUR, 50.0, FIVE_RESET, NOW));
    record_reading(root.path(), &readings).unwrap();
    let claude = Limits {
        pause_at_percent: n(55),
        ..Limits::default()
    };
    let codex = Limits {
        provider: text(PROVIDER_CODEX),
        pause_at_percent: n(90),
        ..Limits::default()
    };
    assert!(root.admit(NOW, &claude).token.is_none());
    assert!(root.admit(NOW, &codex).token.is_some());
}

#[test]
fn unnamed_admission_skips_caps() {
    let root = Root::new();
    root.seed(10, 0);
    let limits = Limits {
        run_cap_percent: n(5),
        repository_cap_percent: n(5),
        ..Limits::default()
    };
    let ask = |run: &Value, repo: &Value| root.admit_as(NOW, &limits, repo, run, &[]);
    assert!(ask(&Value::None, &Value::None).hold.is_none());
    assert_eq!(
        ask(&text("run-1"), &Value::None).hold.unwrap().window,
        "run_cap"
    );
    assert_eq!(
        ask(&Value::None, &text("/repo")).hold.unwrap().window,
        "repository_cap"
    );
}

#[test]
fn renewal_rolls_the_reset_window_only() {
    let root = Root::new();
    root.seed(10, 90);
    let token = root.token();
    let after = FIVE_RESET + 60;
    record_reading(root.path(), &end_at(5, 90, after, NEXT_FIVE, WEEK_RESET)).unwrap();
    assert_eq!(
        renew(root.path(), &token, &n(7200), &n(after)).unwrap(),
        REVIVED
    );
    let record = root.record();
    let reservation = at(&record, &["reservations", &token]);
    assert_eq!(at(reservation, &[FIVE_HOUR, "amount"]), &n(8));
    assert_eq!(at(reservation, &[FIVE_HOUR, "start"]), &n(5));
    assert_eq!(
        at(reservation, &[FIVE_HOUR, "window_resets_at"]),
        &n(NEXT_FIVE)
    );
    assert_eq!(at(reservation, &[WEEKLY, "start"]), &n(90));
    assert_eq!(
        at(reservation, &[WEEKLY, "window_resets_at"]),
        &n(WEEK_RESET)
    );
    assert_eq!(field(reservation, "rolled_over"), &n(1));
    assert_eq!(
        at(reservation, &["baseline", FIVE_HOUR, "window_resets_at"]),
        &n(FIVE_RESET)
    );
    assert_eq!(
        renew(root.path(), &token, &n(7200), &n(after)).unwrap(),
        RENEWED
    );
    let mut record = root.record();
    edit(
        &mut record,
        &["reservations", &token, WEEKLY, "amount"],
        Some(n(4)),
    );
    save(root.path(), &record).unwrap();
    let limits = Limits {
        default_job_weekly_percent: n(4),
        ..Limits::default()
    };
    let next = root.admit_as(after, &limits, &text("/repo"), &text("b"), &[]);
    assert_eq!(next.hold.unwrap().window, WEEKLY);

    let root = Root::new();
    root.seed(10, 50);
    let token = root.token();
    let after = WEEK_RESET + 1;
    record_reading(
        root.path(),
        &end_at(20, 1, after, after + 4 * HOUR, NEXT_WEEK),
    )
    .unwrap();
    let snapshot = snapshot(root.path(), &n(after)).unwrap();
    assert_eq!(
        at(&snapshot, &["lapsed", &token, WEEKLY, "window_resets_at"]),
        &n(NEXT_WEEK)
    );
    assert_eq!(at(&snapshot, &["lapsed", &token, WEEKLY, "start"]), &n(1));
}

#[test]
fn rollover_advances_without_a_reading() {
    let root = Root::new();
    root.seed(10, 0);
    let token = root.token();
    let record = snapshot(root.path(), &n(FIVE_RESET + 10)).unwrap();
    let component = at(&record, &["lapsed", &token, FIVE_HOUR]);
    assert_eq!(field(component, "start"), &n(0));
    assert_eq!(field(component, "window_resets_at"), &n(NEXT_FIVE));
}

#[test]
fn expired_lease_keeps_capacity_liability() {
    let root = Root::new();
    root.seed(10, 0);
    let limits = Limits {
        reservation_seconds: n(60),
        run_cap_percent: n(20),
        repository_cap_percent: n(20),
        ..Limits::default()
    };
    let token = root.admit(NOW, &limits).token.unwrap();
    let later = NOW + 61;
    let record = snapshot(root.path(), &n(later)).unwrap();
    assert!(field(&record, "reservations").get(&token).is_none());
    assert_eq!(at(&record, &["lapsed", &token, "reason"]), &text("expired"));
    assert_eq!(
        run_outstanding(&record, PROVIDER_CLAUDE, &text("run-1")).unwrap(),
        n(8)
    );
    assert_eq!(
        repository_outstanding(&record, PROVIDER_CLAUDE, &text("/repo"), &n(later)).unwrap(),
        n(8)
    );
    let other = root.admit_as(
        later,
        &Limits::default(),
        &text("/other"),
        &text("other"),
        &[],
    );
    assert!(other.hold.is_none());
    assert!(root.admit(later, &limits).hold.is_none());
    assert_eq!(root.admit(later, &limits).hold.unwrap().window, "run_cap");
}

#[test]
fn renewal_of_a_settled_token_is_unknown() {
    let root = Root::new();
    root.seed(0, 0);
    let token = root.token();
    root.complete(
        &token,
        NOW + 600,
        &end(12, 3, NOW + 600),
        &Value::None,
        &Value::None,
    );
    assert_eq!(
        renew(root.path(), &token, &n(60), &n(NOW + 700)).unwrap(),
        UNKNOWN
    );
    assert_eq!(field(&root.record(), "reservations"), &json("{}"));
}

#[test]
fn regular_renewal_preserves_a_running_reservation() {
    let root = Root::new();
    root.seed(70, 0);
    let limits = Limits {
        reservation_seconds: n(100),
        ..Limits::default()
    };
    let token = root.admit(NOW, &limits).token.unwrap();
    for step in 1..=9 {
        assert_eq!(
            renew(root.path(), &token, &n(100), &n(NOW + 50 * step)).unwrap(),
            RENEWED
        );
    }
    let late = NOW + 450;
    assert!(
        field(&snapshot(root.path(), &n(late)).unwrap(), "reservations")
            .get(&token)
            .is_some()
    );
    assert!(root
        .admit_as(late, &limits, &text("/repo"), &text("other"), &[])
        .token
        .is_none());
}

#[test]
fn abandoned_reservation_is_not_forecast_history() {
    let root = Root::new();
    root.seed(10, 0);
    let limits = Limits {
        reservation_seconds: n(60),
        ..Limits::default()
    };
    let token = root.admit(NOW, &limits).token.unwrap();
    let later = NOW + 8 * DAY;
    record_reading(root.path(), &end_at(1, 1, later, later + HOUR, later + DAY)).unwrap();
    renew(root.path(), "nobody", &n(60), &n(later)).unwrap();
    let record = root.record();
    assert!(field(&record, "lapsed").get(&token).is_none());
    assert!(field(&record, "settled").get(&token).is_some());
    let entry = list(field(&record, "ledger")).last().unwrap();
    assert_eq!(field(entry, "delta"), &text("abandoned"));
    assert_eq!(field(entry, "charged"), &n(8));
    assert_eq!(field(entry, FIVE_HOUR), &Value::None);
    assert_eq!(field(entry, WEEKLY), &Value::None);
    assert_eq!(run_charge(&record), n(8));
    assert_eq!(current_forecast(&record, &Limits::default()), [n(8), n(1)]);
    assert_eq!(
        root.complete(&token, later, &end(5, 5, later), &Value::None, &Value::None)
            .reason,
        Some("already_settled")
    );
}

#[test]
fn ticker_interval_examples() {
    assert!((renewal_interval(7200.0) - 60.0).abs() < f64::EPSILON);
    assert!((renewal_interval(100.0) - 25.0).abs() < f64::EPSILON);
}
