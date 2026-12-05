//! Step 5c: the git calls each ported function makes (argv, order, environment), the shapes the
//! parity cases cannot reach with a real repository, and the registered `DIV-HASH-SEED-ORDER`
//! sites. Each expectation was read from the Python line named next to it.

use std::path::Path;

use serde_json::{json, Value};
use workflow_core::git::{FakeGit, GitCommand, GitOutput, RunFailure, SystemGit};
use workflow_core::git_transitions_5c as h;
use workflow_core::git_transitions_5c_claims as c;
use workflow_core::temp::FixedRootTemp;

type Answer = Result<GitOutput, RunFailure>;

fn ok(s: &str) -> Answer {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

const ROOT: &str = "/repo";

fn scratch(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("wf5c-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn real_git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.org",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// A two-commit repository whose state file holds `before` then `after`; the second commit's
/// message is `message`.
fn state_repo(name: &str, before: &str, after: &str, message: &str) -> std::path::PathBuf {
    let dir = scratch(name);
    real_git(&dir, &["init", "-q", "-b", "main"]);
    // A repository-local identity, so a commit made through the ported code (SystemGit) also
    // works on a runner with no global git identity.
    real_git(&dir, &["config", "user.name", "t"]);
    real_git(&dir, &["config", "user.email", "t@example.org"]);
    real_git(&dir, &["config", "commit.gpgsign", "false"]);
    let state = dir.join("docs/ai-workflow/WORKFLOW_STATE.json");
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, before).unwrap();
    real_git(&dir, &["add", "."]);
    real_git(&dir, &["commit", "-q", "-m", "c0"]);
    std::fs::write(&state, after).unwrap();
    real_git(&dir, &["commit", "-q", "-a", "-m", message]);
    dir
}

const MIXED_BEFORE: &str = r#"{"work_items": {"w1": []}}"#;
const MIXED_AFTER: &str = r#"{"work_items": {"w1": ["phase", 1]}}"#;
const MIXED_TEXT: &str = "'<' not supported between instances of 'int' and 'str'";

#[test]
fn bundle_record_validation_reads_the_item_as_a_dict_before_it_sorts_a_field_diff() {
    // workflow_state.py:15725: `committed_work_item.get("phase")` comes before the first
    // `sorted(field_diff)`, so a list work item is an `AttributeError`, never the hash-seed
    // dependent `TypeError` (this site is not part of `DIV-HASH-SEED-ORDER`).
    let dir = state_repo(
        "bg-mixed",
        MIXED_BEFORE,
        MIXED_AFTER,
        "r\n\nWorkflow-Bundle-Generation-Record: w1/1\nWorkflow-Work-Item: w1\n",
    );
    let e = h::validate_bundle_generation_record_commit(&SystemGit::default(), &dir, "HEAD", "w1")
        .unwrap_err();
    assert_eq!(e.class_name(), "AttributeError");
    assert_eq!(e.message(), "'list' object has no attribute 'get'");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn legacy_and_resume_field_diffs_with_mixed_key_types_are_ordered_by_document_position() {
    // DIV-HASH-SEED-ORDER (workflow_state.py:19082, 19225): the same `sorted(field_diff)`.
    let dir = state_repo(
        "legacy-mixed",
        MIXED_BEFORE,
        MIXED_AFTER,
        "r\n\nWorkflow-Legacy-Retirement: w1\nWorkflow-Work-Item: w1\n",
    );
    let e = h::validate_legacy_retirement_commit(&SystemGit::default(), &dir, "HEAD", "w1")
        .unwrap_err();
    assert_eq!(
        (e.class_name(), e.message().as_str()),
        ("TypeError", MIXED_TEXT)
    );
    std::fs::remove_dir_all(&dir).unwrap();
    let dir = state_repo(
        "resume-mixed",
        MIXED_BEFORE,
        MIXED_AFTER,
        "r\n\nWorkflow-Work-Item: w1\n",
    );
    let e = h::validate_resume_implementation_commit(&SystemGit::default(), &dir, "HEAD", "w1")
        .unwrap_err();
    assert_eq!(
        (e.class_name(), e.message().as_str()),
        ("TypeError", MIXED_TEXT)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn field_diff_of_ints_is_sorted_numerically_in_the_message() {
    // A set of ints is ordered by CPython's table, then `sorted()`: no seed dependence.
    let dir = state_repo(
        "int-keys",
        MIXED_BEFORE,
        r#"{"work_items": {"w1": [10, 2, 33]}}"#,
        "r\n\nWorkflow-Work-Item: w1\n",
    );
    let e = h::validate_resume_implementation_commit(&SystemGit::default(), &dir, "HEAD", "w1")
        .unwrap_err();
    assert!(
        e.message()
            .contains("field changes are [2, 10, 33], not a set containing"),
        "{}",
        e.message()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn trailer_search_calls_log_then_each_commit_then_the_first_parent_chain() {
    // workflow_state.py:2148-2200: `git log --format=%H base..head`, `_commit_trailers` of each
    // commit in that order (log -1, then interpret-trailers), then
    // `_first_parent_commits_ordered(head)` even when nothing matched.
    let git = FakeGit::new();
    git.push(ok("c2\nc1\n"))
        .push(ok(
            "s\n\nWorkflow-Checkpoint: CP2\nWorkflow-Work-Item: w1\n",
        ))
        .push(ok("Workflow-Checkpoint: CP2\nWorkflow-Work-Item: w1\n"))
        .push(ok("s\n"))
        .push(ok(""))
        .push(ok("c2\nc1\nc0\n"));
    let found = h::discover_approval_commits(
        &git,
        Path::new(ROOT),
        "Workflow-Checkpoint",
        &json!("w1"),
        "base",
        "HEAD",
    )
    .unwrap();
    assert_eq!(found, vec![("CP2".to_owned(), "c2".to_owned())]);
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["log", "--format=%H", "base..HEAD"]);
    assert_eq!(argv(&calls[1]), ["log", "-1", "--format=%B", "c2"]);
    assert_eq!(argv(&calls[2]), ["interpret-trailers", "--parse"]);
    assert_eq!(argv(&calls[3]), ["log", "-1", "--format=%B", "c1"]);
    assert_eq!(
        argv(&calls[5]),
        ["log", "--first-parent", "--format=%H", "HEAD"]
    );
    assert_eq!(calls.len(), 6);
    assert_eq!(
        calls[0].cwd.as_deref().map(Path::as_os_str),
        Some(std::ffi::OsStr::new(ROOT))
    );
}

#[test]
fn pinned_checkout_check_pins_the_hooks_path_and_uses_the_hardened_reads() {
    // workflow_state.py:12727-12731, 12658-12664: both `rev-parse` calls and the `ls-tree` carry
    // `-c core.hooksPath=<scratch>/.git/hooks` and the hardened `--no-replace-objects` prefix.
    let dir = scratch("pinned-argv");
    let git = FakeGit::new();
    git.push(ok("abc\n")).push(ok("abc\n")).push(ok(""));
    h::verify_pinned_worktree_clean(&git, &dir, "abc").unwrap();
    let hooks = format!("core.hooksPath={}/.git/hooks", dir.display());
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        ["--no-replace-objects", "-c", &hooks, "rev-parse", "abc"]
    );
    assert_eq!(
        argv(&calls[1]),
        ["--no-replace-objects", "-c", &hooks, "rev-parse", "HEAD"]
    );
    assert_eq!(
        argv(&calls[2]),
        [
            "--no-replace-objects",
            "-c",
            &hooks,
            "ls-tree",
            "-r",
            "-z",
            "--full-tree",
            "abc"
        ]
    );
    assert!(calls[0]
        .env_set
        .contains(&("GIT_NO_REPLACE_OBJECTS".to_owned(), "1".to_owned())));
    assert_eq!(
        calls[0].cwd.as_deref().map(Path::as_os_str),
        Some(dir.as_os_str())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn materialize_clones_with_a_throwaway_hooks_path_then_checks_out_under_the_pinned_one() {
    // workflow_state.py:12877-12895: clone (a hooks dir of its own, removed after), the
    // `hooks/` directory emptied, a hardened detached checkout, then the verification.
    let root = scratch("materialize");
    let temp = FixedRootTemp::new(&root);
    let source = scratch("materialize-source");
    let git = FakeGit::new();
    git.push(ok("")) // clone
        .push(ok("")) // checkout
        .push(ok("abc\n")) // rev-parse commit
        .push(ok("abc\n")) // rev-parse HEAD
        .push(ok("")); // ls-tree
    let scratch_dir =
        h::materialize_pinned_worktree_at_commit(&git, &temp, &source, "abc").unwrap();
    assert_eq!(
        scratch_dir,
        root.join("wfo-ledger-evidence-worktree-00000001")
    );
    let clone_hooks = root.join("wfo-ledger-evidence-clone-hooks-00000002");
    assert!(
        !clone_hooks.exists(),
        "the clone's hooks directory is removed"
    );
    assert!(scratch_dir.join(".git/hooks").is_dir());
    let calls = git.calls();
    let want = [
        "-c".to_owned(),
        format!("core.hooksPath={}", clone_hooks.display()),
        "clone".to_owned(),
        "--quiet".to_owned(),
        "--no-hardlinks".to_owned(),
        "--dissociate".to_owned(),
        "--no-checkout".to_owned(),
        source.display().to_string(),
        scratch_dir.display().to_string(),
    ];
    assert_eq!(
        argv(&calls[0]),
        want.iter().map(String::as_str).collect::<Vec<_>>()
    );
    assert_eq!(
        calls[0].cwd.as_deref().map(Path::as_os_str),
        Some(source.as_os_str())
    );
    assert_eq!(
        argv(&calls[1]),
        [
            "--no-replace-objects",
            "-c",
            &format!("core.hooksPath={}/.git/hooks", scratch_dir.display()),
            "checkout",
            "--quiet",
            "--detach",
            "abc"
        ]
    );
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_dir_all(&source).unwrap();
}

#[test]
fn a_failed_materialization_removes_its_partial_directories() {
    let root = scratch("materialize-fail");
    let temp = FixedRootTemp::new(&root);
    let git = FakeGit::new();
    git.push(Ok(GitOutput::failed(128, b"fatal: nope"))); // the clone
    let e =
        h::materialize_pinned_worktree_at_commit(&git, &temp, Path::new(ROOT), "abc").unwrap_err();
    assert_eq!(e.class_name(), "CalledProcessError");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_review_entry_commit_stages_then_commits_with_one_message_per_paragraph() {
    // workflow_state.py:21121-21148: the commit's `-m` options are the subject, the joined
    // attribution (only when given) and the trailer; the SHA is `git rev-parse HEAD`.
    let dir = state_repo(
        "review-entry",
        r#"{"work_items": {"w1": {"phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "governing_workflow_version": "2.2"}}}"#,
        r#"{"work_items": {"w1": {"phase": "AWAITING_LOCAL_IMPLEMENTATION_REVIEW", "governing_workflow_version": "2.2"}}, "x": 1}"#,
        "c1",
    );
    std::fs::write(
        dir.join("docs/ai-workflow/WORKFLOW_STATE.json"),
        r#"{"work_items": {"w1": {"phase": "APPLYING_REVIEW_FEEDBACK", "governing_workflow_version": "2.2"}}}"#,
    )
    .unwrap();
    let git = SystemGit::default();
    let attribution = vec![
        "Co-Authored-By: A".to_owned(),
        "Co-Authored-By: B".to_owned(),
    ];
    let sha = h::commit_pending_applying_review_feedback_entry(&git, &dir, "w1", &attribution)
        .unwrap()
        .expect("a commit was made");
    assert_eq!(sha, real_git(&dir, &["rev-parse", "HEAD"]).trim());
    let body = real_git(&dir, &["log", "-1", "--format=%B"]);
    assert_eq!(
        body,
        "chore(workflow): record entry into APPLYING_REVIEW_FEEDBACK for w1\n\n\
         Co-Authored-By: A\nCo-Authored-By: B\n\nWorkflow-Work-Item: w1\n\n"
    );
    // nothing left to commit now: the HEAD entry is already APPLYING_REVIEW_FEEDBACK
    assert_eq!(
        h::commit_pending_applying_review_feedback_entry(&git, &dir, "w1", &[]).unwrap(),
        None
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_lifecycle_lock_refuses_while_any_primitive_is_held_and_names_them_sorted() {
    // workflow_state.py:7886-7891
    let dir = scratch("lifecycle-order");
    let git = FakeGit::new();
    workflow_core::state_io::state_lock(&dir, Path::new("lock"), || {
        let e = c::lifecycle_lock(&git, Path::new(ROOT), "w1", || Ok(())).unwrap_err();
        assert_eq!(e.class_name(), "LifecycleLockOrderError");
        assert!(e.message().ends_with("it holds ['2']"), "{}", e.message());
        Ok(())
    })
    .unwrap();
    assert!(
        git.calls().is_empty(),
        "the refusal comes before any git call"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn json_values_flow_through_the_import_follower_unchanged() {
    // workflow_state.py:13181-13191: a source root of another type is formatted by the f-string.
    let git = FakeGit::new();
    git.push(Ok(GitOutput::failed(1, b"")))
        .push(Ok(GitOutput::failed(1, b"")));
    let mut pending = Vec::new();
    h::follow_import_name(
        &git,
        Path::new(ROOT),
        "abc",
        &json!(5),
        "mod.sub",
        &mut pending,
        &Default::default(),
    )
    .unwrap();
    assert!(pending.is_empty());
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        ["--no-replace-objects", "cat-file", "-e", "abc:5/mod.py"]
    );
    assert_eq!(
        argv(&calls[1]),
        [
            "--no-replace-objects",
            "cat-file",
            "-e",
            "abc:5/mod/__init__.py"
        ]
    );
    let _: Value = json!(null);
}
