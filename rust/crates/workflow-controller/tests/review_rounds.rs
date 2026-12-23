//! Exercise the review round counts and cap boundaries against the Python tests.

use workflow_controller::pynum::Num;
use workflow_controller::review_rounds as r;
use workflow_controller::value::{loads, Value};

const REPO: &str = "/target";
const ITEM: &str = "item-1";
const READY: &str = "AWAITING_LOCAL_PLAN_REVIEW";
const IMPLEMENTATION_READY: &str = "AWAITING_LOCAL_IMPLEMENTATION_REVIEW";
const LEGACY_READY: &str = "AWAITING_EXTERNAL_PLAN_REVIEW";

fn json(text: &str) -> Value {
    loads(text).expect("fixture JSON")
}

fn string(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn object(fields: &[(&str, Value)]) -> Value {
    Value::Dict(
        fields
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect(),
    )
}

fn with_fields(mut value: Value, overrides: &[(&str, Value)]) -> Value {
    let Value::Dict(fields) = &mut value else {
        panic!("fixture must be an object");
    };
    for (name, value) in overrides {
        if let Some((_, current)) = fields.iter_mut().find(|(key, _)| key == name) {
            *current = value.clone();
        } else {
            fields.push(((*name).to_owned(), value.clone()));
        }
    }
    value
}

fn state(phase: &str, plan: Option<i64>, implementation: Option<i64>) -> Value {
    object(&[
        ("phase", string(phase)),
        ("plan_revision", plan.map_or(Value::None, Value::int)),
        (
            "implementation_revision",
            implementation.map_or(Value::None, Value::int),
        ),
    ])
}

fn record(n: i64, pre_state: Value) -> Value {
    object(&[
        ("job_id", string(&format!("j{n:03}"))),
        ("created_at", string(&format!("2026-10-16T10:{n:02}:00Z"))),
        ("target_repo", string(REPO)),
        ("work_item_id", string(ITEM)),
        ("status", string("FINISHED")),
        ("pre_state", pre_state),
        ("protocol", protocol(n, "plan.review.local", "progress")),
    ])
}

fn protocol(n: i64, action: &str, reconcile: &str) -> Value {
    object(&[
        ("action_id", string(action)),
        ("decided_ns", Value::int(n)),
        ("reconcile", object(&[("class", string(reconcile))])),
    ])
}

fn plan_job(n: i64, phase: &str, revision: i64) -> Value {
    record(n, state(phase, Some(revision), None))
}

fn implementation_job(n: i64, phase: &str, revision: Option<i64>) -> Value {
    record(n, state(phase, None, revision))
}

fn current(snapshot: &Value, stage: &str, records: &[Value]) -> (Value, &'static str) {
    r::current_round(snapshot, stage, records, &string(REPO), &string(ITEM))
        .expect("count the round")
}

fn jobs(n: i64) -> (Value, &'static str) {
    (Value::int(n), "jobs")
}

// WorkflowIntegerTest.test_an_integer_is_used_as_given
#[test]
fn an_integer_is_used_as_given() {
    let snapshot = with_fields(
        state(READY, Some(2), None),
        &[("review_round", json(r#"{"plan":7,"implementation":3}"#))],
    );
    assert_eq!(current(&snapshot, "plan", &[]), (Value::int(7), "workflow"));
    assert_eq!(
        current(&snapshot, "implementation", &[]),
        (Value::int(3), "workflow")
    );
}

// WorkflowIntegerTest.test_null_missing_and_non_integer_fall_back_and_are_never_zero
#[test]
fn null_missing_and_non_integer_fall_back_and_are_never_zero() {
    for rounds in [
        r#"{"plan":null,"implementation":null}"#,
        "{}",
        "null",
        r#"{"plan":"3","implementation":true}"#,
        r#"{"plan":0,"implementation":0}"#,
    ] {
        let mut snapshot = state(READY, Some(2), None);
        if rounds != "null" {
            snapshot = with_fields(snapshot, &[("review_round", json(rounds))]);
        }
        assert_eq!(current(&snapshot, "plan", &[]), jobs(1), "{rounds}");
        assert_eq!(
            current(&snapshot, "implementation", &[]),
            jobs(1),
            "{rounds}"
        );
    }
}

// WorkflowIntegerTest.test_a_missing_snapshot_still_counts_at_least_one
#[test]
fn a_missing_snapshot_still_counts_at_least_one() {
    assert_eq!(current(&Value::None, "plan", &[]), jobs(1));
    assert_eq!(current(&Value::None, "implementation", &[]), jobs(1));
}

// ImplementationCountTest.test_counts_rises_whichever_action_status_or_class
#[test]
fn counts_rises_whichever_action_status_or_class() {
    let records = [
        with_fields(
            implementation_job(1, IMPLEMENTATION_READY, Some(1)),
            &[(
                "protocol",
                protocol(1, "implementation.review.local", "progress"),
            )],
        ),
        with_fields(
            implementation_job(2, "REVISING_IMPLEMENTATION", Some(1)),
            &[(
                "protocol",
                protocol(2, "implementation.apply_review", "gate_reached"),
            )],
        ),
        with_fields(
            implementation_job(3, IMPLEMENTATION_READY, Some(2)),
            &[
                (
                    "protocol",
                    protocol(3, "implementation.review.local", "no_progress"),
                ),
                ("status", string("FAILED")),
            ],
        ),
        with_fields(
            implementation_job(4, IMPLEMENTATION_READY, Some(3)),
            &[(
                "protocol",
                protocol(4, "functional.apply_findings", "progress"),
            )],
        ),
    ];
    let snapshot = state(IMPLEMENTATION_READY, None, Some(4));
    assert_eq!(current(&snapshot, "implementation", &records), jobs(4));
}

// ImplementationCountTest.test_a_same_content_republication_is_not_a_round
#[test]
fn a_same_content_republication_is_not_a_round() {
    let records = [
        implementation_job(1, "REVISING_IMPLEMENTATION", Some(3)),
        implementation_job(2, "REVISING_IMPLEMENTATION", Some(3)),
    ];
    let snapshot = state(IMPLEMENTATION_READY, None, Some(3));
    assert_eq!(current(&snapshot, "implementation", &records), jobs(1));
}

// ImplementationCountTest.test_null_missing_and_a_decrease_are_skipped
#[test]
fn null_missing_and_a_decrease_are_skipped() {
    let records = [
        implementation_job(1, "X", Some(2)),
        implementation_job(2, "X", None),
        record(3, json(r#"{"phase":"X"}"#)),
        implementation_job(4, "X", Some(1)),
        implementation_job(5, "X", Some(2)),
    ];
    let snapshot = state("X", None, Some(3));
    assert_eq!(current(&snapshot, "implementation", &records), jobs(3));
}

// ImplementationCountTest.test_a_hand_made_rise_between_two_jobs_is_counted
#[test]
fn a_hand_made_rise_between_two_jobs_is_counted() {
    let records = [
        implementation_job(1, "X", Some(1)),
        implementation_job(2, "X", Some(2)),
    ];
    let snapshot = state("X", None, Some(2));
    assert_eq!(current(&snapshot, "implementation", &records), jobs(2));
}

// ImplementationCountTest.test_other_repositories_items_and_gate_blocked_records_are_ignored
#[test]
fn other_repositories_items_and_gate_blocked_records_are_ignored() {
    let records = [
        implementation_job(1, "X", Some(1)),
        with_fields(
            implementation_job(2, "X", Some(5)),
            &[("target_repo", string("/other"))],
        ),
        with_fields(
            implementation_job(3, "X", Some(6)),
            &[("work_item_id", string("other"))],
        ),
        with_fields(
            implementation_job(4, "X", Some(7)),
            &[("status", string("GATE_BLOCKED"))],
        ),
        implementation_job(5, "X", Some(2)),
    ];
    let snapshot = state("X", None, Some(2));
    assert_eq!(current(&snapshot, "implementation", &records), jobs(2));
}

// ImplementationCountTest.test_the_records_are_read_oldest_first_whatever_their_order
#[test]
fn the_records_are_read_oldest_first_whatever_their_order() {
    let records = [
        implementation_job(3, "X", Some(3)),
        implementation_job(1, "X", Some(1)),
        implementation_job(2, "X", Some(2)),
    ];
    let snapshot = state("X", None, Some(3));
    assert_eq!(current(&snapshot, "implementation", &records), jobs(3));
}

// PlanCountTest.test_a_revision_counts_once_however_many_observations_show_it
#[test]
fn a_revision_counts_once_however_many_observations_show_it() {
    let records = [
        plan_job(1, READY, 2),
        plan_job(2, READY, 2),
        plan_job(3, READY, 3),
    ];
    assert_eq!(
        current(&state(READY, Some(3), None), "plan", &records),
        jobs(2)
    );
}

// PlanCountTest.test_authoring_phases_never_count
#[test]
fn authoring_phases_never_count() {
    for phase in ["PLANNING", "REVISING_PLAN", "AMENDING_PLAN"] {
        let records = [plan_job(1, phase, 1), plan_job(2, phase, 2)];
        assert_eq!(
            current(&state(READY, Some(3), None), "plan", &records),
            jobs(1),
            "{phase}"
        );
    }
}

// PlanCountTest.test_a_missing_phase_or_non_integer_revision_is_ignored
#[test]
fn a_missing_phase_or_non_integer_revision_is_ignored() {
    let records = [
        record(1, json(r#"{"plan_revision":2}"#)),
        record(2, state(READY, None, None)),
        record(
            3,
            with_fields(
                state(READY, None, None),
                &[("plan_revision", Value::Bool(true))],
            ),
        ),
    ];
    assert_eq!(
        current(&state("PLANNING", Some(4), None), "plan", &records),
        jobs(1)
    );
}

// PlanCountTest.test_interrupted_authoring_counts_one_round
#[test]
fn interrupted_authoring_counts_one_round() {
    let records = [
        plan_job(1, READY, 2),
        plan_job(2, "REVISING_PLAN", 2),
        plan_job(3, "REVISING_PLAN", 3),
    ];
    assert_eq!(
        current(&state(READY, Some(4), None), "plan", &records),
        jobs(2)
    );
}

// PlanCountTest.test_a_precreated_planning_child_first_publication_is_round_one
#[test]
fn a_precreated_planning_child_first_publication_is_round_one() {
    let mut records: Vec<_> = (1..=2)
        .map(|n| {
            with_fields(
                plan_job(n, "PLANNING", 1),
                &[("protocol", protocol(n, "plan.author", "progress"))],
            )
        })
        .collect();
    assert_eq!(
        current(&state(READY, Some(2), None), "plan", &records),
        jobs(1)
    );
    records.push(plan_job(3, READY, 2));
    assert_eq!(
        current(&state(READY, Some(3), None), "plan", &records),
        jobs(2)
    );
}

// PlanCountTest.test_a_version_1_item_is_counted_at_its_own_ready_phase
#[test]
fn a_version_1_item_is_counted_at_its_own_ready_phase() {
    let at = |phase, revision, version: Option<&str>| {
        with_fields(
            state(phase, Some(revision), None),
            &[(
                "governing_workflow_version",
                version.map_or(Value::None, string),
            )],
        )
    };
    let seen = |n, phase, revision, version| record(n, at(phase, revision, version));
    let legacy = Some("1");
    assert_eq!(current(&at(LEGACY_READY, 1, legacy), "plan", &[]), jobs(1));
    let mut records = vec![seen(1, LEGACY_READY, 1, legacy)];
    assert_eq!(
        current(&at(LEGACY_READY, 2, legacy), "plan", &records),
        jobs(2)
    );
    records.push(seen(2, LEGACY_READY, 2, legacy));
    assert_eq!(
        current(&at(LEGACY_READY, 3, legacy), "plan", &records),
        jobs(3)
    );

    let records = [seen(1, READY, 1, legacy), seen(2, READY, 2, legacy)];
    assert_eq!(
        current(&at(LEGACY_READY, 3, legacy), "plan", &records),
        jobs(1)
    );
    for version in [Some("2.2"), Some("2.1"), None] {
        let records = [
            seen(1, LEGACY_READY, 1, version),
            seen(2, LEGACY_READY, 2, version),
            seen(3, READY, 3, version),
        ];
        assert_eq!(current(&at(READY, 3, version), "plan", &records), jobs(1));
    }
    let version = Some("2.2");
    let records = [seen(1, READY, 1, version), seen(2, READY, 2, version)];
    assert_eq!(current(&at(READY, 3, version), "plan", &records), jobs(3));
}

// PlanCountTest.test_the_ready_phase_pin_is_not_changed_by_the_version_1_rule
#[test]
fn the_ready_phase_pin_is_not_changed_by_the_version_1_rule() {
    assert!(!r::PLAN_REVIEW_READY_PHASES.contains(&LEGACY_READY));
}

#[test]
fn list_and_dict_phases_are_treated_as_unready() {
    for phase in [json("[]"), json("{}")] {
        let first = object(&[("phase", phase), ("plan_revision", Value::int(1))]);
        let records = [record(1, first)];
        assert_eq!(
            current(&state(READY, Some(2), None), "plan", &records),
            jobs(1)
        );
    }
}

fn capped(action: &str, round: i64, cap: i64) -> bool {
    r::cap_decision(action, &Num::from(round), &Num::from(cap))
}

const UNCAPPED_ACTIONS: &[&str] = &[
    "plan.start",
    "plan.author",
    "plan.record_external",
    "implementation.checkpoint",
    "implementation.self_review",
    "implementation.record_external",
    "functional.prepare",
    "functional.apply_findings",
    "",
];

// CapDecisionTest.test_apply_stops_at_the_cap
#[test]
fn apply_stops_at_the_cap() {
    for action in ["plan.apply_review", "implementation.apply_review"] {
        assert!(!capped(action, 3, 4), "{action}");
        assert!(capped(action, 4, 4), "{action}");
        assert!(capped(action, 5, 4), "{action}");
    }
}

// CapDecisionTest.test_local_review_stops_above_the_cap
#[test]
fn local_review_stops_above_the_cap() {
    for action in ["plan.review.local", "implementation.review.local"] {
        assert!(!capped(action, 4, 4), "{action}");
        assert!(capped(action, 5, 4), "{action}");
    }
}

// CapDecisionTest.test_no_other_action_stops
#[test]
fn no_other_legacy_action_stops() {
    for action in UNCAPPED_ACTIONS
        .iter()
        .copied()
        .chain(["plan.review.external", "implementation.review.external"])
    {
        assert!(!capped(action, 100, 1), "{action}");
    }
}

// CapDecisionTest.test_stage_of_action
#[test]
fn stage_of_action() {
    for (action, stage) in [
        (Some("plan.apply_review"), "plan"),
        (Some("implementation.review.external"), "implementation"),
        (Some("functional.apply_findings"), "functional"),
        (None, "none"),
        (Some("pr.apply_review"), "none"),
    ] {
        assert_eq!(r::stage_of(action), stage);
    }
}

// SplitRoundsTest.test_both_integers_are_read_per_stage
#[test]
fn both_integers_are_read_per_stage() {
    let snapshot = with_fields(
        state(READY, None, None),
        &[(
            "review_round",
            json(
                r#"{"plan_local":2,"plan_external":0,"implementation_local":5,"implementation_external":3}"#,
            ),
        )],
    );
    for (stage, local, external) in [("plan", 2, 0), ("implementation", 5, 3)] {
        let counts = r::split_rounds(&snapshot, stage).expect("both counts");
        assert_eq!(
            (Value::from(counts.local), Value::from(counts.external)),
            (Value::int(local), Value::int(external))
        );
    }
}

// SplitRoundsTest.test_one_null_missing_or_malformed_count_is_no_split_counts
#[test]
fn one_null_missing_or_malformed_count_is_no_split_counts() {
    for rounds in [
        "null",
        "{}",
        r#"{"plan_local":2,"plan_external":null}"#,
        r#"{"plan_local":null,"plan_external":1}"#,
        r#"{"plan_local":2}"#,
        r#"{"plan_local":"2","plan_external":1}"#,
        r#"{"plan_local":true,"plan_external":1}"#,
        r#"{"plan_local":-1,"plan_external":1}"#,
    ] {
        let mut snapshot = state(READY, None, None);
        if rounds != "null" {
            snapshot = with_fields(snapshot, &[("review_round", json(rounds))]);
        }
        assert!(r::split_rounds(&snapshot, "plan").is_none(), "{rounds}");
    }
    assert!(r::split_rounds(&Value::None, "plan").is_none());
}

fn caps(local: Option<i64>, external: Option<i64>, deprecated: i64, given: bool) -> (i64, i64) {
    let caps = r::effective_caps(local, external, deprecated, given);
    (caps.local, caps.external)
}

// EffectiveCapsTest.test_defaults
#[test]
fn defaults() {
    assert_eq!(caps(None, None, 4, false), (6, 4));
}

// EffectiveCapsTest.test_the_deprecated_cap_sets_every_cap_still_unset
#[test]
fn the_deprecated_cap_sets_every_cap_still_unset() {
    assert_eq!(caps(None, None, 9, true), (9, 9));
    assert_eq!(caps(Some(2), None, 9, true), (2, 9));
    assert_eq!(caps(None, Some(3), 9, true), (9, 3));
}

// EffectiveCapsTest.test_a_deprecated_cap_not_given_is_ignored
#[test]
fn a_deprecated_cap_not_given_is_ignored() {
    assert_eq!(caps(None, None, 4, false), (6, 4));
    assert_eq!(caps(None, None, 9, false), (6, 4));
}

// EffectiveCapsTest.test_an_own_cap_always_wins
#[test]
fn an_own_cap_always_wins() {
    assert_eq!(caps(Some(2), Some(3), 9, true), (2, 3));
    assert_eq!(caps(Some(2), Some(3), 9, false), (2, 3));
}

// EffectiveCapsTest.test_a_deprecated_four_given_on_the_command_line_sets_both
#[test]
fn a_deprecated_four_given_on_the_command_line_sets_both() {
    assert_eq!(caps(None, None, 4, true), (4, 4));
}

fn split_cap(action: &str, local: i64, external: i64) -> Option<&'static str> {
    let counts = r::SplitRounds {
        local: Num::from(local),
        external: Num::from(external),
    };
    r::split_cap_decision(
        action,
        &counts,
        &r::RoundCaps {
            local: 6,
            external: 4,
        },
    )
}

// SplitCapDecisionTest.test_apply_stops_at_either_cap_and_names_which
#[test]
fn apply_stops_at_either_cap_and_names_which() {
    for action in ["plan.apply_review", "implementation.apply_review"] {
        for (local, external, expected) in [
            (5, 3, None),
            (6, 1, Some("local")),
            (7, 1, Some("local")),
            (2, 4, Some("external")),
            (2, 5, Some("external")),
            (6, 4, Some("local")),
        ] {
            assert_eq!(
                split_cap(action, local, external),
                expected,
                "{action} at ({local}, {external})"
            );
        }
    }
}

// SplitCapDecisionTest.test_local_review_stops_at_the_local_cap_only
#[test]
fn local_review_stops_at_the_local_cap_only() {
    for action in ["plan.review.local", "implementation.review.local"] {
        assert_eq!(split_cap(action, 5, 4), None, "{action}");
        assert_eq!(split_cap(action, 6, 0), Some("local"), "{action}");
        assert_eq!(split_cap(action, 7, 0), Some("local"), "{action}");
    }
}

// SplitCapDecisionTest.test_external_review_stops_at_the_external_cap_only
#[test]
fn external_review_stops_at_the_external_cap_only() {
    for action in ["plan.review.external", "implementation.review.external"] {
        assert_eq!(split_cap(action, 6, 3), None, "{action}");
        assert_eq!(split_cap(action, 0, 4), Some("external"), "{action}");
        assert_eq!(split_cap(action, 0, 5), Some("external"), "{action}");
    }
}

// SplitCapDecisionTest.test_no_other_action_stops
#[test]
fn no_other_split_action_stops() {
    for action in UNCAPPED_ACTIONS {
        assert_eq!(split_cap(action, 100, 100), None, "{action}");
    }
}

// SplitCapDecisionTest.test_external_review_is_not_a_fallback_capped_action
#[test]
fn external_review_is_not_a_fallback_capped_action() {
    for action in r::EXTERNAL_REVIEW_ACTIONS {
        assert!(!r::CAPPED_ACTIONS.contains(action));
        assert!(!capped(action, 100, 1), "{action}");
    }
}
