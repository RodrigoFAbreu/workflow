//! Three tests of the Controller asked of the source of this crate. The first two read Python's own source too.
//!
//! `ProseOverStateTest.test_worker_result_prose_feeds_only_the_report` of `tests/test_job.py`: what a
//! worker says at its end decides nothing. Python's test looks for the readers of
//! `WorkerResult.result` and `raw_json`; the same two have the same three readers here.
//!
//! `CheckpointCompletionTest.test_the_two_capture_details_exist_only_on_the_legacy_path` of
//! `tests/test_protocol_outcome.py`: the judgement of a job never asks what the Controller captured
//! of the checkpoints. That was the path of Workflow 2.5.1 and 2.6.0, which is not ported (D-031).
//!
//! `UnboundedDefaultTimeoutTest` of `tests/test_job.py`: a step gives its worker the time limit that it
//! was given, and none when it was given none. A case could only show this by waiting longer than any
//! limit. `worker_launch.rs` shows that a launch without a limit waits.

#[allow(dead_code)]
mod source_scan;

use source_scan::sources;

/// Only for the parity cases, which print a result whole.
const PARITY_ONLY: [&str; 2] = ["parity_ops/", "bin/workflow-controller-parity-"];

#[test]
fn the_last_words_of_a_worker_are_read_for_the_report_and_by_two_checks_only() {
    let mut readers = Vec::new();
    for source in sources() {
        if PARITY_ONLY.iter().any(|part| source.file.starts_with(part)) {
            continue;
        }
        for (at, token) in source.tokens.iter().enumerate() {
            let is_read = at > 0 && source.tokens[at - 1].is('.');
            if token.name() == Some("raw_json") && is_read {
                readers.push((source.file.clone(), source.place(at).to_owned(), "raw_json"));
            }
        }
        for at in source.calls(&["field"]) {
            let inside = source.inside(at + 1);
            if inside.len() == 1 && inside[0].text() == Some("result") {
                readers.push((source.file.clone(), source.place(at).to_owned(), "result"));
            }
        }
    }
    readers.sort();
    readers.dedup();
    let known = [
        // Whether the output has a private key: it answers yes or no, and the verdict is read from its file.
        ("codex_review_role/run.rs", "holds_armour", "result"),
        // The excerpt in the record of the job.
        ("job/record.rs", "worker_dict", "result"),
        // The result of a reviewer of Claude is its verdict, which is only given to the Workflow.
        ("review/claude.rs", "claude_run", "result"),
    ];
    let known: Vec<_> = known
        .iter()
        .map(|(file, place, what)| (file.to_string(), place.to_string(), *what))
        .collect();
    assert_eq!(readers, known);
}

#[test]
fn no_judgement_of_a_job_names_a_detail_of_the_captured_checkpoints() {
    let details = [
        "pre_state_incomplete",
        "state_unreadable",
        "predicate_detail",
    ];
    let mut named = Vec::new();
    for source in sources() {
        if !source.file.starts_with("job/") && source.file != "job.rs" {
            continue;
        }
        for (at, token) in source.tokens.iter().enumerate() {
            let word = token.text().or(token.name()).unwrap_or_default();
            if details.contains(&word) || word == "CHECKPOINT_PROGRESS_DETAILS" {
                named.push((source.file.clone(), source.place(at).to_owned()));
            }
        }
    }
    assert_eq!(named, []);
}

/// The words of the statement or field from `at` to its end, without the marks.
fn words(source: &source_scan::Source, at: usize) -> Vec<&str> {
    let tokens = source.rest(at).iter();
    tokens
        .map(|token| token.name().or(token.text()).unwrap_or("?"))
        .filter(|word| *word != "?")
        .collect()
}

/// What the functions of a file give as `timeout: ...`, with their names.
fn limits(source: &source_scan::Source) -> Vec<(&str, Vec<&str>)> {
    let is_field = |at: &usize| {
        let tokens = &source.tokens;
        tokens[*at].name() == Some("timeout") && tokens.get(at + 1).is_some_and(|it| it.is(':'))
    };
    (0..source.tokens.len())
        .filter(is_field)
        .map(|at| (source.place(at), words(source, at + 2)))
        .filter(|(place, _)| !place.is_empty())
        .collect()
}

#[test]
fn a_step_gives_its_worker_the_time_limit_that_it_was_given_and_no_other() {
    let sources = sources();
    let file = |name: &str| sources.iter().find(|source| source.file == name).unwrap();
    let known = [
        // A worker of Claude; one of Codex that reviews; one of Codex that works.
        ("job/launch.rs", "run_claude", "step timeout"),
        ("job/launch.rs", "review", "step timeout"),
        ("job/codex_review.rs", "attempt", "review timeout"),
        ("job/codex_job.rs", "attempt", "step timeout"),
    ];
    let mut found = Vec::new();
    for name in ["job/launch.rs", "job/codex_review.rs", "job/codex_job.rs"] {
        let given = limits(file(name)).into_iter();
        found.extend(given.map(|(place, value)| (name, place, value.join(" "))));
    }
    let found = found
        .iter()
        .map(|(name, place, value)| (*name, *place, value.as_str()));
    assert_eq!(found.collect::<Vec<_>>(), known);

    let command = file("cli/step.rs");
    let bound = (1..command.tokens.len()).filter(|at| {
        command.tokens[*at].name() == Some("timeout")
            && command.tokens[at - 1].name() == Some("let")
    });
    let bound: Vec<_> = bound.map(|at| words(command, at + 2)).collect();
    let read = "limit worker.timeout_seconds and_then limit limit to_f64 ok";
    assert_eq!(bound, [read.split(' ').collect::<Vec<_>>()]);
}

#[test]
fn the_scan_finds_a_planted_reader() {
    let text = r#"fn judge(result: &WorkerResult) -> bool { result.field("result").truthy() || result.raw_json.is_some() }"#;
    let source = source_scan::Source::new("planted.rs", text);
    let calls: Vec<_> = source.calls(&["field"]).collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(source.inside(calls[0] + 1)[0].text(), Some("result"));
    let reads = (1..source.tokens.len()).filter(|at| {
        source.tokens[*at].name() == Some("raw_json") && source.tokens[at - 1].is('.')
    });
    assert_eq!(reads.count(), 1);
}
