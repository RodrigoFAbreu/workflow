//! Pinned probe commands and refresh with a supplied runner.

mod program;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use workflow_controller::harness;
use workflow_controller::review::{self, Bounds, ReviewError, RunResult};
use workflow_controller::runtime::Raised;
use workflow_controller::usage_probe::{
    self as probe, ProbeCommand, Refresh, CLAUDE_EFFORT, CLAUDE_MODEL, CODEX_EFFORT, CODEX_MODEL,
    PROMPT, TIMEOUT,
};
use workflow_controller::value::Value;
use workflow_core::temp::{SystemTempRoot, TempRoot};
use workflow_platform::process::{Accepts, Interrupts};

#[test]
fn named_models_and_lowest_efforts() {
    assert!(harness::CLAUDE_CODE.models.contains(&CLAUDE_MODEL));
    assert!(harness::CODEX.models.contains(&CODEX_MODEL));
    assert_eq!(CLAUDE_EFFORT, harness::CLAUDE_CODE.efforts[0]);
    assert_eq!(CODEX_EFFORT, harness::CODEX.efforts[0]);
    assert_eq!(CODEX_EFFORT, "high");
}

fn flags(command: &[OsString]) -> BTreeSet<&str> {
    command
        .iter()
        .filter_map(|arg| arg.to_str())
        .filter(|arg| arg.starts_with("--") || *arg == "-p")
        .collect()
}

#[test]
fn claude_probe_flags_and_values() {
    let binary = Path::new("claude");
    let probe = probe::claude_argv(binary, CLAUDE_EFFORT);
    let review = review::claude_argv(binary, "claude-opus-5-5", "high").unwrap();
    assert_eq!(
        flags(&probe)
            .difference(&flags(&review))
            .copied()
            .collect::<Vec<_>>(),
        ["--max-turns"]
    );
    assert_eq!(
        flags(&review)
            .difference(&flags(&probe))
            .copied()
            .collect::<Vec<_>>(),
        ["--permission-mode", "--permission-prompts"]
    );
    for (flag, value) in [("--tools", ""), ("--max-turns", "1"), ("--model", "haiku")] {
        let index = probe.iter().position(|arg| arg == flag).unwrap();
        assert_eq!(probe[index + 1], value);
    }
}

#[test]
fn codex_compose_uses_the_exec_overrides() {
    let binary = Path::new("codex");
    let tree = Path::new("/tree");
    let compose = probe::codex_compose_argv(binary, CODEX_EFFORT);
    let exec = probe::codex_exec_argv(binary, tree, CODEX_EFFORT, PROMPT);
    for word in [
        "-s",
        "--skip-git-repo-check",
        "--ignore-rules",
        "--color",
        "-C",
        PROMPT,
    ] {
        assert!(!compose.iter().any(|arg| arg == word));
    }
    let sandbox = exec.iter().position(|arg| arg == "-s").unwrap();
    assert_eq!(compose[2..compose.len() - 2], exec[2..sandbox]);
    assert_eq!(compose[compose.len() - 2..], ["--listen", "stdio://"]);
    assert!(!exec.iter().any(|arg| arg == "--ephemeral"));
    assert!(exec.iter().any(|arg| arg == "--skip-git-repo-check"));
}

fn refused(result: review::Result<()>, message: &str, entry: &str) {
    let Err(ReviewError::Raised(Raised::Refusal(error))) = result else {
        panic!("expected an argv refusal, got {result:?}");
    };
    assert_eq!(error.message, message);
    assert_eq!(
        error.evidence,
        [
            ("check".to_owned(), Value::Str("argv".into())),
            ("entry".to_owned(), Value::Str(entry.into())),
        ]
    );
}

#[test]
fn argv_check_reports_the_first_difference() {
    refused(
        probe::check_probe_argv(ProbeCommand::Claude, &[], None, None),
        "the claude probe command line differs from the pinned one at element 0: None, expected 'claude'",
        "claude",
    );
    let mut claude = probe::claude_argv(Path::new("claude"), CLAUDE_EFFORT);
    claude.push("--extra//value".into());
    refused(
        probe::check_probe_argv(ProbeCommand::Claude, &claude, None, None),
        "the claude probe command line carries the extra element '--extra//value'",
        "--extra//value",
    );
    claude[7] = "user".into();
    claude[8] = "--later-change".into();
    refused(
        probe::check_probe_argv(ProbeCommand::Claude, &claude, None, Some("")),
        "the claude probe command line differs from the pinned one at element 7: 'user', expected ''",
        "",
    );
    let codex = Path::new("codex");
    let tree = Path::new("/tree");
    let mut exec = probe::codex_exec_argv(codex, tree, CODEX_EFFORT, PROMPT);
    exec.truncate(exec.len() - 2);
    refused(
        probe::check_probe_argv(ProbeCommand::Exec, &exec, Some(tree), None),
        &format!("the exec probe command line differs from the pinned one at element {}: None, expected '/tree'", exec.len()),
        "/tree",
    );
    let compose = probe::codex_compose_argv(codex, "xhigh");
    probe::check_probe_argv(ProbeCommand::Compose, &compose, None, Some("xhigh")).unwrap();
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn supplied_runner_sees_fresh_private_layouts_and_the_default_deadline() {
    let place = Scratch(SystemTempRoot.make_dir("usage-probe-").unwrap());
    let operator = place.0.join("operator");
    fs::create_dir(&operator).unwrap();
    fs::write(
        operator.join(".credentials.json"),
        r#"{"token":"operator"}"#,
    )
    .unwrap();
    let binary = place.0.join("fake-claude");
    program::write_program(&binary, "#!/bin/sh\nexit 97\n");
    let root = place.0.join("runtime");
    let system = place.0.join("system");
    let mut options = Refresh::new(&root, &operator, &operator);
    options.claude.binary = binary.to_str().unwrap();
    options.claude.system_dir = &system;
    let mut layouts = Vec::new();
    let mut run = |command: &[OsString], bounds: &Bounds<'_>, holds: Option<Accepts<'_>>| {
        assert_eq!(command[0], binary.as_os_str());
        assert_eq!(bounds.timeout, TIMEOUT);
        assert_eq!(bounds.stdin_text, Some(PROMPT));
        assert!(holds.is_none());
        let job = bounds.cwd.parent().unwrap();
        assert_eq!(job.parent().unwrap(), root.join(probe::AREA));
        let name = job.file_name().unwrap().to_str().unwrap();
        let suffix = name.strip_prefix("claude-").unwrap();
        assert_eq!(suffix.len(), 12);
        assert!(suffix.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(job.join("claude-home/.credentials.json").is_file());
        layouts.push(job.to_owned());
        Ok(RunResult {
            exit_code: Some(0),
            timed_out: false,
            stdout: vec![],
            stderr: vec![],
            pid: 1,
            pgid: 1,
        })
    };
    let results = probe::refresh_with(
        &["claude", "claude"],
        &options,
        &Interrupts::never(),
        &mut run,
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].outcome, "no_reading");
    assert_eq!(results[0].credentials, Some("unchanged"));
    assert_eq!(layouts.len(), 2);
    assert_ne!(layouts[0], layouts[1]);
    assert!(layouts.iter().all(|layout| !layout.exists()));
    assert!(!root.join("usage.json").exists());

    let rotated = r#"{"token":"rotated"}"#;
    let mut abort = |_: &[OsString], bounds: &Bounds<'_>, _: Option<Accepts<'_>>| {
        let job = bounds.cwd.parent().unwrap();
        fs::write(job.join("claude-home/.credentials.json"), rotated).unwrap();
        panic!("runner aborted");
    };
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        probe::refresh_with(&["claude"], &options, &Interrupts::never(), &mut abort)
    }));
    assert!(unwind.is_err());
    assert_eq!(
        fs::read_to_string(operator.join(".credentials.json")).unwrap(),
        rotated
    );
    assert!(fs::read_dir(root.join(probe::AREA))
        .unwrap()
        .next()
        .is_none());
    assert!(!root.join("usage.json").exists());
}
