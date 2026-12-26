use super::*;
use workflow_controller::value::{dumps_with, DumpOptions};

#[test]
fn test_2857a730s_unlisted_foreground_tasks_never_make_the_worker_wait() {
    let events = load("job_2857a730_two_results");
    let listed_ever: BTreeSet<_> = events
        .iter()
        .filter(|e| e.get("subtype").and_then(as_str) == Some("background_tasks_changed"))
        .flat_map(|e| list(field(e, "tasks")))
        .map(|task| as_str(field(task, "task_id")).unwrap())
        .collect();
    let started: BTreeSet<_> = events
        .iter()
        .filter(|e| e.get("subtype").and_then(as_str) == Some("task_started"))
        .map(|task| as_str(field(task, "task_id")).unwrap())
        .collect();
    assert_eq!(started.difference(&listed_ever).count(), 20);
    let mut stream = WorkerStream::new();
    for event in &events {
        feed(&mut stream, event);
        let work = stream.owned_work();
        let owned: BTreeSet<_> = list(field(&work, "tasks"))
            .iter()
            .map(|id| as_str(id).unwrap())
            .collect();
        assert!(owned.is_subset(&listed_ever));
    }
}

#[test]
fn test_a_listed_task_stays_open_until_a_terminal_status_or_a_list_without_it() {
    let mut stream = stream_of(&turn(0, vec![tasks_changed(&["a", "b"])]));
    assert_eq!(stream.open_tasks(), ["a", "b"]);
    feed(&mut stream, &task_end("a", "completed")[0]);
    assert_eq!(stream.open_tasks(), ["b"]);
    feed(&mut stream, &tasks_changed(&["a"]));
    assert!(stream.open_tasks().is_empty());
    assert!(stream.quiescent());
}

#[test]
fn test_a_queued_turn_is_not_quiescent_and_result_fields_are_carried() {
    let mut events = turn(0, vec![]);
    let terminal = events.last_mut().unwrap();
    set(terminal, "queued_turn_count", Value::int(1));
    set(terminal, "terminal_reason", s("api_error"));
    set(terminal, "origin", json(r#"{"kind":"peer"}"#));
    assert!(!stream_of(&events).quiescent());
    assert!(stream_of(&turn(0, vec![])).quiescent());
    let (_, _, diagnosis) = classify(&events);
    let entry = only(field(&diagnosis, "results"));
    assert_eq!(
        (
            field(entry, "queued_turn_count"),
            field(entry, "terminal_reason"),
            field(entry, "origin")
        ),
        (&Value::int(1), &s("api_error"), &json(r#"{"kind":"peer"}"#))
    );
}

#[test]
fn test_quiescent_is_false_while_anything_is_open() {
    let cases = [
        ("a turn", vec![init(), say(0)]),
        ("a task", turn(0, vec![tasks_changed(&["t"])])),
        ("a pending wakeup", turn(0, schedule("W", 0))),
        (
            "a fire_matched wakeup",
            [turn(0, schedule("W", 0)), fire("f", 100, vec![])].concat(),
        ),
        (
            "a bracket",
            [turn(0, vec![]), vec![lc("f", "started")]].concat(),
        ),
        ("no result yet", vec![init()]),
    ];
    for (name, mut events) in cases {
        events.extend([
            json(r#"{"type":"brand_new_event"}"#),
            json(r#"{"type":"system","subtype":"new"}"#),
        ]);
        let stream = stream_of(&events);
        assert!(!stream.quiescent(), "{name}");
        assert_eq!(stream.unknown_events().len(), 2, "{name}");
    }
}

#[test]
fn test_incremental_and_whole_stream_parsing_agree_at_any_chunking() {
    let mut seed = 11;
    for name in FIXTURES {
        let data = raw(name);
        let whole = ws::read_stream(&data, None).unwrap().snapshot();
        for _ in 0..3 {
            let mut stream = WorkerStream::new();
            for chunk in chunks(&data, || random_size(&mut seed, 2000)) {
                stream.feed(chunk).unwrap();
            }
            stream.finish().unwrap();
            assert_eq!(stream.snapshot(), whole, "{name}");
        }
    }
}

#[test]
fn test_a_partial_trailing_line_is_never_consumed_before_eof() {
    let data = text(&turn(0, vec![]));
    let partial = &data[..data.len() - 1];
    let mut stream = WorkerStream::new();
    stream.feed(partial.as_bytes()).unwrap();
    assert_eq!(stream.results().count(), 0);
    assert_eq!(stream.offset(), partial.rfind('\n').unwrap() + 1);
    stream.feed(b"\n").unwrap();
    assert_eq!(stream.results().count(), 1);
    let mut unterminated = WorkerStream::new();
    unterminated.feed(partial.as_bytes()).unwrap();
    unterminated.finish().unwrap();
    assert_eq!(unterminated.results().count(), 1);
}

#[test]
fn test_a_multibyte_character_split_across_chunks_is_consumed_whole() {
    let options = DumpOptions {
        ensure_ascii: false,
        ..DumpOptions::DEFAULT
    };
    let assistant = dumps_with(&say_text(0, "café — ok"), &options).unwrap();
    let data = format!("{}{assistant}\n{}", text(&[init()]), text(&[result()]));
    for split in 1..data.len() {
        let mut stream = WorkerStream::new();
        stream.feed(&data.as_bytes()[..split]).unwrap();
        stream.feed(&data.as_bytes()[split..]).unwrap();
        assert!(stream.malformed_lines().is_empty(), "split {split}");
        assert_eq!(stream.results().count(), 1, "split {split}");
    }
}

#[test]
fn test_the_mode_is_explicit() {
    let error = ws::classify(b"", &s("guess"), None, &Value::int(0)).unwrap_err();
    assert_eq!(error.class(), "ValueError");
}
