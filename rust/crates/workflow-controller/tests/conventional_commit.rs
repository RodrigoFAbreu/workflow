//! Port tests for `controller/conventional_commit.py`: Conventional Commit titles.

use std::collections::BTreeMap;
use workflow_controller::{conventional_commit as cc, value::Value};
fn table() -> BTreeMap<String, String> {
    [
        ("feat", "minor"),
        ("fix", "patch"),
        ("perf", "patch"),
        ("refactor", "patch"),
        ("revert", "patch"),
        ("build", "patch"),
        ("style", "patch"),
        ("docs", "none"),
        ("chore", "none"),
        ("ci", "none"),
        ("test", "none"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect()
}

fn problem(e: &workflow_controller::errors::ControllerError, p: &str) {
    assert!(e
        .evidence
        .iter()
        .any(|(k, v)| k == "problem" && matches!(v,Value::Str(s) if s==p)));
}

// GrammarTest.test_accepted
#[test]
fn accepted() {
    for (s, t, scope, breaking, description) in [
        ("feat: add a thing", "feat", None, false, "add a thing"),
        ("fix(client): x", "fix", Some("client"), false, "x"),
        ("feat(a.b_c/d-9)!: x", "feat", Some("a.b_c/d-9"), true, "x"),
        ("feat!: drop it", "feat", None, true, "drop it"),
        (
            "feat(client): add x (#94)",
            "feat",
            Some("client"),
            false,
            "add x (#94)",
        ),
        ("feat: x (#12)", "feat", None, false, "x (#12)"),
        ("feature: x", "feature", None, false, "x"),
        ("feat: x\n", "feat", None, false, "x"),
        ("feat: x ", "feat", None, false, "x "),
    ] {
        let a = cc::parse(s).expect(s);
        assert_eq!(
            (
                a.r#type.as_str(),
                a.scope.as_deref(),
                a.breaking,
                a.description.as_str()
            ),
            (t, scope, breaking, description)
        );
    }
}

// GrammarTest.test_rejected
#[test]
fn rejected() {
    for s in [
        "Feat: x",
        "FEAT: x",
        "feat:add",
        "feat: ",
        "feat:",
        "feat add",
        "feat:  x",
        "Revert \"feat: x\"",
        "feat(): x",
        "feat():",
        "feat!(scope): x",
        "feat(Scope): x",
        "feat(a b): x",
        " feat: x",
        "\tfeat: x",
        "feat : x",
        "feat: x\n\n",
        "feat: x\nbody",
        "feat1: x",
        "",
        "feat!!: x",
    ] {
        let e = cc::parse(s).expect_err(s);
        problem(&e, "grammar");
        assert!(e.message.contains("type(scope)!: description"));
    }
}

// BumpTest.test_every_row_of_the_table
#[test]
fn every_row() {
    let t = table();
    for (k, v) in &t {
        for s in [format!("{k}: x"), format!("{k}(scope): x (#3)")] {
            assert_eq!(cc::bump(&s, &t).expect(&s), v);
        }
    }
}

// BumpTest.test_breaking_on_a_releasing_type_is_major
#[test]
fn breaking_major() {
    let t = table();
    for (k, v) in &t {
        if v != "none" {
            for s in [format!("{k}!: x"), format!("{k}(s)!: x")] {
                assert_eq!(cc::bump(&s, &t).expect(&s), "major");
            }
        }
    }
}

// BumpTest.test_breaking_on_a_none_type_refuses
#[test]
fn breaking_none() {
    for k in ["docs", "chore", "ci", "test"] {
        let e = cc::bump(&format!("{k}!: x"), &table()).expect_err(k);
        problem(&e, "breaking_none");
        assert!(e
            .message
            .contains("a breaking change must release: use `feat!` or `fix!`"));
    }
}

// BumpTest.test_an_unknown_type_refuses_naming_the_allowed_types
#[test]
fn unknown_type() {
    for s in ["feature: x", "wip: x", "release(x)!: y"] {
        let e = cc::bump(s, &table()).expect_err(s);
        problem(&e, "unknown_type");
        assert!(e.message.contains("['build', 'chore', 'ci', 'docs', 'feat', 'fix', 'perf', 'refactor', 'revert', 'style', 'test']"));
    }
}

// BumpTest.test_the_table_is_the_callers
#[test]
fn table_is_the_callers() {
    let t = BTreeMap::from([("style".into(), "none".into())]);
    assert_eq!(cc::bump("style: x", &t).expect("style"), "none");
    assert!(cc::bump("feat: x", &t).is_err());
}

// BumpTest.test_a_grammar_failure_refuses_before_the_table
#[test]
fn grammar_before_table() {
    problem(
        &cc::bump("Feat: x", &table()).expect_err("grammar"),
        "grammar",
    );
}

#[test]
fn python_whitespace_and_repr() {
    for c in ['\u{1c}', '\u{85}', '\u{a0}', '\u{2003}'] {
        assert!(cc::parse(&format!("fix: {c}x")).is_err());
    }
    assert!(cc::parse("fix: x\r").is_ok());
    assert!(cc::parse("fix: x\n\n").is_err());
    assert!(cc::parse("bad\nline")
        .expect_err("invalid")
        .message
        .starts_with("'bad\\nline'"));
}
