//! Tests of the ported decision table, under the names of the Python tests they mirror.

use std::collections::BTreeSet;
use std::path::PathBuf;

use workflow_controller::decision::{
    self, apply_dispatch_rule, classify_command_files, classify_selected_action, command_token,
    decide, decide_no_work_item, derive_user_only_commands, explain_gate_command, phase_from_wire,
    phase_to_wire, uniform_decline_reason, Decision, DecisionError, Phase, WorkItem,
};
use workflow_controller::errors::ErrorKind;
use workflow_controller::value::Value;

const ROOT: &str = "/nonexistent-target";
const VERSIONS: [Option<&str>; 4] = [Some("1"), Some("2.1"), Some("2.2"), None];

const EXPECTED_USER_ONLY: [&str; 4] = [
    "accept-milestone",
    "approve-review",
    "recover-implementation-provenance",
    "request-plan-amendment",
];

const SELECTED_TOKEN_BY_PHASE: [(&str, &str); 9] = [
    ("PLANNING", "/milestone-plan"),
    ("REVISING_PLAN", "/apply-plan-review"),
    ("AWAITING_LOCAL_PLAN_REVIEW", "/review-plan"),
    (
        "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
        "/record-manual-plan-review",
    ),
    ("AWAITING_EXTERNAL_PLAN_REVIEW", "/apply-plan-review"),
    ("AMENDING_PLAN", "/milestone-plan"),
    ("IMPLEMENTING", "/milestone-implement"),
    ("SELF_REVIEWING_IMPLEMENTATION", "/milestone-implement"),
    (
        "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
        "/review-implementation",
    ),
];

const GATE_PHASES: [&str; 5] = [
    "AWAITING_PLAN_APPROVAL",
    "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
    "APPLYING_REVIEW_FEEDBACK",
    "AWAITING_FUNCTIONAL_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
];

const NO_ACTION_PHASES: [&str; 2] = ["LEGACY_READY", "MILESTONE_COMPLETE"];

fn text(s: &str) -> Value {
    Value::Str(s.to_owned())
}

fn version(v: Option<&str>) -> Value {
    v.map_or(Value::None, text)
}

fn approval(status: &str) -> Value {
    Value::Dict(vec![("status".to_owned(), text(status))])
}

fn try_decide(phase: &str, v: Option<&str>, plan: &Value) -> Result<Decision, DecisionError> {
    decide(
        ROOT,
        &WorkItem {
            work_item_id: &text("wi-1"),
            phase: &text(phase),
            governing_workflow_version: &version(v),
            plan_approval: plan,
        },
    )
}

fn decided(phase: &str, v: Option<&str>, plan: &Value) -> Decision {
    try_decide(phase, v, plan).unwrap()
}

fn triple_listed(phase: &str, v: Option<&str>, token: &str) -> bool {
    decision::AUTOMATIC_TRIPLES
        .iter()
        .any(|(p, w, t)| *p == Phase::named(phase) && *w == v && *t == token)
}

fn command(result: &Decision) -> Option<&str> {
    result.action.as_ref().map(|a| a.command.as_str())
}

fn refusal(error: DecisionError) -> ErrorKind {
    match error {
        DecisionError::Refused(error) => error.kind,
        DecisionError::Raised(error) => panic!("raised {}", error.message()),
    }
}

/// A command directory holding one file per name of the reference release, each recognised as
/// the release's file is.
fn commands_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("decision-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for stem in decision::SELECTED_COMMANDS {
        write(&dir, stem, "Body.\n");
    }
    for (stem, _) in decision::DELIBERATELY_NOT_SELECTED_COMMANDS {
        write(&dir, stem, "Body.\n");
    }
    for stem in EXPECTED_USER_ONLY {
        write(
            &dir,
            stem,
            "Calls workflow_state.validate_user_confirmation.\n",
        );
    }
    dir
}

fn write(dir: &std::path::Path, stem: &str, content: &str) {
    std::fs::write(dir.join(format!("{stem}.md")), content).unwrap();
}

#[test]
fn test_two_directional_equality_against_hand_copied_twenty() {
    let hand_copied: BTreeSet<&str> = SELECTED_TOKEN_BY_PHASE
        .iter()
        .map(|(phase, _)| *phase)
        .chain(GATE_PHASES)
        .chain(NO_ACTION_PHASES)
        .chain([
            "SELF_REVIEWING_PLAN",
            "AWAITING_TECHNICAL_APPROVAL",
            "FIXING_FUNCTIONAL_FINDINGS",
            "AWAITING_USER_ACCEPTANCE",
        ])
        .collect();
    let known: BTreeSet<&str> = decision::KNOWN_PHASES.iter().copied().collect();
    assert_eq!(known, hand_copied);
    assert_eq!(decision::KNOWN_PHASES.len(), 20);
}

#[test]
fn test_the_expectation_groups_partition_every_known_phase() {
    assert_eq!(
        SELECTED_TOKEN_BY_PHASE.len()
            + GATE_PHASES.len()
            + NO_ACTION_PHASES.len()
            + decision::VOCABULARY_PHASES.len(),
        decision::KNOWN_PHASES.len()
    );
}

#[test]
fn test_every_phase_and_version_is_classified_by_automatic_triples_membership() {
    for (phase, token) in SELECTED_TOKEN_BY_PHASE {
        for v in VERSIONS {
            let result = decided(phase, v, &approval("CURRENT"));
            let expected = triple_listed(phase, v, token);
            assert_eq!(result.automatic, expected, "{phase} {v:?}");
            assert_eq!(result.declined, !expected);
            assert!(result.gate.is_none());
            assert_eq!(command(&result), Some(format!("{token} wi-1").as_str()));
        }
    }
}

#[test]
fn test_gate_and_no_action_phases_are_never_automatic_at_any_version() {
    for phase in GATE_PHASES.into_iter().chain(NO_ACTION_PHASES) {
        for v in VERSIONS {
            let result = decided(phase, v, &approval("CURRENT"));
            assert!(!result.automatic && !result.declined);
            assert!(result.action.is_none());
            assert_eq!(result.gate.is_some(), GATE_PHASES.contains(&phase));
        }
    }
}

#[test]
fn test_the_shape_invariant_holds_at_every_phase_and_version() {
    let (mut declined, mut gated) = (BTreeSet::new(), BTreeSet::new());
    for phase in decision::KNOWN_PHASES {
        if decision::VOCABULARY_PHASES.contains(phase) {
            continue;
        }
        for v in VERSIONS {
            for plan in [Value::None, approval("CURRENT")] {
                let key = (*phase, v, plan != Value::None);
                let result = decided(phase, v, &plan);
                if let Some(gate) = &result.gate {
                    gated.insert(key);
                    assert!(result.action.is_none() && !result.automatic && !result.declined);
                    assert_eq!(gate.phase, *phase);
                } else if result.declined {
                    declined.insert(key);
                    assert!(result.action.is_some() && !result.automatic);
                } else if result.automatic {
                    assert!(result.action.is_some());
                } else {
                    assert!(result.action.is_none());
                    assert!(NO_ACTION_PHASES.contains(phase));
                }
            }
        }
    }
    assert!(!declined.is_empty() && !gated.is_empty());
    assert!(declined.is_disjoint(&gated));
}

#[test]
fn test_no_action_names_a_user_only_command_for_any_known_phase() {
    for phase in decision::KNOWN_PHASES {
        let Ok(result) = try_decide(phase, Some("2.1"), &Value::None) else {
            continue;
        };
        if let Some(command) = command(&result) {
            let stem = command_token(command).unwrap().trim_start_matches('/');
            assert!(!EXPECTED_USER_ONLY.contains(&stem), "{phase}");
        }
    }
}

#[test]
fn test_every_vocabulary_phase_raises_no_supported_action_error() {
    for phase in decision::VOCABULARY_PHASES {
        let error = try_decide(phase, Some("2.1"), &Value::None).unwrap_err();
        assert_eq!(refusal(error), ErrorKind::NoSupportedActionError);
    }
}

#[test]
fn test_discriminating_false_negative_surface_form_is_still_counted() {
    let dir = commands_dir("plain-prose");
    write(
        &dir,
        "synthetic-plain-prose",
        "This command quietly calls workflow_state.validate_synthetic_confirmation before doing \
         anything else, in a sentence with no markdown structure at all.\n",
    );
    let derived = derive_user_only_commands(&dir).unwrap();
    assert!(derived.contains("synthetic-plain-prose"));
}

#[test]
fn test_discriminating_false_positive_citation_is_not_counted() {
    let dir = commands_dir("citation");
    write(
        &dir,
        "milestone-plan",
        "This command's step 4 behaves identically in spirit to `/approve-review`'s own \
         `validate_user_confirmation` guard, but never calls it.\n",
    );
    let derived = derive_user_only_commands(&dir).unwrap();
    assert!(!derived.contains("milestone-plan"));
}

#[test]
fn test_an_eighteenth_unclassifiable_command_file_fails_the_suite() {
    let dir = commands_dir("unclassifiable");
    write(&dir, "some-new-command", "A brand-new command file.\n");
    let error = classify_command_files(&dir).unwrap_err();
    assert_eq!(refusal(error), ErrorKind::NoSupportedActionError);
}

#[test]
fn test_missing_commands_directory_fails_closed() {
    let missing = commands_dir("missing").join("does-not-exist");
    let error = classify_command_files(&missing).unwrap_err();
    assert_eq!(refusal(error), ErrorKind::MissingCommandsDirectoryError);
}

#[test]
fn test_commands_path_that_is_a_file_fails_closed() {
    let file = commands_dir("is-a-file").join("milestone-plan.md");
    let error = classify_command_files(&file).unwrap_err();
    assert_eq!(refusal(error), ErrorKind::MissingCommandsDirectoryError);
}

#[test]
fn test_front_matter_flag_alone_classifies_a_file_user_only() {
    let dir = commands_dir("flag-only");
    write(
        &dir,
        "synthetic-flag-only",
        "---\ndescription: synthetic\ndisable-model-invocation: true\n---\n\nBody.\n",
    );
    let classes = classify_command_files(&dir).unwrap();
    assert!(classes.contains(&("synthetic-flag-only".to_owned(), "user_only")));
}

#[test]
fn test_flag_mentioned_only_in_the_body_is_not_a_declaration() {
    let dir = commands_dir("body-mention");
    write(
        &dir,
        "milestone-plan",
        "This command's prose discusses disable-model-invocation: true as a concept.\n",
    );
    let classes = classify_command_files(&dir).unwrap();
    assert!(classes.contains(&("milestone-plan".to_owned(), "selected")));
}

#[test]
fn test_command_stems_are_a_subset_of_selected_commands() {
    for (_, _, token) in decision::AUTOMATIC_TRIPLES {
        assert!(token.starts_with('/') && !token.contains(' '), "{token}");
        assert!(decision::SELECTED_COMMANDS.contains(&&token[1..]));
    }
}

#[test]
fn test_no_triple_names_a_user_only_command() {
    for (_, _, token) in decision::AUTOMATIC_TRIPLES {
        assert!(!EXPECTED_USER_ONLY.contains(&&token[1..]));
    }
}

#[test]
fn test_command_token_is_the_first_word() {
    assert_eq!(
        command_token("/milestone-plan wi-1").unwrap(),
        "/milestone-plan"
    );
    assert_eq!(command_token("/milestone-plan").unwrap(), "/milestone-plan");
}

#[test]
fn test_the_former_interim_phases_classify_by_the_rule_alone() {
    for (phase, token) in [
        (
            "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
            "/review-implementation",
        ),
        (
            "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
            "/record-manual-implementation-review",
        ),
        ("APPLYING_REVIEW_FEEDBACK", "/apply-implementation-review"),
    ] {
        let line = format!("{token} wi-1");
        let named = Phase::named(phase);
        let at_2_2 = classify_selected_action(&named, &text("2.2"), &line).unwrap();
        assert!(at_2_2.automatic);
        assert_eq!(at_2_2.decline_reason, None);
        let at_2_1 = classify_selected_action(&named, &text("2.1"), &line).unwrap();
        assert!(!at_2_1.automatic);
        assert_eq!(
            at_2_1.decline_reason,
            Some(uniform_decline_reason(&named, &text("2.1"), &line).unwrap())
        );
    }
}

#[test]
fn test_the_uniform_reason_names_the_phase_version_and_command() {
    let reason = uniform_decline_reason(
        &Phase::named("AMENDING_PLAN"),
        &text("2.2"),
        "/milestone-plan wi-1",
    )
    .unwrap();
    assert_eq!(
        reason,
        "AMENDING_PLAN selects /milestone-plan wi-1, which is model-invocable, but no verifiable \
         ExpectedOutcome is declared for (AMENDING_PLAN, \"2.2\", /milestone-plan), so this \
         Controller reports it instead of launching it"
    );
    let unversioned = uniform_decline_reason(
        &Phase::named("PLANNING"),
        &Value::None,
        "/milestone-plan wi-1",
    )
    .unwrap();
    assert!(unversioned.contains("(PLANNING, None, /milestone-plan)"));
}

#[test]
fn test_a_gate_or_no_action_decision_passes_through_the_rule_unchanged() {
    for phase in ["AWAITING_PLAN_APPROVAL", "LEGACY_READY", "AMENDING_PLAN"] {
        let result = decided(phase, Some("2.2"), &Value::None);
        assert_eq!(
            apply_dispatch_rule(result.clone(), &text("2.2")).unwrap(),
            result
        );
    }
}

#[test]
fn test_a_stale_or_absent_plan_approval_gates() {
    let plans = [
        Value::None,
        approval("STALE"),
        Value::Dict(Vec::new()),
        approval("current"),
        Value::List(vec![text("CURRENT")]),
        text("CURRENT"),
    ];
    for phase in ["IMPLEMENTING", "SELF_REVIEWING_IMPLEMENTATION"] {
        for v in ["2.1", "2.2"] {
            for plan in &plans {
                let result = decided(phase, Some(v), plan);
                assert!(result.action.is_none() && !result.automatic && !result.declined);
                assert!(result.evidence[0].starts_with("plan_approval: "));
                let gate = result.gate.unwrap();
                assert_eq!(gate.phase, phase);
                assert_eq!(
                    gate.what_is_required,
                    "/milestone-implement's entry validation (step 1a) refuses on a missing or \
                     stale plan approval"
                );
                assert_eq!(
                    gate.safe_resume_command,
                    explain_gate_command(&gate.repository, &text("wi-1")).unwrap()
                );
            }
        }
    }
}

#[test]
fn test_the_gate_never_names_a_user_only_command() {
    let result = decided("IMPLEMENTING", Some("2.2"), &Value::None);
    let resume = result.gate.unwrap().safe_resume_command;
    for stem in EXPECTED_USER_ONLY {
        assert!(!resume.contains(stem));
    }
}

#[test]
fn test_no_phase_is_never_a_known_phase_and_never_none() {
    assert_ne!(Phase::NoPhase, Phase::named(decision::NO_PHASE_WIRE));
    assert!(!decision::KNOWN_PHASES.contains(&Phase::NoPhase.to_string().as_str()));
}

#[test]
fn test_returns_no_phase_and_bare_milestone_plan() {
    let result = decide_no_work_item(None).unwrap();
    assert_eq!(result.observed_phase, Phase::NoPhase);
    assert_eq!(command(&result), Some("/milestone-plan"));
    assert!(result.automatic && !result.declined);
    assert!(result.gate.is_none());
    assert!(!result.reason.is_empty());
}

#[test]
fn test_round_trip_is_the_identity_for_every_domain_member() {
    let phases = decision::KNOWN_PHASES.iter().map(|p| Phase::named(*p));
    for phase in phases.chain([Phase::NoPhase]) {
        let wire = text(phase_to_wire(&phase));
        assert_eq!(phase_from_wire(&wire).unwrap(), phase);
    }
}

#[test]
fn test_reader_refuses_null_bare_none_string_and_unrecognised_strings() {
    for bad in [Value::None, text("None"), text("not-a-phase"), text("")] {
        let error = phase_from_wire(&bad).unwrap_err();
        assert_eq!(refusal(error), ErrorKind::UnknownPhaseError);
    }
}

const READY_PHASES: [&str; 3] = [
    "AWAITING_LOCAL_PLAN_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
    "AWAITING_PLAN_APPROVAL",
];

#[test]
fn test_no_automatic_triple_runs_milestone_plan_at_a_ready_phase() {
    for phase in READY_PHASES {
        for v in VERSIONS {
            assert!(!triple_listed(phase, v, "/milestone-plan"));
        }
    }
}

#[test]
fn test_the_phase_table_never_selects_it_at_a_ready_phase() {
    for phase in READY_PHASES {
        for v in ["1", "2.1", "2.2"] {
            let result = decided(phase, Some(v), &Value::None);
            assert!(!command(&result).is_some_and(|c| c.starts_with("/milestone-plan")));
            if let Some(gate) = result.gate {
                assert!(!gate.safe_resume_command.contains("/milestone-plan"));
            }
        }
    }
}
