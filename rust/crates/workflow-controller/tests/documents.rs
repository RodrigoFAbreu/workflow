//! What the documents of the Controller v1.35.1 state about the program: its harnesses, its exit
//! codes, its first line of `--version`, and the notes that go from a pull request into a release.
//!
//! The command lines that they state are the parity cases `c24d-command-lines-*`.

use std::process::Command;

use workflow_controller::buildinfo::{tag_for_version, version_for_tag};
use workflow_controller::cli;
use workflow_controller::harness::{self, HarnessAdapter};
use workflow_controller::milestone_branch::{squash_body, Body};
use workflow_controller::release_notes::{block_problem, render_block, resolve, trim};
use workflow_controller::routing;

const RELEASE: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");

/// The two tables of docs/guide/harnesses.md, which Python's `tools/harness_table.py` renders from
/// the program and `tests/test_docs.py` compares with it.
const HARNESSES: &str = "\
| `claude-code` | `claude` | anthropic | `worker`, `implementer`, `local-reviewer`, `local-applier`, `reviewer`, `functional-tester` | yes | yes | reported exactly by the harness | 2.1.296 (Claude Code) | `verify-claude` | yes | `claude-opus-5-5`, `claude-sonnet-5-5`, `claude-haiku-5-5`, `claude-fable-5-1`, `opus`, `sonnet`, `haiku` | `low`, `medium`, `high`, `xhigh`, `max` |
| `codex` | `codex` | openai | `implementer`, `local-reviewer`, `local-applier`, `reviewer`, `functional-tester` | yes | yes | computed from the harness's output | codex-cli 0.163.0 | `verify-codex` | yes | `gpt-6.1-sol` | `high`, `xhigh` |
";
const ROLES: &str = "\
| `milestone-implement` | `implementer` | yes | yes |
| `milestone-implement-self-review` | `implementer` | yes | yes |
| `apply-plan-review` | `local-applier` | yes | yes |
| `apply-implementation-review` | `local-applier` | yes | yes |
| `review-plan` | `local-reviewer` | yes | yes |
| `review-implementation` | `local-reviewer` | yes | yes |
| `milestone-plan` | `worker` | yes | no |
| `record-manual-plan-review` | `worker` | yes | no |
| `record-manual-implementation-review` | `worker` | yes | no |
| `prepare-functional-review` | `worker` | yes | no |
| `apply-functional-review` | `worker` | yes | no |
| `apply-pr-review` | `worker` | yes | no |
| `satisfy-gate` | `worker` | yes | no |
| `satisfy-gate-acceptance` | `worker` | yes | no |
| `functional-tester` | `functional-tester` | yes | yes |
";

fn yes_no(value: bool) -> String {
    if value { "yes" } else { "no" }.to_owned()
}

fn code(text: &str) -> String {
    format!("`{text}`")
}

fn codes(texts: &[&str]) -> String {
    let all: Vec<String> = texts.iter().map(|text| code(text)).collect();
    all.join(", ")
}

fn table(rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    rows.into_iter().map(line).collect()
}

#[test]
fn the_page_of_the_harnesses_is_true() {
    let usage = |adapter: &HarnessAdapter| match adapter.usage {
        harness::USAGE_REPORTED => "reported exactly by the harness",
        harness::USAGE_DERIVED => "computed from the harness's output",
        other => panic!("{other}"),
    };
    let rows = harness::ADAPTERS.iter().map(|a| {
        vec![
            code(a.name),
            code(a.reviewer_name.unwrap()),
            a.family.to_owned(),
            codes(a.roles),
            yes_no(a.can_restrict_agents),
            yes_no(a.can_restrict_tools),
            usage(a).to_owned(),
            a.pinned_version.to_owned(),
            code(a.build_verification.unwrap()),
            yes_no(a.fails_closed_on_unknown_version),
            codes(a.models),
            codes(a.efforts),
        ]
    });
    assert_eq!(table(rows), HARNESSES);

    let rows = routing::ROLE_ROUTES.iter().map(|(role, _)| {
        let accepted =
            |a: &&HarnessAdapter| yes_no(routing::check_role_harness(role, a.name).is_ok());
        let mut cells = vec![code(role), code(routing::adapter_role(role).unwrap())];
        cells.extend(harness::ADAPTERS.iter().map(accepted));
        cells
    });
    assert_eq!(table(rows), ROLES);
}

/// The codes of the ADR's table "Exit codes", without 1 and 2: 1 is `usage --release` of an unknown
/// token (c23c-release-unknown), 2 a usage error (c24d-command-lines-wrong).
#[test]
fn the_exit_codes_are_those_of_the_documents() {
    let found = [
        cli::EXIT_OK,
        cli::EXIT_GATE,
        cli::EXIT_DECLINED,
        cli::EXIT_MAX_STEPS,
        cli::EXIT_USAGE_PAUSED,
        cli::EXIT_FAIL_CLOSED,
        cli::EXIT_WORKER_FAILED,
        cli::EXIT_INCOMPLETE,
        cli::EXIT_INTERRUPTED,
        cli::EXIT_WORKER_ACTIVE,
        cli::EXIT_HANDOFF_PENDING,
    ];
    assert_eq!(found, [0, 10, 15, 16, 17, 20, 30, 35, 40, 45, 50]);
    assert_eq!(cli::SIGINT_EXIT_STATUS, 130);
}

/// `--version` ends the parser, whatever stands after it.
#[test]
fn the_version_is_told_before_a_wrong_option() {
    for args in [&["--version"][..], &["--version", "--bogus"]] {
        let done = Command::new(RELEASE).args(args).output().unwrap();
        assert_eq!(done.status.code(), Some(0));
        let text = String::from_utf8(done.stdout).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(lines[0], "workflow-controller 1.35.1");
        assert!(lines[1].starts_with("runtime: "), "{text}");
        assert_eq!(done.stderr, b"");
    }
}

/// `test_buildinfo.py::VersionSourceTest.test_tag_round_trip`
#[test]
fn a_tag_and_a_version_name_each_other() {
    assert_eq!(tag_for_version("1.2.3").unwrap(), "v1.2.3");
    assert_eq!(version_for_tag("v1.2.3").unwrap(), "1.2.3");
    for bad in ["1.2", "01.2.3", "1.2.3-rc.1", "1.2.3rc1", "1.2.3\n"] {
        assert!(tag_for_version(bad).is_err(), "{bad:?}");
    }
    for bad in ["1.2.3", "v1.2", "V1.2.3", "v1.2.3-rc.1", "v1.2.3\n"] {
        assert!(version_for_tag(bad).is_err(), "{bad:?}");
    }
}

/// `test_release_txn.py::ReleaseNotesTransactionTest` publishes from the message of a squash commit,
/// whose body GitHub takes from the pull request. tests/release_txn.rs has a body of its own for it;
/// this is the body that the program writes.
#[test]
fn the_notes_of_a_pull_request_are_those_of_the_release() {
    let notes =
        "The settings file arrives.\n\n- `settings show` prints it.\n- It records each job.";
    let block = render_block("demo", notes);
    let accepted = "a".repeat(40);
    for (auto_merge, accepted) in [
        (false, Some((accepted.as_str(), "milestone/demo"))),
        (true, None),
    ] {
        let body = |notes_block| {
            let more = Body {
                accepted,
                notes_block,
                auto_merge,
            };
            let body = squash_body("demo", Some("docs/plans/demo.md"), &more);
            format!("feat: demo (#7)\n\n{body}\n---------\n\nCo-authored-by: Someone <s@example.invalid>\n")
        };
        let message = body(Some(&block));
        let found = resolve(&[("c1", message.as_bytes())]).unwrap();
        assert_eq!(found.text, notes);
        assert!(resolve(&[("c1", body(None).as_bytes())]).is_err());
    }
}

/// What `tools/release.py notes-block` asks the program before it prints a block or refuses.
#[test]
fn bad_notes_make_no_block() {
    for empty in ["", "\n\n", "\n  \n\n"] {
        assert_eq!(trim(empty), "");
    }
    let problem = |id: &str, notes: &str| block_problem(id, notes, None).unwrap();
    let text = |id: &str, notes: &str| problem(id, notes).unwrap().describe();
    let long = "x".repeat(73);
    assert!(text("demo", &long).contains("bytes of UTF-8"));
    assert!(text("demo", "Intro.\n\nNote: this changes.\n\nOutro.").contains("trailer"));
    assert!(text("Bad/Id", "Fine.").contains("work-item id"));
    assert!(problem("demo", &trim("\n\nFine.\n\n")).is_none());
}
