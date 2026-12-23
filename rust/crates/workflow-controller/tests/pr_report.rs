//! Exercise the reporter's evidence, digest comparison, and wait decision.

use workflow_controller::pr_report as p;
use workflow_controller::value::{dumps, loads, LoadsError, Value};
use workflow_core::pyjson::MAX_READ_DEPTH;

const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CI_TEXT: &str =
    "the automatic acceptance gate awaits a pull-request fact: ci_green: the checks are pending";
const OK: &str = r#"{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}"#;
const RUNNING: &str = r#"{"name":"ci","status":"IN_PROGRESS","conclusion":""}"#;
const FAILED: &str = r#"{"name":"ci","status":"COMPLETED","conclusion":"FAILURE"}"#;

fn raw_of(rollup: &[&str], decision: &str, number: u64) -> String {
    let checks = rollup.join(",");
    let record = format!(
        r#"[{{"number":{number},"url":"https://github.com/owner/repo/pull/{number}","state":"OPEN","headRefOid":"{COMMIT}","reviewDecision":"{decision}","reviews":[],"statusCheckRollup":[{checks}]}}]"#
    );
    dumps(&loads(&record).expect("fixture JSON")).expect("serialize fixture")
}

fn wait(raw: &str, row: &str, reason: &str) -> p::Wait {
    p::pending_checks(raw, Some(row), reason).expect("query within reader limits")
}

// PurePartsTest.test_the_forge_block_is_the_verbatim_output_with_its_digest
#[test]
fn the_forge_block_is_the_verbatim_output_with_its_digest() {
    let raw = raw_of(&[OK], "", 7);
    let block = p::forge_block("owner/repo", COMMIT, &raw, "2026-10-18T00:00:00Z", "1.14.0");
    assert_eq!(block.get("raw"), Some(&Value::Str(raw)));
    assert_eq!(
        block.get("raw_sha256"),
        Some(&Value::Str(
            "6b990a5c9c5f92c877f566f64756b2694481441301ea885ebc3ad2b069d332af".to_owned()
        ))
    );
    let fetched_by =
        loads(r#"{"name":"workflow-controller","version":"1.14.0"}"#).expect("fixture JSON");
    assert_eq!(block.get("fetched_by"), Some(&fetched_by));
    assert_eq!(block.get("source"), Some(&Value::Str("github".to_owned())));
    assert_eq!(
        block.get("query"),
        Some(&Value::Str("pr-list-v1".to_owned()))
    );
    assert_eq!(
        p::input_document(&block, "controller:j"),
        Value::Dict(vec![
            ("forge".to_owned(), block),
            ("run_ref".to_owned(), Value::Str("controller:j".to_owned())),
        ])
    );
}

// PurePartsTest.test_the_idempotence_comparison_is_against_the_last_report_digest
#[test]
fn the_idempotence_comparison_is_against_the_last_report_digest() {
    let raw = raw_of(&[OK], "", 7);
    let digest = p::raw_sha256(&raw);
    assert!(!p::is_unchanged(&raw, None));
    assert!(p::is_unchanged(&raw, Some(&digest)));
    assert!(!p::is_unchanged(&raw_of(&[FAILED], "", 7), Some(&digest)));
}

// PurePartsTest.test_the_wait_predicate_needs_all_three_conditions
#[test]
fn the_wait_predicate_needs_all_three_conditions() {
    let pending = raw_of(&[RUNNING], "", 7);
    assert_eq!(
        wait(&pending, "38f", CI_TEXT),
        p::Wait {
            applies: true,
            empty: false
        }
    );
    assert!(!wait(&pending, "38g", CI_TEXT).applies);
    assert!(!wait(&pending, "38f", "pr_fact_current: stale").applies);

    let second = "the automatic acceptance gate awaits a pull-request fact: pr_fact_current: stale; ci_green: pending";
    assert!(wait(&pending, "38f", second).applies);
    let detail = "the automatic acceptance gate awaits a pull-request fact: pr_fact_current: the record lacks ci_green";
    assert!(!wait(&pending, "38f", detail).applies);
    let colon = "the automatic acceptance gate awaits a pull-request fact: pr_fact_current: record missing field: ci_green: unknown";
    assert!(!wait(&pending, "38f", colon).applies);

    for standing_objection in [
        raw_of(&[RUNNING], "CHANGES_REQUESTED", 7),
        raw_of(&[RUNNING, FAILED], "", 7),
        raw_of(&[OK], "", 7),
    ] {
        assert!(!wait(&standing_objection, "38f", CI_TEXT).applies);
    }
}

// PurePartsTest.test_an_empty_rollup_waits_and_says_so
#[test]
fn an_empty_rollup_waits_and_says_so() {
    let pending = wait(&raw_of(&[], "", 7), "38f", CI_TEXT);
    assert_eq!(
        pending,
        p::Wait {
            applies: true,
            empty: true
        }
    );
    assert!(p::pending_text(pending, "").contains("no checks reported"));
    assert!(p::pending_text(
        p::Wait {
            applies: true,
            empty: false
        },
        ""
    )
    .contains("checks pending"));
}

// PurePartsTest.test_no_record_and_an_undecidable_answer_never_wait
#[test]
fn no_record_and_an_undecidable_answer_never_wait() {
    assert!(!wait("[]", "38f", CI_TEXT).applies);
    assert!(!wait("not json", "38f", CI_TEXT).applies);
    let first = raw_of(&[OK], "", 1);
    let second = raw_of(&[OK], "", 2);
    let two_open = format!(
        "{}, {}",
        first.trim_end_matches(']'),
        second.trim_start_matches('[')
    );
    assert!(!wait(&two_open, "38f", CI_TEXT).applies);
}

#[test]
fn reader_limits_surface_as_errors() {
    let deep = format!(
        r#"[{{"nested":{}0{}}}]"#,
        "[".repeat(MAX_READ_DEPTH),
        "]".repeat(MAX_READ_DEPTH)
    );
    for raw in [r#"[{"text":"\ud800"}]"#, &deep] {
        assert!(matches!(
            p::records_of(raw),
            Err(LoadsError::OutOfDomain(_))
        ));
        assert!(p::pending_checks(raw, Some("38f"), CI_TEXT).is_err());
    }
}
