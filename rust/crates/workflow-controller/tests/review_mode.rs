//! The tests of the Controller's `tests/test_review_mode.py` that need neither the command line
//! nor the job runner, with the same names. The cases `c14-review-*` compare every choice and text.

use std::collections::BTreeSet;

use workflow_controller::harness;
use workflow_controller::protocol::Check;
use workflow_controller::review_mode::{
    choose, distinct_harness, mixed_lane_reason, needs_signal, read_signal, signal_of_checks,
    worker_families, Choice, Kind, Signal, Stage, MODE_AUTO, MODE_CROSS_MODEL, MODE_MANUAL,
    MODE_SINGLE_PROVIDER,
};
use workflow_controller::routing::{self, RoutingOptions};

const STAGES: [Stage; 2] = [Stage::Plan, Stage::Implementation];

// The `gate_policy` checks of the Controller's `tests/verify_captures`: status and detail.
const LOWERING: &str = "gate-lowering event: the adoption 3fa86993e05f (commit 2f9b33400c42) \
                        lowers plan_approval.require, technical_approval.require";
const LOWERING_ONLY: (&str, &str) = ("warn", LOWERING);
const NO_POLICY: (&str, &str) = ("pass", "no gate policy file; the default applies");
const FILE_TIGHTENED: (&str, &str) = (
    "warn",
    "docs/ai-workflow/GATE_POLICY.json (9be5c10431aa) is not adopted and tightens the policy; it \
     takes effect now and stays in effect once observed; a stricter setting is observed but not \
     yet recorded in a committed floor (a /satisfy-gate run records it, or adopt it); \
     gate-lowering event: the adoption 3fa86993e05f (commit e3a06b66dc61) lowers \
     plan_approval.require, technical_approval.require",
);
const REVERTED_FILE: (&str, &str) = (
    "warn",
    "docs/ai-workflow/GATE_POLICY.json loosens plan_approval.human; the loosening is ignored (only \
     /adopt-gate-policy loosens); gate-lowering event: the adoption 3fa86993e05f (commit \
     4c3eab92fb02) lowers plan_approval.require, technical_approval.require",
);
const INVALID_FILE: (&str, &str) = (
    "fail",
    "docs/ai-workflow/GATE_POLICY.json is invalid (docs/ai-workflow/GATE_POLICY.json is not valid \
     JSON: Expecting property name enclosed in double quotes: line 1 column 3 (char 2)); the \
     adopted policy and the recorded floor stay in effect; gate-lowering event: the adoption \
     3fa86993e05f (commit 6d6ef93f3493) lowers plan_approval.require, technical_approval.require",
);
const UNREFERENCED: &str = "1 review verdict(s) were recorded without a run_ref, so the producing \
                            run cannot be traced (a/LOCAL_MODEL_PLAN_REVIEW)";
const CANCELLED: [(&str, &str); 4] = [NO_POLICY, FILE_TIGHTENED, INVALID_FILE, REVERTED_FILE];

fn signal((status, detail): (&str, &str)) -> Signal {
    read_signal(status, detail)
}

fn chosen(mode: &str, reviewer: Option<&str>, stage: Stage, signal: Option<&Signal>) -> Choice {
    choose(mode, reviewer, stage, signal, None).unwrap()
}

#[test]
fn test_a_lowering_alone_names_both_require_fields() {
    let read = signal(LOWERING_ONLY);
    assert_eq!(
        (read.status.as_str(), read.other, read.label_clause),
        ("warn", false, false)
    );
    assert_eq!(
        read.lowered,
        ["plan_approval.require", "technical_approval.require"]
    );
    assert!(STAGES.iter().all(|stage| read.holds(*stage)));
}

#[test]
fn test_an_unreferenced_runs_clause_leaves_the_signal() {
    let read = read_signal("warn", &format!("{LOWERING}; {UNREFERENCED}"));
    assert!(!read.other);
    assert_eq!(
        read.key(Stage::Plan),
        signal(LOWERING_ONLY).key(Stage::Plan)
    );
    assert!(read.holds(Stage::Plan));
}

#[test]
fn test_every_other_source_cancels_the_signal_for_both_stages() {
    for capture in [FILE_TIGHTENED, REVERTED_FILE, INVALID_FILE] {
        let read = signal(capture);
        assert_eq!(read.status, capture.0);
        assert!(read.other);
        assert!(STAGES.iter().all(|stage| !read.holds(*stage)));
    }
}

#[test]
fn test_an_unrecognised_clause_cancels_it() {
    let read = read_signal(
        "warn",
        &format!("{LOWERING}; a clause a later Workflow adds"),
    );
    assert!(read.other);
    assert!(!read.holds(Stage::Plan));
}

#[test]
fn test_signal_of_checks_finds_the_gate_policy_check() {
    let check = |id: &str, status: &str, detail: &str| Check {
        id: id.into(),
        status: status.into(),
        detail: detail.into(),
    };
    let checks = [
        check("state_valid", "pass", "ok"),
        check("gate_policy", "warn", LOWERING),
    ];
    assert!(signal_of_checks(&checks).unwrap().holds(Stage::Plan));
    assert_eq!(signal_of_checks(&checks[..1]), None);
}

#[test]
fn test_manual_is_the_gate_whatever_else_is_configured() {
    let read = signal(LOWERING_ONLY);
    for stage in STAGES {
        for reviewer in [None, Some("codex"), Some("claude")] {
            assert_eq!(
                chosen(MODE_MANUAL, reviewer, stage, Some(&read)).kind,
                Kind::Gate
            );
        }
    }
}

#[test]
fn test_auto_falls_back_to_a_same_provider_review_only_on_the_signal() {
    let read = signal(LOWERING_ONLY);
    for stage in STAGES {
        for reviewer in [None, Some("claude")] {
            let got = chosen(MODE_AUTO, reviewer, stage, Some(&read));
            assert_eq!(
                (got.kind, got.harness.as_deref(), got.lowered),
                (Kind::Review, Some("claude"), true)
            );
            for capture in CANCELLED {
                let read = signal(capture);
                assert_eq!(
                    chosen(MODE_AUTO, reviewer, stage, Some(&read)).kind,
                    Kind::Gate
                );
            }
            assert_eq!(chosen(MODE_AUTO, reviewer, stage, None).kind, Kind::Gate);
        }
    }
}

#[test]
fn test_cross_model_needs_a_distinct_harness() {
    let read = signal(LOWERING_ONLY);
    for stage in STAGES {
        let got = chosen(MODE_CROSS_MODEL, Some("codex"), stage, None);
        assert_eq!(
            (got.kind, got.harness.as_deref(), got.lowered),
            (Kind::Review, Some("codex"), false)
        );
        for (reviewer, words) in [
            (None, "reviewer.harness is unset"),
            (Some("claude"), "the workers' own provider"),
        ] {
            let got = chosen(MODE_CROSS_MODEL, reviewer, stage, Some(&read));
            assert_eq!(got.kind, Kind::Refused);
            assert!(got.reason.contains(words), "{}", got.reason);
            assert!(got.reason.contains("--review-mode manual"));
        }
    }
}

#[test]
fn test_single_provider_needs_the_signal() {
    let read = signal(LOWERING_ONLY);
    for stage in STAGES {
        for reviewer in [None, Some("codex"), Some("claude")] {
            let got = chosen(MODE_SINGLE_PROVIDER, reviewer, stage, Some(&read));
            assert_eq!(
                (got.kind, got.harness.as_deref(), got.lowered),
                (Kind::Review, Some("claude"), true)
            );
            for capture in CANCELLED {
                let read = signal(capture);
                let got = chosen(MODE_SINGLE_PROVIDER, reviewer, stage, Some(&read));
                assert_eq!(got.kind, Kind::Refused);
                assert!(got.reason.contains("single-provider"));
            }
            assert_eq!(
                chosen(MODE_SINGLE_PROVIDER, reviewer, stage, None).kind,
                Kind::Refused
            );
        }
    }
}

#[test]
fn test_the_signal_is_read_only_where_it_can_matter() {
    let needs = |mode, reviewer| needs_signal(mode, reviewer, None).unwrap();
    assert!(!needs(MODE_AUTO, Some("codex")));
    assert!(!needs(MODE_MANUAL, None));
    assert!(!needs(MODE_CROSS_MODEL, None));
    assert!(needs(MODE_AUTO, None));
    assert!(needs(MODE_AUTO, Some("claude")));
    assert!(needs(MODE_SINGLE_PROVIDER, Some("codex")));
}

#[test]
fn test_the_built_in_routing_is_anthropic() {
    let anthropic = BTreeSet::from(["anthropic"]);
    assert_eq!(
        worker_families(&routing::no_overrides()).unwrap(),
        anthropic
    );
    assert_eq!(harness::worker_adapter().family, "anthropic");
    assert_eq!(distinct_harness(Some("claude"), None).unwrap(), None);
    assert_eq!(
        distinct_harness(Some("codex"), None).unwrap(),
        Some("codex")
    );
    // No worker family at all is not the built-in routing: every harness is distinct from it.
    let empty = BTreeSet::new();
    assert_eq!(
        distinct_harness(Some("claude"), Some(&empty)).unwrap(),
        Some("claude")
    );
}

#[test]
fn test_a_codex_local_review_role_with_a_codex_external_reviewer_is_the_mixed_lane() {
    let read = signal(LOWERING_ONLY);
    for (role, stage) in [
        (routing::REVIEW_PLAN, Stage::Plan),
        (routing::REVIEW_IMPLEMENTATION, Stage::Implementation),
    ] {
        let mut options = RoutingOptions::default();
        let one = |value: &str| vec![(role.to_owned(), value.to_owned())];
        options.overrides.cli_role_harnesses = one("codex");
        options.overrides.cli_role_models = one("gpt-6.1-sol");
        options.overrides.cli_role_efforts = one("high");
        let workers = worker_families(&options).unwrap();
        assert_eq!(workers, BTreeSet::from(["anthropic", "openai"]));
        for mode in [MODE_AUTO, MODE_CROSS_MODEL, MODE_SINGLE_PROVIDER] {
            let got = choose(mode, Some("codex"), stage, Some(&read), Some(&workers)).unwrap();
            assert_eq!(got.kind, Kind::Refused);
            assert!(got
                .reason
                .contains("more than one family (anthropic, openai)"));
            assert!(!needs_signal(mode, None, Some(&workers)).unwrap());
        }
        let reason = mixed_lane_reason(&options, Some("codex"), stage).unwrap();
        let pair = format!("local review role {role} runs on codex (openai)");
        assert!(reason.contains(&pair), "{reason}");
        assert!(reason.contains("reviewer.harness is codex (openai)"));
        let got = choose(MODE_MANUAL, Some("codex"), stage, None, Some(&workers)).unwrap();
        assert_eq!(got.kind, Kind::Gate);
    }
}
