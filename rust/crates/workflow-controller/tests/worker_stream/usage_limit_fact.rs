use super::*;

const GOLDEN: &str = "claude_stream_usage_limit_rejected";

fn events() -> Vec<Value> {
    load(GOLDEN)
}

fn classify_usage(events: &[Value], returncode: i64) -> Classification {
    classify_bytes(text(events).as_bytes(), ws::PRINT, Some(returncode), None)
}

fn usage_limit(events: &[Value]) -> Value {
    field(&classify_usage(events, 1).2, "usage_limit").clone()
}

fn is_rejected(event: &Value) -> bool {
    event
        .get("rate_limit_info")
        .and_then(|info| info.get("status"))
        .and_then(as_str)
        == Some("rejected")
}

fn rejected_info(events: &mut [Value]) -> &mut Value {
    let event = events.iter_mut().find(|e| is_rejected(e)).unwrap();
    field_mut(event, "rate_limit_info")
}

fn result_index(events: &[Value]) -> usize {
    events
        .iter()
        .position(|event| event.get("type").and_then(as_str) == Some("result"))
        .unwrap()
}

fn reset_times(events: &mut [Value], value: Value) {
    let info = rejected_info(events);
    set(
        field_mut(info, "unifiedWindows.five_hour"),
        "resetsAt",
        value.clone(),
    );
    set(info, "resetsAt", value);
}

fn fact(resets_at: i64, kind: Option<&str>, window: Option<&str>) -> Value {
    obj([
        ("resets_at", Value::int(resets_at)),
        ("rate_limit_type", kind.map_or(Value::None, s)),
        ("window", window.map_or(Value::None, s)),
    ])
}

#[test]
fn test_golden_gives_the_fact_at_exit_zero_and_one() {
    let events = events();
    for returncode in [0, 1] {
        let (outcome, _, diagnosis) = classify_usage(&events, returncode);
        assert_eq!(outcome, ws::FAILURE, "exit {returncode}");
        assert_eq!(
            reason(&diagnosis),
            ws::REASON_USAGE_LIMIT,
            "exit {returncode}"
        );
        assert_eq!(
            field(&diagnosis, "usage_limit"),
            &fact(1790287800, Some("five_hour"), Some("five_hour")),
            "exit {returncode}"
        );
    }
    assert!(
        list(field(&classify_usage(&events, 1).2, "secondary_reasons"))
            .contains(&s(ws::REASON_EXIT_STATUS))
    );
}

#[test]
fn test_seven_day_maps_to_weekly() {
    let mut events = events();
    set(rejected_info(&mut events), "rateLimitType", s("seven_day"));
    assert_eq!(
        usage_limit(&events),
        fact(1790823600, Some("seven_day"), Some("weekly"))
    );
}

#[test]
fn test_unmapped_type_has_no_window_and_reads_its_own_reset() {
    let mut events = events();
    set(rejected_info(&mut events), "rateLimitType", s("opus_only"));
    assert_eq!(
        usage_limit(&events),
        fact(1790287800, Some("opus_only"), None)
    );
}

#[test]
fn test_unmapped_type_ignores_a_same_named_window_slot() {
    for slot in [s("not-a-time"), Value::int(123), Value::None] {
        let mut events = events();
        let info = rejected_info(&mut events);
        set(info, "rateLimitType", s("opus_only"));
        set(
            field_mut(info, "unifiedWindows"),
            "opus_only",
            obj([("resetsAt", slot.clone())]),
        );
        assert_eq!(
            usage_limit(&events),
            fact(1790287800, Some("opus_only"), None),
            "{slot:?}"
        );
    }
}

#[test]
fn test_window_reset_wins_over_the_events_own() {
    let mut events = events();
    set(rejected_info(&mut events), "resetsAt", Value::int(1));
    assert_eq!(
        field(&usage_limit(&events), "resets_at"),
        &Value::int(1790287800)
    );
}

#[test]
fn test_negative_cases_have_no_fact() {
    let base = events();
    let edit = |change: fn(&mut Vec<Value>)| {
        let mut events = base.clone();
        change(&mut events);
        events
    };
    let cases = [
        (
            "429 without a rejected event",
            edit(|events| events.retain(|e| !is_rejected(e))),
        ),
        (
            "allowed_warning only",
            edit(|events| set(rejected_info(events), "status", s("allowed_warning"))),
        ),
        (
            "rejected event with a successful result",
            edit(|events| {
                let index = result_index(events);
                set(&mut events[index], "is_error", Value::Bool(false));
                set(&mut events[index], "api_error_status", Value::None);
            }),
        ),
        (
            "no resetsAt anywhere",
            edit(|events| {
                entries_mut(rejected_info(events))
                    .retain(|(key, _)| key != "unifiedWindows" && key != "resetsAt");
            }),
        ),
        (
            "non-finite resetsAt",
            edit(|events| reset_times(events, Value::Float(f64::INFINITY))),
        ),
        (
            "boolean resetsAt",
            edit(|events| reset_times(events, Value::Bool(true))),
        ),
        (
            "localised text alone",
            edit(|events| {
                events.retain(|e| e.get("type").and_then(as_str) != Some("rate_limit_event"))
            }),
        ),
        (
            "429 on a non-error result",
            edit(|events| {
                let index = result_index(events);
                set(&mut events[index], "is_error", Value::Bool(false));
            }),
        ),
        (
            "other status",
            edit(|events| {
                let index = result_index(events);
                set(&mut events[index], "api_error_status", Value::int(500));
            }),
        ),
    ];
    for (name, events) in cases {
        let (_, _, diagnosis) = classify_usage(&events, 1);
        assert_eq!(field(&diagnosis, "usage_limit"), &Value::None, "{name}");
        assert_ne!(reason(&diagnosis), ws::REASON_USAGE_LIMIT, "{name}");
    }
}

#[test]
fn test_a_non_string_type_is_not_a_window_and_the_fact_survives() {
    for bad in [json("[]"), json("{}"), Value::int(7)] {
        let mut events = events();
        set(rejected_info(&mut events), "rateLimitType", bad.clone());
        assert_eq!(
            usage_limit(&events),
            fact(1790287800, None, None),
            "{bad:?}"
        );
    }
}

#[test]
fn test_an_astronomically_large_reset_gives_no_fact() {
    let mut events = events();
    reset_times(&mut events, Value::Int(format!("1{}", "0".repeat(400))));
    assert_eq!(usage_limit(&events), Value::None);
}

#[test]
fn test_non_json_infinity_literal_gives_no_fact() {
    let data = String::from_utf8(raw(GOLDEN))
        .unwrap()
        .replace("1790287800", "Infinity");
    let (_, _, diagnosis) = classify_bytes(data.as_bytes(), ws::PRINT, Some(1), None);
    assert_eq!(field(&diagnosis, "usage_limit"), &Value::None);
}

#[test]
fn test_timeout_and_signal_keep_precedence() {
    let events = events();
    let facts = SupervisorFacts {
        timed_out: Value::Bool(true),
        ..SupervisorFacts::default()
    };
    let (outcome, _, diagnosis) =
        classify_bytes(text(&events).as_bytes(), ws::PRINT, Some(1), Some(&facts));
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::INTERRUPTED, ws::REASON_TIMEOUT)
    );
    assert!(!matches!(field(&diagnosis, "usage_limit"), Value::None));
    let (outcome, _, diagnosis) = classify_usage(&events, -9);
    assert_eq!(
        (outcome, reason(&diagnosis)),
        (ws::INTERRUPTED, ws::REASON_SIGNAL)
    );
}

fn ok_result() -> Value {
    json(r#"{"type":"result","is_error":false,"session_id":"s","subtype":"success"}"#)
}

#[test]
fn test_earlier_rejection_followed_by_a_normal_turn_gives_no_fact() {
    let mut events = events();
    let index = result_index(&events);
    events.truncate(index);
    events.push(ok_result());
    let (_, _, diagnosis) = classify_usage(&events, 0);
    assert_eq!(field(&diagnosis, "usage_limit"), &Value::None);
}

#[test]
fn test_rejection_before_an_earlier_result_does_not_count_for_the_final_error() {
    let mut events = events();
    let index = result_index(&events);
    events.truncate(index + 1);
    events.insert(index, ok_result());
    assert_eq!(usage_limit(&events), Value::None);
}
