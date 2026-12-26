//! What a later Controller rebuilds from the stream of a worker (`replay_stream`) is what the first one had
//! at that line, and going on from there reaches what the whole stream gives. The streams are the captured
//! ones of a task in the background, of a wakeup that fires and of wakeups that are stopped in their turn.
//! Also the two sets of the statuses of a job.

use std::collections::BTreeSet;
use std::path::Path;

use workflow_controller::job;
use workflow_controller::worker::replay_stream;
use workflow_controller::worker_stream::{self as ws, WorkerStream};

fn raw(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/worker_stream")
        .join(format!("{name}.jsonl"));
    std::fs::read(path).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// The state after each whole line: where the line ends, and the stream replayed up to there.
fn replayed_as_lived(name: &str) -> Vec<(usize, WorkerStream)> {
    let data = raw(name);
    assert_eq!(data.last(), Some(&b'\n'), "{name}");
    let whole = ws::read_stream(&data, None).unwrap().snapshot();
    let mut live = WorkerStream::new();
    let (mut points, mut end) = (Vec::new(), 0);
    for line in data.split_inclusive(|byte| *byte == b'\n') {
        end += line.len();
        live.feed(line).unwrap();
        let replayed = replay_stream(&data[..end], &[]).unwrap();
        assert_eq!(replayed.snapshot(), live.snapshot(), "{name} at byte {end}");
        // A Controller that was lost in the middle of a line: the cut line waits for its rest.
        let next = data[end..].split(|byte| *byte == b'\n').next().unwrap();
        let half = end
            + if end < data.len() {
                (next.len() / 2).max(1)
            } else {
                0
            };
        let cut = replay_stream(&data[..half], &[]).unwrap();
        assert_eq!(cut.snapshot(), live.snapshot(), "{name} cut at byte {half}");
        let mut reattached = replay_stream(&data[..end], &[]).unwrap();
        reattached.feed(&data[end..]).unwrap();
        reattached.finish().unwrap();
        assert_eq!(
            reattached.snapshot(),
            whole,
            "{name} taken up at byte {end}"
        );
        points.push((end, replayed));
    }
    points
}

#[test]
fn the_stream_of_a_task_in_the_background_is_replayed_as_it_was_lived() {
    let points = replayed_as_lived("p3_streaming_background_bash");
    // Somewhere in it the turn has ended and the task has not: that is work the job still owns.
    let waits = |stream: &WorkerStream| !stream.turn_open() && !stream.open_tasks().is_empty();
    assert!(points.iter().any(|(_, stream)| waits(stream)));
    for (end, stream) in &points {
        if waits(stream) {
            assert!(stream.has_owned_work(), "at byte {end}");
        }
    }
}

#[test]
fn the_stream_of_a_wakeup_that_fires_is_replayed_with_its_bracket() {
    let points = replayed_as_lived("p5_p11_wakeup_fires");
    let whole = ws::read_stream(&raw("p5_p11_wakeup_fires"), None).unwrap();
    let mut open = 0;
    for (end, stream) in &points {
        for bracket in stream.brackets() {
            if bracket.state != ws::OPEN {
                continue;
            }
            open += 1;
            // An open bracket is matched with no wakeup yet, and the job is never taken for quiet.
            assert_eq!(bracket.matched_wakeup, None, "at byte {end}");
            assert!(stream.has_owned_work(), "at byte {end}");
            assert!(!stream.quiescent(), "at byte {end}");
        }
        // A wakeup is due at the same time wherever the replay stops.
        for wakeup in stream.wakeups() {
            let last = whole
                .wakeups()
                .iter()
                .find(|last| last.tool_use_id == wakeup.tool_use_id);
            let due = format!("{:?}", last.unwrap().due);
            assert_eq!(format!("{:?}", wakeup.due), due, "at byte {end}");
        }
    }
    assert!(open > 0, "no line of the stream leaves a bracket open");
    let (_, last) = points.last().unwrap();
    let matched = |stream: &WorkerStream| -> Vec<Option<String>> {
        let brackets = stream.brackets().iter();
        brackets
            .map(|bracket| bracket.matched_wakeup.clone())
            .collect()
    };
    assert_eq!(matched(last), matched(&whole));
    assert!(matched(&whole).iter().any(Option::is_some));
}

/// Its fire turn stops the wakeups. Between the end of that turn and the end of the bracket the job still
/// owns work, and the bracket is open.
#[test]
fn a_bracket_whose_turn_stopped_the_wakeups_stays_open_until_its_end() {
    for name in ["p12_stop_inside_fire_single", "p12_stop_inside_fire_nested"] {
        let points = replayed_as_lived(name);
        let data = raw(name);
        let lines: Vec<serde_json::Value> = data
            .split_inclusive(|byte| *byte == b'\n')
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        let of = |state: &str| {
            let found = lines
                .iter()
                .rposition(|line| line["type"] == "command_lifecycle" && line["state"] == state);
            found.unwrap_or_else(|| panic!("{name}: {state}"))
        };
        let (started, completed) = (of("started"), of("completed"));
        let result = lines[..completed]
            .iter()
            .rposition(|line| line["type"] == "result");
        let result = result.unwrap();
        assert!(started < result, "{name}");
        let whole = ws::read_stream(&data, None).unwrap();
        for at in [started, result] {
            let (_, stream) = &points[at];
            let bracket = stream.brackets().last().unwrap();
            assert_eq!(bracket.command_uuid, lines[started]["command_uuid"]);
            assert_eq!(bracket.state, ws::OPEN, "{name} at line {at}");
            assert_eq!(bracket.matched_wakeup, None, "{name} at line {at}");
            assert!(!stream.turn_open(), "{name} at line {at}");
            assert!(stream.has_owned_work(), "{name} at line {at}");
            assert!(!stream.quiescent(), "{name} at line {at}");
        }
        let (_, resolved) = &points[completed];
        let bracket = resolved.brackets().last().unwrap();
        assert_ne!(bracket.state, ws::OPEN, "{name}");
        assert!(bracket.matched_wakeup.is_some(), "{name}");
        let last = whole.brackets().last().unwrap();
        assert_eq!(bracket.matched_wakeup, last.matched_wakeup, "{name}");
    }
}

#[test]
fn the_statuses_of_a_job_are_three_open_ones_and_seven_final_ones() {
    let open: BTreeSet<&str> = job::NON_TERMINAL_STATUSES.into_iter().collect();
    let ended: BTreeSet<&str> = job::TERMINAL_STATUSES.into_iter().collect();
    assert_eq!(open, BTreeSet::from(["PLANNED", "LAUNCHED", "COMPLETED"]));
    assert_eq!(
        ended,
        BTreeSet::from([
            "FINISHED",
            "FAILED",
            "INTERRUPTED",
            "INCOMPLETE",
            "GATE_BLOCKED",
            "DECLINED",
            "HANDOFF_PENDING"
        ])
    );
    assert_eq!(open.intersection(&ended).count(), 0);
    assert_eq!(open.len() + ended.len(), 10);
}
