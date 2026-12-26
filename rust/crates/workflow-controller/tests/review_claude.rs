//! The layout of a review job and the tools of its session. The rest of the Claude reviewer is
//! compared with Python in the `c17b-*` cases.

#![deny(unsafe_code)]

use std::path::Path;

use workflow_controller::errors::ErrorKind;
use workflow_controller::functional_review::TESTER_TOOLS;
use workflow_controller::harness::{self, FUNCTIONAL_TESTER};
use workflow_controller::review::{check_claude_init, JobLayout, CLAUDE_TOOLS};
use workflow_controller::value::loads;

#[test]
fn the_functional_layout_is_the_sandbox_folder_and_the_review_layout_is_unchanged() {
    let review = JobLayout::new(Path::new("/rt"), "j");
    let functional = JobLayout {
        area: "functional",
        ..review.clone()
    };
    assert_eq!(functional.base(), Path::new("/rt/functional/j"));
    assert_eq!(
        functional.claude_home(),
        Path::new("/rt/functional/j/claude-home")
    );
    assert_eq!(functional.rel(&["x"]), Path::new("functional/j/x"));
    assert_eq!(review.base(), Path::new("/rt/reviews/j"));
    assert_eq!(review.rel(&["x"]), Path::new("reviews/j/x"));
}

#[test]
fn the_role_is_declared_for_claude_code_and_codex_only() {
    let with_role = harness::ADAPTERS
        .iter()
        .filter(|a| a.roles.contains(&FUNCTIONAL_TESTER));
    let names: Vec<&str> = with_role.map(|adapter| adapter.name).collect();
    assert_eq!(names, ["claude-code", "codex"]);
    for name in names {
        assert_eq!(
            harness::for_role(name, FUNCTIONAL_TESTER).unwrap().name,
            name
        );
    }
    let refused = harness::for_role("codex", "worker").unwrap_err();
    assert_eq!(refused.kind, ErrorKind::HarnessRoleError);
}

#[test]
fn the_init_check_takes_the_testers_tool_set() {
    let init = r#"{"tools": ["Bash"], "mcp_servers": [], "permissionMode": "dontAsk", "skills": [],
        "slash_commands": [], "model": "claude-opus-5-5", "memory_paths": null}"#;
    let init = loads(init).unwrap();
    check_claude_init(&init, "claude-opus-5-5", &TESTER_TOOLS).unwrap();
    assert!(check_claude_init(&init, "claude-opus-5-5", &CLAUDE_TOOLS).is_err());
}
