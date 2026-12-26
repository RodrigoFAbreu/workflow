#[path = "fixtures/claude_results.rs"]
mod fixtures;

use fixtures::{claude_results, field, list, TWO_RESULTS};
use std::collections::BTreeSet;
use std::path::Path;
use workflow_controller::value::{dict_from_pairs, dumps, loads, Value};
use workflow_controller::worker_stream::{self as ws, SupervisorFacts, WorkerStream};
use workflow_core::clock::format_utc_stamp;

#[path = "worker_stream/fixture_classification.rs"]
mod fixture_classification;

#[path = "worker_stream/row_precedence.rs"]
mod row_precedence;

#[path = "worker_stream/positional_kill.rs"]
mod positional_kill;

#[path = "worker_stream/wakeup_time.rs"]
mod wakeup_time;

#[path = "worker_stream/origin.rs"]
mod origin;

#[path = "worker_stream/bracket_correlation.rs"]
mod bracket_correlation;

#[path = "worker_stream/wrong_match.rs"]
mod wrong_match;

#[path = "worker_stream/settlement.rs"]
mod settlement;

#[path = "worker_stream/state.rs"]
mod state;

#[path = "worker_stream/session_telemetry.rs"]
mod session_telemetry;

#[path = "worker_stream/usage_limit_fact.rs"]
mod usage_limit_fact;

const FIXTURES: [&str; 20] = [
    "job_12a9f268_applying_review_feedback",
    "job_2857a730_two_results",
    "job_5d4a976a_implementing",
    "job_6082a90b_self_reviewing",
    "job_66988e17_self_reviewing",
    "job_8b244f42_implementing",
    "job_cb43fe49_self_reviewing",
    "p1_print_mode_background_bash",
    "p2_escaped_descendants",
    "p2_escaped_descendants_subreaper",
    "p3_streaming_background_bash",
    "p4_monitor",
    "p5_p11_wakeup_fires",
    "p6_p10_slash_command",
    "p8_task_stop",
    "p8_monitor_timeout",
    "p9_wakeup_cancel",
    "p11_subagent_handback",
    "p12_stop_inside_fire_single",
    "p12_stop_inside_fire_nested",
];

const ALPHA: &str = "toolu_01MmH8cR1Yvs6YitcLW96cJv";
const BRAVO: &str = "toolu_01THbmXUTbAcfJKqyCRVcAYc";
const X_UUID: &str = "2cde4b9e-e72f-4d98-b485-50046d4f8697";
const Y_UUID: &str = "6ff491e4-4604-4adc-9345-a5e874f9e79f";
const T0: i64 = 1_790_330_000;

fn raw(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/worker_stream")
        .join(format!("{name}.jsonl"));
    std::fs::read(path).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn load(name: &str) -> Vec<Value> {
    std::str::from_utf8(&raw(name))
        .unwrap()
        .lines()
        .map(json)
        .collect()
}

fn p5() -> Vec<Value> {
    load("p5_p11_wakeup_fires")
}

fn json(text: &str) -> Value {
    loads(text).unwrap()
}

fn s(text: &str) -> Value {
    Value::Str(text.into())
}

fn as_str(value: &Value) -> Option<&str> {
    match value {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn strings<'a>(items: impl IntoIterator<Item = &'a str>) -> Value {
    Value::List(items.into_iter().map(s).collect())
}

fn obj<'a>(entries: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    dict_from_pairs(
        entries
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn entries_mut(value: &mut Value) -> &mut Vec<(String, Value)> {
    let Value::Dict(entries) = value else {
        panic!("expected an object, got {value:?}");
    };
    entries
}

fn set(value: &mut Value, key: &str, updated: Value) {
    let entries = entries_mut(value);
    if let Some((_, entry)) = entries.iter_mut().find(|(name, _)| name == key) {
        *entry = updated;
    } else {
        entries.push((key.into(), updated));
    }
}

fn field_mut<'a>(value: &'a mut Value, path: &str) -> &'a mut Value {
    path.split('.').fold(value, |value, key| {
        &mut entries_mut(value)
            .iter_mut()
            .find(|(name, _)| name == key)
            .unwrap()
            .1
    })
}

#[track_caller]
fn only(value: &Value) -> &Value {
    let [entry] = list(value) else {
        panic!("expected a single entry, got {value:?}");
    };
    entry
}

fn text(events: &[Value]) -> String {
    let mut text = String::new();
    for event in events {
        text.push_str(&dumps(event).unwrap());
        text.push('\n');
    }
    text
}

fn offset_of(events: &[Value], index: usize) -> usize {
    text(&events[..index]).len()
}

fn stream_of(events: &[Value]) -> WorkerStream {
    ws::read_stream(text(events).as_bytes(), None).unwrap()
}

fn feed(stream: &mut WorkerStream, event: &Value) {
    stream
        .feed(text(std::slice::from_ref(event)).as_bytes())
        .unwrap();
}

#[derive(Default)]
enum Ending {
    #[default]
    End,
    Eof,
    Offset(usize),
}

type Classification = (&'static str, Option<Value>, Value);

fn classify(events: &[Value]) -> Classification {
    replay(
        events,
        ws::STREAMING,
        Ending::End,
        Some(0),
        SupervisorFacts::default(),
    )
}

fn replay(
    events: &[Value],
    mode: &str,
    ending: Ending,
    returncode: Option<i64>,
    mut facts: SupervisorFacts,
) -> Classification {
    let data = text(events);
    facts.ending_offset = match ending {
        Ending::End if mode == ws::STREAMING => Value::Int(data.len().to_string()),
        Ending::Offset(offset) => Value::Int(offset.to_string()),
        _ => Value::None,
    };
    classify_bytes(data.as_bytes(), mode, returncode, Some(&facts))
}

fn classify_bytes(
    data: &[u8],
    mode: &str,
    returncode: Option<i64>,
    facts: Option<&SupervisorFacts>,
) -> Classification {
    ws::classify(
        data,
        &s(mode),
        facts,
        &returncode.map_or(Value::None, Value::int),
    )
    .unwrap()
}

fn classify_with_facts(events: &[Value], facts: SupervisorFacts) -> Classification {
    replay(events, ws::STREAMING, Ending::End, Some(0), facts)
}

fn classify_at(events: &[Value], ending: Ending) -> Classification {
    replay(
        events,
        ws::STREAMING,
        ending,
        Some(0),
        SupervisorFacts::default(),
    )
}

fn settlements<'a>(ids: impl IntoIterator<Item = &'a str>) -> SupervisorFacts {
    SupervisorFacts {
        settled_wakeups: strings(ids),
        ..SupervisorFacts::default()
    }
}

fn settle<'a>(stream: &mut WorkerStream, ids: impl IntoIterator<Item = &'a str>) {
    stream.settle_wakeups(list(&strings(ids))).unwrap();
}

fn classify_settled<'a>(
    events: &[Value],
    ids: impl IntoIterator<Item = &'a str>,
) -> Classification {
    classify_with_facts(events, settlements(ids))
}

fn reason(diagnosis: &Value) -> &str {
    as_str(field(diagnosis, "reason")).unwrap()
}

fn by_id<'a>(diagnosis: &'a Value, key: &str, field_name: &str, id: &str) -> &'a Value {
    list(field(diagnosis, key))
        .iter()
        .find(|entry| as_str(field(entry, field_name)) == Some(id))
        .unwrap()
}

fn kinds(anomalies: &[Value]) -> Vec<&str> {
    anomalies
        .iter()
        .map(|entry| as_str(field(entry, "kind")).unwrap())
        .collect()
}

fn find_wakeup<'a>(stream: &'a WorkerStream, id: &str) -> Option<&'a ws::Wakeup> {
    stream
        .wakeups()
        .iter()
        .find(|wakeup| wakeup.tool_use_id == id)
}

fn wakeup<'a>(stream: &'a WorkerStream, id: &str) -> &'a ws::Wakeup {
    find_wakeup(stream, id).unwrap_or_else(|| panic!("missing wakeup {id}"))
}

fn chunks(data: &[u8], mut size: impl FnMut() -> usize) -> impl Iterator<Item = &[u8]> {
    let mut rest = data;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (chunk, tail) = rest.split_at(size().min(rest.len()));
        rest = tail;
        Some(chunk)
    })
}

fn random_size(seed: &mut u64, max: usize) -> usize {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    1 + (*seed >> 32) as usize % max
}

fn ts(seconds: i64) -> String {
    format!(
        "{}.000Z",
        format_utc_stamp(T0 + seconds).trim_end_matches('Z')
    )
}

fn init() -> Value {
    json(r#"{"type":"system","subtype":"init","session_id":"s"}"#)
}

fn say(seconds: impl Into<Option<i64>>) -> Value {
    say_text(seconds, "ok")
}

fn say_text(seconds: impl Into<Option<i64>>, words: &str) -> Value {
    let mut event = obj([
        ("type", s("assistant")),
        (
            "message",
            obj([(
                "content",
                Value::List(vec![obj([("type", s("text")), ("text", s(words))])]),
            )]),
        ),
    ]);
    if let Some(seconds) = seconds.into() {
        set(&mut event, "timestamp", s(&ts(seconds)));
    }
    event
}

fn result() -> Value {
    json(
        r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s","queued_turn_count":0}"#,
    )
}

fn tool_event(kind: &str, seconds: i64, block: Value) -> Value {
    obj([
        ("type", s(kind)),
        ("timestamp", s(&ts(seconds))),
        ("message", obj([("content", Value::List(vec![block]))])),
    ])
}

fn schedule_call(
    tool_id: &str,
    seconds: i64,
    input: Value,
    content: &str,
    outcome: Option<Value>,
) -> Vec<Value> {
    let use_block = obj([
        ("type", s("tool_use")),
        ("id", s(tool_id)),
        ("name", s("ScheduleWakeup")),
        ("input", input),
    ]);
    let mut result_block = obj([
        ("type", s("tool_result")),
        ("tool_use_id", s(tool_id)),
        ("content", s(content)),
    ]);
    if outcome.is_none() {
        set(&mut result_block, "is_error", Value::Bool(true));
    }
    let mut result_event = tool_event("user", seconds, result_block);
    if let Some(outcome) = outcome {
        set(&mut result_event, "tool_use_result", outcome);
    }
    vec![tool_event("assistant", seconds, use_block), result_event]
}

fn schedule(tool_id: &str, seconds: i64) -> Vec<Value> {
    schedule_with(tool_id, seconds, Some(100), 60, false)
}

fn schedule_with(
    tool_id: &str,
    seconds: i64,
    stated: Option<i64>,
    delay: i64,
    error: bool,
) -> Vec<Value> {
    let content = stated.map_or_else(
        || "Scheduled.".into(),
        |n| format!("Next wakeup scheduled for 10:00:00 (in {n}s)."),
    );
    let input = obj([
        ("delaySeconds", Value::int(delay)),
        ("prompt", s("p")),
        ("reason", s("r")),
        ("noop", Value::Bool(false)),
    ]);
    let outcome = (!error).then(|| {
        obj([
            (
                "scheduledFor",
                Value::int((T0 + seconds + stated.unwrap_or(60)) * 1000),
            ),
            ("clampedDelaySeconds", Value::int(60)),
            ("wasClamped", Value::Bool(false)),
        ])
    });
    schedule_call(tool_id, seconds, input, &content, outcome)
}

fn stop(tool_id: &str, seconds: i64, cancelled: i64) -> Vec<Value> {
    stop_with(tool_id, seconds, Some(Value::int(cancelled)), false)
}

fn stop_with(tool_id: &str, seconds: i64, cancelled: Option<Value>, error: bool) -> Vec<Value> {
    let outcome = (!error).then(|| {
        let mut outcome =
            json(r#"{"scheduledFor":0,"clampedDelaySeconds":0,"wasClamped":false,"stopped":true}"#);
        if let Some(cancelled) = cancelled {
            set(&mut outcome, "cancelledWakeups", cancelled);
        }
        outcome
    });
    schedule_call(
        tool_id,
        seconds,
        json(r#"{"stop":true}"#),
        "Loop stopped.",
        outcome,
    )
}

fn lc(command_uuid: &str, state: &str) -> Value {
    lifecycle(Some(s(command_uuid)), Some(state))
}

fn lifecycle(command_uuid: Option<Value>, state: Option<&str>) -> Value {
    let mut event = json(r#"{"type":"command_lifecycle","uuid":"e","session_id":"s"}"#);
    if let Some(command_uuid) = command_uuid {
        set(&mut event, "command_uuid", command_uuid);
    }
    if let Some(state) = state {
        set(&mut event, "state", s(state));
    }
    event
}

fn tasks_changed(ids: &[&str]) -> Value {
    let tasks = ids
        .iter()
        .map(|id| {
            obj([
                ("task_id", s(id)),
                ("task_type", s("local_bash")),
                ("description", s(&format!("task {id}"))),
            ])
        })
        .collect();
    obj([
        ("type", s("system")),
        ("subtype", s("background_tasks_changed")),
        ("tasks", Value::List(tasks)),
    ])
}

fn task_end(id: &str, status: &str) -> Vec<Value> {
    let notified = if status == "killed" {
        "stopped"
    } else {
        status
    };
    vec![
        obj([
            ("type", s("system")),
            ("subtype", s("task_updated")),
            ("task_id", s(id)),
            ("patch", obj([("status", s(status))])),
        ]),
        obj([
            ("type", s("system")),
            ("subtype", s("task_notification")),
            ("task_id", s(id)),
            ("status", s(notified)),
        ]),
    ]
}

fn turn(seconds: impl Into<Option<i64>>, body: Vec<Value>) -> Vec<Value> {
    let mut events = vec![init(), say(seconds)];
    events.extend(body);
    events.push(result());
    events
}

fn fire(id: &str, seconds: impl Into<Option<i64>>, body: Vec<Value>) -> Vec<Value> {
    [
        vec![lc(id, "started")],
        turn(seconds, body),
        vec![lc(id, "completed")],
    ]
    .concat()
}

/// Builds a task completion bracket that looks like a wakeup fire.
fn dangerous_prefix(
    spurious_at: i64,
    second_wakeup: bool,
    stop_in_spurious: Option<i64>,
) -> Vec<Value> {
    let mut first = schedule("W", 0);
    if second_wakeup {
        first.extend(schedule_with("W2", 1, Some(119), 60, false));
    }
    first.push(tasks_changed(&["t1"]));
    let body = stop_in_spurious.map_or_else(Vec::new, |count| stop("S1", spurious_at, count));
    [
        turn(0, first),
        vec![tasks_changed(&[])],
        task_end("t1", "completed"),
        fire("spurious", spurious_at, body),
    ]
    .concat()
}
