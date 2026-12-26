use std::{
    fs::File,
    time::{Duration, UNIX_EPOCH},
};

use super::*;

fn claude(data: &[u8]) -> Vec<Value> {
    read_claude_stream(ClaudeSource::Bytes(data), &Value::None).unwrap()
}

fn windows(readings: &[Value]) -> Vec<(&Value, &Value, &Value)> {
    readings
        .iter()
        .map(|r| {
            (
                field(r, "window"),
                field(r, "percent"),
                field(r, "resets_at"),
            )
        })
        .collect()
}

#[test]
fn captured_claude_streams() {
    let golden =
        include_bytes!("../../../tests/fixtures/worker_stream/claude_stream_json_2.1.281.jsonl");
    assert_eq!(
        windows(&claude(golden)),
        vec![
            (&text(FIVE_HOUR), &n(12), &n(1790256000)),
            (&text(WEEKLY), &n(2), &n(1790823600))
        ]
    );
    let contract =
        include_bytes!("../../../tests/fixtures/worker_stream/job_5d4a976a_implementing.jsonl");
    let readings = claude(contract);
    assert_eq!(
        readings
            .iter()
            .map(|r| field(r, "window"))
            .collect::<Vec<_>>(),
        [&text(FIVE_HOUR), &text(WEEKLY)]
    );
    for reading in &readings {
        assert_eq!(field(reading, "provider"), &text(PROVIDER_CLAUDE));
        let Value::Float(percent) = field(reading, "percent") else {
            panic!("expected numeric percent");
        };
        assert!((0.0..=100.0).contains(percent));
    }
    let rejected = include_bytes!(
        "../../../tests/fixtures/worker_stream/claude_stream_usage_limit_rejected.jsonl"
    );
    let readings = claude(rejected);
    assert_eq!(field(&readings[0], "percent"), &n(100));
    assert_eq!(field(&readings[0], "resets_at"), &n(1790287800));
    assert_eq!(field(&readings[1], "percent"), &n(14));
}

#[test]
fn claude_structured_windows() {
    let raw = |kind, status, five, weekly| {
        format!(
            r#"{{"type":"rate_limit_event","note":"You've hit your session limit","rate_limit_info":{{"status":"{status}","rateLimitType":"{kind}","note":"rejected","unifiedWindows":{{"five_hour":{{"utilization":{five},"resetsAt":1000}},"seven_day":{{"utilization":{weekly},"resetsAt":2000}}}}}}}}"#
        )
    };
    for (five, weekly) in [(-0.005, -1.0), (1e10, 2.6e9)] {
        assert!(claude(raw("five_hour", "allowed", five, weekly).as_bytes()).is_empty());
    }
    for (kind, status, expected) in [
        ("five_hour", "allowed", [30, 50]),
        ("seven_day", "rejected", [30, 100]),
        ("seven_day_opus", "rejected", [30, 50]),
    ] {
        let readings = claude(raw(kind, status, 0.3, 0.5).as_bytes());
        assert_eq!(
            readings
                .iter()
                .map(|r| field(r, "percent"))
                .collect::<Vec<_>>(),
            [&n(expected[0]), &n(expected[1])]
        );
    }
}

#[test]
fn claude_stream_skips_non_events_and_partial_lines() {
    assert!(claude(br#"{"type":"result"}"#).is_empty());
    let data = br#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.1,"resetsAt":1000}}
{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.4,"resetsAt":1000}}
{"type":"rate_limit_ev"#;
    let (first, last) = read_claude_stream_span(ClaudeSource::Bytes(data), &Value::None).unwrap();
    assert_eq!(at(&first, &[FIVE_HOUR, "percent"]), &n(10));
    assert_eq!(at(&last, &[FIVE_HOUR, "percent"]), &n(40));
    assert_eq!(field(&claude(data)[0], "percent"), &n(40));
}

fn rates(stamp: &str, primary: i64, secondary: i64, weekly_reset: i64, swapped: bool) -> String {
    let (first, second) = if swapped { (10080, 300) } else { (300, 10080) };
    format!(
        r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{primary},"window_minutes":{first},"resets_at":1791585389}},"secondary":{{"used_percent":{secondary},"window_minutes":{second},"resets_at":{weekly_reset}}}}}}}}}"#
    )
}

fn rollout(home: &Path, name: &str, mtime: u64, contents: &str) {
    let dir = home.join("sessions/2026/10/09");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rollout-{name}.jsonl"));
    fs::write(&path, contents).unwrap();
    File::open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
        .unwrap();
}

fn codex(home: &Root) -> Vec<Value> {
    read_codex_home(home.path(), CODEX_FILES_SCANNED).unwrap()
}

fn percents(readings: &[Value]) -> Vec<(&Value, &Value)> {
    readings
        .iter()
        .map(|r| (field(r, "window"), field(r, "percent")))
        .collect()
}

#[test]
fn codex_rollout_windows() {
    let home = Root::new();
    let stamp = "2026-10-09T21:50:53.039Z";
    rollout(
        home.path(),
        "a",
        100,
        &rates(stamp, 36, 17, 1792024074, false),
    );
    let readings = codex(&home);
    assert_eq!(
        percents(&readings),
        [(&text(FIVE_HOUR), &n(36)), (&text(WEEKLY), &n(17))]
    );
    assert_eq!(field(&readings[0], "provider"), &text(PROVIDER_CODEX));
    assert_eq!(
        field(&readings[0], "observed_at"),
        &Value::Float(1_791_582_653.039)
    );

    rollout(home.path(), "a", 100, &rates(stamp, 5, 9, 1792024074, true));
    assert_eq!(
        percents(&codex(&home)),
        [(&text(FIVE_HOUR), &n(9)), (&text(WEEKLY), &n(5))]
    );
}

#[test]
fn codex_empty_and_incomplete_rollouts() {
    let home = Root::new();
    assert!(fs::read_dir(home.path()).unwrap().next().is_none());
    assert!(codex(&home).is_empty());
    let no_rates = r#"{"timestamp":"2026-10-09T22:00:00Z","payload":{"type":"message"}}"#;
    rollout(home.path(), "a", 100, no_rates);
    assert!(codex(&home).is_empty());
    let good = rates("2026-10-09T21:00:00Z", 10, 3, 1792024074, false);
    let partial = r#"{"timestamp":"2026-10-09T23:00:00Z","payload":{"rate_li"#;
    rollout(
        home.path(),
        "a",
        100,
        &format!("{good}\n{no_rates}\n{partial}"),
    );
    assert_eq!(
        percents(&codex(&home)),
        [(&text(FIVE_HOUR), &n(10)), (&text(WEEKLY), &n(3))]
    );
}

#[test]
fn codex_observation_order() {
    let home = Root::new();
    let older = rates("2026-10-09T23:00:00Z", 50, 20, 1792024074, false);
    let newer = rates("2026-10-09T21:00:00Z", 30, 10, 1792024074, false);
    rollout(home.path(), "old", 100, &older);
    rollout(home.path(), "new", 200, &newer);
    assert_eq!(
        percents(&codex(&home)),
        [(&text(FIVE_HOUR), &n(50)), (&text(WEEKLY), &n(20))]
    );

    let home = Root::new();
    let first = rates("2026-10-09T21:00:00Z", 10, 17, 1792024075, false);
    let next = rates("2026-10-09T22:00:00Z", 11, 18, 1792024074, false);
    rollout(home.path(), "jitter", 100, &format!("{first}\n{next}"));
    let readings = codex(&home);
    assert_eq!(
        windows(&readings)[1],
        (&text(WEEKLY), &n(18), &n(1792024075))
    );
}
