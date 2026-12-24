//! Port tests for `controller/harness.py`: the harness table.

use workflow_controller::{errors::ErrorKind, harness as h, value::Value};
// DeclaredFactsTest.test_claude_code
#[test]
fn claude_code() {
    let a = &h::CLAUDE_CODE;
    assert_eq!(
        (
            a.name,
            a.reviewer_name,
            a.family,
            a.roles,
            a.can_restrict_agents,
            a.can_restrict_tools,
            a.usage,
            a.pinned_version,
            a.fails_closed_on_unknown_version,
            a.build_verification
        ),
        (
            "claude-code",
            Some("claude"),
            "anthropic",
            &[
                "worker",
                "implementer",
                "local-reviewer",
                "local-applier",
                "reviewer",
                "functional-tester"
            ][..],
            true,
            true,
            "reported",
            "2.1.296 (Claude Code)",
            true,
            Some("verify-claude")
        )
    );
}

// DeclaredFactsTest.test_codex
#[test]
fn codex() {
    let a = &h::CODEX;
    assert_eq!(
        (
            a.name,
            a.reviewer_name,
            a.family,
            a.roles,
            a.usage,
            a.pinned_version,
            a.fails_closed_on_unknown_version,
            a.build_verification
        ),
        (
            "codex",
            Some("codex"),
            "openai",
            &[
                "implementer",
                "local-reviewer",
                "local-applier",
                "reviewer",
                "functional-tester"
            ][..],
            "derived",
            "codex-cli 0.163.0",
            true,
            Some("verify-codex")
        )
    );
}

// DeclaredFactsTest.test_registry_is_closed
#[test]
fn registry_is_closed() {
    assert_eq!(
        h::ADAPTERS.iter().map(|a| a.name).collect::<Vec<_>>(),
        ["claude-code", "codex"]
    );
}

// DeclaredModelsAndEffortsTest.test_every_adapter_declares_models_and_efforts
#[test]
fn models_and_efforts() {
    for a in h::ADAPTERS {
        assert!(!a.models.is_empty());
        assert!(!a.efforts.is_empty());
    }
}

// LookupTest.test_two_names_one_adapter
#[test]
fn two_names_one_adapter() {
    assert!(std::ptr::eq(
        h::get("claude-code").expect("name"),
        h::get("claude").expect("alias")
    ));
}

// LookupTest.test_missing_role_is_typed
#[test]
fn missing_role_is_typed() {
    let e = h::for_role("codex", "worker").expect_err("role");
    assert_eq!(e.kind, ErrorKind::HarnessRoleError);
    assert!(e.kind.is_a(ErrorKind::ControllerError));
    assert!(e.message.contains("codex"));
    let text = |text: &str| Value::Str(text.to_owned());
    let roles = [
        "implementer",
        "local-reviewer",
        "local-applier",
        "reviewer",
        "functional-tester",
    ];
    let expected = [
        ("harness".to_owned(), text("codex")),
        ("role".to_owned(), text("worker")),
        (
            "declared_roles".to_owned(),
            Value::List(roles.map(text).into()),
        ),
    ];
    assert_eq!(e.evidence, expected);
}

// LookupTest.test_declared_role_passes
#[test]
fn declared_role_passes() {
    assert!(std::ptr::eq(
        h::for_role("claude-code", "worker").expect("role"),
        &h::CLAUDE_CODE
    ));
}

// LookupTest.test_unknown_name
#[test]
fn unknown_name() {
    let e = h::get("gemini").expect_err("name");
    assert_eq!(e.kind, ErrorKind::UnknownHarnessError);
    assert!(
        matches!(&e.evidence[1].1,Value::List(v) if matches!(&v[..], [Value::Str(a),Value::Str(b)] if a == "claude-code" && b == "codex"))
    );
}

#[test]
fn derived_registry_values() {
    let workers: Vec<_> = h::ADAPTERS
        .iter()
        .filter(|a| a.roles.contains(&h::WORKER))
        .collect();
    assert_eq!(workers.len(), 1);
    assert!(std::ptr::eq(*workers[0], h::worker_adapter()));
    let families: Vec<_> = h::ADAPTERS
        .iter()
        .filter_map(|a| a.reviewer_name.map(|name| (name, a.family)))
        .collect();
    assert_eq!(families, h::REVIEWER_FAMILY);
}
