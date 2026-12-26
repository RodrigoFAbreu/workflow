use super::*;
use std::collections::BTreeMap;

#[test]
fn test_the_due_time_is_harness_stated_when_present_and_the_clamp_otherwise() {
    let body = [
        schedule_with("stated", 0, Some(1257), 1200, false),
        schedule_with("short", 1, None, 30, false),
        schedule_with("long", 2, None, 5000, false),
        schedule_with("plain", 3, None, 120, false),
    ]
    .concat();
    let stream = stream_of(&turn(0, body));
    let due: BTreeMap<_, _> = stream
        .wakeups()
        .iter()
        .map(|w| {
            let seconds = w.due.as_ref().unwrap().to_f64().unwrap() - T0 as f64;
            (w.tool_use_id.as_str(), (seconds, w.due_source))
        })
        .collect();
    assert_eq!(
        due,
        BTreeMap::from([
            ("stated", (1257.0, Some("harness_stated"))),
            ("short", (61.0, Some("clamp"))),
            ("long", (3602.0, Some("clamp"))),
            ("plain", (123.0, Some("clamp"))),
        ])
    );
    assert_eq!(
        wakeup(&stream, "stated").scheduled_for,
        Value::int((T0 + 1257) * 1000)
    );
}

#[test]
fn test_a_bracketed_turn_opening_30_s_before_the_due_time_matches_nothing() {
    let stream = stream_of(&[turn(0, schedule("W", 0)), fire("early", 70, vec![])].concat());
    assert_eq!(kinds(stream.anomalies()), [ws::UNMATCHED_BRACKET]);
    assert_eq!(wakeup(&stream, "W").state, ws::PENDING);
}

#[test]
fn test_a_bracketed_turn_with_no_timestamped_event_is_open_time_unknown() {
    let stream = stream_of(&[turn(0, schedule("W", 0)), fire("blind", None, vec![])].concat());
    assert_eq!(
        kinds(stream.anomalies()),
        [ws::BRACKETED_TURN_OPEN_TIME_UNKNOWN]
    );
    assert_eq!(wakeup(&stream, "W").state, ws::PENDING);
}
