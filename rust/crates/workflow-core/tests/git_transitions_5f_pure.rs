//! Slice 5f: the parts of the port that need no repository. `plan_approval_gate_reachable` over
//! the predicate's own matrix (the answers and the `TypeError` of an unhashable governing version
//! are the Python's, `rust/parity/cases/git5f-plan-reachable-*`), the dict a resolved member set
//! is reported as (`PlanApprovalCommitPlan._asdict()`, in field order), and the plan-staging mode
//! check, which refuses before anything touches git.

use serde_json::{json, Value};
use workflow_core::fingerprint_git::PlanApprovalCommitPlan;
use workflow_core::git::SystemGit;
use workflow_core::git_transitions_5f::{plan_value, stage_plan_approval_members};
use workflow_core::git_transitions_5f_policy::plan_approval_gate_reachable;

fn stages(local: Value, manual: Value) -> Value {
    json!({"review_content_id": "rc", "LOCAL_MODEL_PLAN_REVIEW": local,
           "MANUAL_EXTERNAL_PLAN_REVIEW": manual})
}

#[test]
fn the_plan_predicate_follows_the_python() {
    let ok = stages(json!({"verdict": "APPROVE"}), json!({"verdict": "APPROVE"}));
    let rc = json!("rc");
    let reach = |status: Value, gv: Value, st: &Value, cur: &Value| {
        plan_approval_gate_reachable(&status, &gv, st, cur)
    };
    assert!(reach(json!("APPROVE"), json!("2.2"), &ok, &rc).unwrap());
    assert!(reach(json!("REVISE"), json!("1"), &Value::Null, &rc).unwrap());
    assert!(!reach(json!("BLOCK"), json!("2.2"), &ok, &rc).unwrap());
    assert!(!reach(json!("APPROVE"), json!("2.1"), &Value::Null, &rc).unwrap());
    assert!(!reach(json!("APPROVE"), json!("2.2"), &ok, &json!("other")).unwrap());
    let manual_revise = stages(json!({"verdict": "APPROVE"}), json!({"verdict": "REVISE"}));
    assert!(!reach(json!("APPROVE"), json!("2.2"), &manual_revise, &rc).unwrap());
    let local_null = stages(Value::Null, json!({"verdict": "APPROVE"}));
    assert!(!reach(json!("APPROVE"), json!("2.2"), &local_null, &rc).unwrap());
    // A blocked status answers before the version is hashed; an approving one hashes it.
    assert!(!reach(json!("BLOCK"), json!(["2.2"]), &ok, &rc).unwrap());
    let e = reach(json!("APPROVE"), json!(["2.2"]), &ok, &rc).unwrap_err();
    assert_eq!(e.class_name(), "TypeError");
    assert_eq!(
        e.message(),
        "cannot use 'list' as a set element (unhashable type: 'list')"
    );
}

#[test]
fn a_plan_is_reported_in_field_order() {
    let plan = PlanApprovalCommitPlan {
        paths: vec![json!("a"), json!("b")],
        artifacts_declaration_path: Some("d".into()),
        artifacts_declaration_sha256: None,
        protected_paths: vec![json!("a")],
        removal_paths: vec!["b".into()],
    };
    let v = plan_value(&plan);
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "paths",
            "artifacts_declaration_path",
            "artifacts_declaration_sha256",
            "protected_paths",
            "removal_paths"
        ]
    );
    assert_eq!(v["artifacts_declaration_sha256"], Value::Null);
    assert_eq!(v["removal_paths"], json!(["b"]));
}

#[test]
fn an_unknown_staging_mode_refuses_before_git() {
    let git = SystemGit::default();
    let journal = json!({});
    for mode in ["other", "", "FIRST_COMMIT"] {
        let e = stage_plan_approval_members(
            &git,
            std::path::Path::new("/nonexistent"),
            &journal,
            mode,
            None,
        )
        .unwrap_err();
        assert_eq!(e.class_name(), "ValueError");
        assert_eq!(
            e.message(),
            format!("unknown plan-approval staging mode '{mode}'")
        );
    }
}
