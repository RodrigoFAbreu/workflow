use super::*;

fn origins() -> [(&'static str, Option<Value>); 4] {
    [
        ("no origin", None),
        (
            "task-notification",
            Some(json(r#"{"kind":"task-notification"}"#)),
        ),
        (
            "peer",
            Some(json(
                r#"{"kind":"peer","from":"a1","senderTaskId":"a1","body":"x","handback":true}"#,
            )),
        ),
        ("unknown kind", Some(json(r#"{"kind":"something-new"}"#))),
    ]
}

#[test]
fn test_an_unbracketed_turn_after_the_due_time_resolves_nothing_whatever_its_origin() {
    for (name, origin) in origins() {
        let mut later = turn(160, vec![]);
        if let Some(origin) = origin {
            set(later.last_mut().unwrap(), "origin", origin);
        }
        let stream = stream_of(&[turn(0, schedule("W", 0)), later].concat());
        assert_eq!(wakeup(&stream, "W").state, ws::PENDING, "{name}");
        assert!(!stream.quiescent(), "{name}");
        assert!(stream.anomalies().is_empty(), "{name}");
    }
}

#[test]
fn test_origins_injected_into_p5s_fire_results_change_nothing() {
    let baseline = p5();
    let expected = (stream_of(&baseline).snapshot(), classify(&baseline).0);
    for (name, origin) in origins() {
        let Some(origin) = origin else {
            continue;
        };
        let mut events = baseline.clone();
        for index in [23, 31] {
            assert_eq!(field(&events[index], "type"), &s("result"), "{name}");
            set(&mut events[index], "origin", origin.clone());
        }
        assert_eq!(
            (stream_of(&events).snapshot(), classify(&events).0),
            expected,
            "{name}"
        );
    }
}

#[test]
fn test_the_first_turn_never_matches_and_a_bracket_around_it_is_bracketed_first_turn() {
    let first = turn(1000, schedule_with("W", 0, Some(60), 60, false));
    let unbracketed = stream_of(&first);
    assert_eq!(wakeup(&unbracketed, "W").state, ws::PENDING);
    let bracketed = stream_of(
        &[
            vec![lc("first", "started")],
            first,
            vec![lc("first", "completed")],
        ]
        .concat(),
    );
    assert_eq!(kinds(bracketed.anomalies()), [ws::BRACKETED_FIRST_TURN]);
    assert_eq!(wakeup(&bracketed, "W").state, ws::PENDING);
}
