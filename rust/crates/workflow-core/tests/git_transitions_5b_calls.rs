//! Step 5b: the git calls each ported function makes (argv, order, error texts), the
//! shapes the parity cases cannot reach with a real repository, and the registered
//! `DIV-HASH-SEED-ORDER` sites. Each expectation was read from the Python line named next to it.

use std::path::Path;

use serde_json::{json, Value};
use workflow_core::git::{FakeGit, GitCommand, GitOutput, RunFailure};
use workflow_core::git_transitions_5b as t;
use workflow_core::ids::FixedId;

type Answer = Result<GitOutput, RunFailure>;

fn ok(s: &str) -> Answer {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn fail(status: i32, stderr: &str) -> Answer {
    Ok(GitOutput::failed(status, stderr.as_bytes()))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

const ROOT: &str = "/repo";

/// The two answers `_git_identity` reads when the common directory is already absolute.
fn identity(git: &FakeGit, top: &str, common: &str) {
    git.push(ok(&format!("{top}\n")))
        .push(ok(&format!("{common}\n")));
}

fn scratch(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("wf5b-{name}-{}", std::process::id()));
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

#[test]
fn index_precondition_is_one_cached_diff_and_names_the_sorted_paths() {
    // workflow_state.py:2796-2814
    let git = FakeGit::new();
    git.push(ok("b\0a\0"));
    let e = t::assert_plan_approval_index_clean(&git, Path::new(ROOT)).unwrap_err();
    assert_eq!(e.class_name(), "DirtyIndexBeforeStagingError");
    assert!(e
        .message()
        .starts_with("Git index already differs from HEAD before staging began: ['a', 'b'] -- "));
    assert_eq!(
        argv(&git.calls()[0]),
        [
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            "--cached",
            "HEAD"
        ]
    );
    let clean = FakeGit::new();
    clean.push(ok(""));
    t::assert_plan_approval_index_clean(&clean, Path::new(ROOT)).unwrap();
}

#[test]
fn claims_dir_is_the_common_dir_spelled_by_pathlib() {
    // workflow_state.py:5889-5891: `Path(common_dir) / CLAIMS_RELDIR`; a raw `//` and a
    // trailing slash are normalised away, the result is not `realpath`ed.
    let git = FakeGit::new();
    identity(&git, "/repo", "/a//b/./c/");
    let dir = t::claims_dir(&git, Path::new(ROOT)).unwrap();
    assert_eq!(
        dir.as_os_str().to_str().unwrap(),
        "/a/b/c/ai-workflow/checkpoint-claims"
    );
    assert_eq!(argv(&git.calls()[0]), ["rev-parse", "--show-toplevel"]);
    assert_eq!(argv(&git.calls()[1]), ["rev-parse", "--git-common-dir"]);
}

#[test]
fn claim_files_are_named_by_the_digest_of_the_work_item_id() {
    // workflow_state.py:5894-5920, 7854-7861
    let digest = "60c5590f72eef292f9545afc28bf63ca91d2016a0a288f90f9a32f89d3fffcaf";
    type Build =
        fn(&FakeGit, &Path, &str) -> Result<std::path::PathBuf, workflow_core::wferr::Error>;
    let cases: [(&str, Build); 5] = [
        ("json", |g, r, w| t::claim_path(g, r, w)),
        ("lease", |g, r, w| t::guard_path(g, r, w)),
        ("guardlock", |g, r, w| t::guard_mutation_lock_path(g, r, w)),
        ("lifecycle.lock", |g, r, w| t::lifecycle_lock_path(g, r, w)),
        ("amendment.json", |g, r, w| {
            t::amendment_witness_path(g, r, w)
        }),
    ];
    for (suffix, build) in cases {
        let git = FakeGit::new();
        identity(&git, "/repo", "/repo/.git");
        let path = build(&git, Path::new(ROOT), "w1").unwrap();
        assert_eq!(
            path.as_os_str().to_str().unwrap(),
            format!("/repo/.git/ai-workflow/checkpoint-claims/{digest}.{suffix}")
        );
    }
}

#[test]
fn identity_gap_paths_hang_off_the_common_dir() {
    // workflow_state.py:9810-9827
    let git = FakeGit::new();
    identity(&git, "/repo", "/repo/.git");
    let lock = t::identity_gap_lock_path(&git, Path::new(ROOT)).unwrap();
    assert_eq!(
        lock.as_os_str().to_str().unwrap(),
        "/repo/.git/ai-workflow/identity-gap.lock"
    );
    identity(&git, "/repo", "/repo/.git");
    let auth = t::identity_gap_authorization_path(&git, Path::new(ROOT), "oid").unwrap();
    let shown = auth.as_os_str().to_str().unwrap().to_owned();
    assert!(shown.starts_with("/repo/.git/ai-workflow/identity-gap-authorizations/"));
    assert!(shown.ends_with(".json"));
}

#[test]
fn head_sha_or_none_swallows_every_failure_and_runs_no_git_without_a_root() {
    // workflow_state.py:20624-20630
    let git = FakeGit::new();
    assert_eq!(t::head_sha_or_none(&git, None), None);
    assert!(git.calls().is_empty());
    git.push(fail(128, "fatal: bad"));
    assert_eq!(t::head_sha_or_none(&git, Some(Path::new(ROOT))), None);
    git.push(ok(" abc123 \n"));
    assert_eq!(
        t::head_sha_or_none(&git, Some(Path::new(ROOT))),
        Some("abc123".to_owned())
    );
    assert_eq!(argv(&git.calls()[1]), ["rev-parse", "HEAD"]);
}

#[test]
fn latest_activation_event_stops_at_the_first_commit_with_a_trailer() {
    // workflow_state.py:10174-10203: `git log --first-parent --format=%H <head>`, then one
    // `_commit_trailers` (two git calls) per commit, newest first.
    let git = FakeGit::new();
    git.push(ok("aaa\nbbb\n"));
    git.push(ok("s\n")).push(ok("Workflow-Rollback:  2.2  \n"));
    let event = t::find_latest_activation_event(&git, Path::new(ROOT), "HEAD").unwrap();
    assert_eq!(
        event,
        Some((
            "rollback".to_owned(),
            Some("2.1".to_owned()),
            "aaa".to_owned()
        ))
    );
    assert_eq!(git.calls().len(), 3, "bbb is never read");
    assert_eq!(
        argv(&git.calls()[0]),
        ["log", "--first-parent", "--format=%H", "HEAD"]
    );
}

#[test]
fn an_unknown_rollback_value_has_no_destination_and_counts_as_activated() {
    // workflow_state.py:10200-10202 and `_activation_event_description`: a rollback outside
    // `ACTIVATION_ROLLBACK_PREDECESSOR` resolves to `None`, the fail-closed "activated".
    let git = FakeGit::new();
    git.push(ok("aaa\n"));
    git.push(ok("s\n")).push(ok("Workflow-Rollback: 9.9\n"));
    git.push(ok("s\n")).push(ok("Workflow-Rollback: 9.9\n"));
    assert!(t::is_activated(&git, Path::new(ROOT), "HEAD").unwrap());
    let calls = git.calls();
    assert_eq!(
        calls.len(),
        5,
        "log, trailers of aaa, then its trailers again"
    );
}

#[test]
fn interval_members_are_the_newest_first_slice_before_older() {
    // workflow_state.py:15791-15811
    let git = FakeGit::new();
    git.push(ok("")); // merge-base --is-ancestor: status 0
    git.push(ok("d\nc\nb\na\n"));
    let members =
        t::generation_record_interval_first_parent_members(&git, Path::new(ROOT), "b", "d")
            .unwrap();
    assert_eq!(members, ["d", "c"]);
    assert_eq!(
        argv(&git.calls()[0]),
        ["merge-base", "--is-ancestor", "b", "d"]
    );
    assert_eq!(
        argv(&git.calls()[1]),
        ["log", "--first-parent", "--format=%H", "d"]
    );
}

#[test]
fn interval_refuses_an_older_commit_off_the_first_parent_chain() {
    let git = FakeGit::new();
    git.push(ok("")).push(ok("d\nc\n"));
    let e = t::generation_record_interval_first_parent_members(&git, Path::new(ROOT), "x", "d")
        .unwrap_err();
    assert_eq!(e.class_name(), "NonFirstParentProvenanceIntervalError");
    assert_eq!(
        e.message(),
        "x is reachable from d but not via d's first-parent chain -- the interval crosses a \
         merge or a non-first-parent path"
    );
    let git = FakeGit::new();
    git.push(fail(1, ""));
    let e = t::generation_record_interval_first_parent_members(&git, Path::new(ROOT), "x", "d")
        .unwrap_err();
    assert_eq!(e.class_name(), "ReviewedImplementationHeadNotAncestorError");
    assert_eq!(e.message(), "x is not an ancestor of d");
    assert_eq!(git.calls().len(), 1, "no log call after a refusal");
}

#[test]
fn surface_scan_lists_untracked_files_per_prefix_in_declared_order() {
    // workflow_state.py:13440-13480: STATE_WRITER_SURFACE_PREFIXES, no `--exclude-standard`.
    let git = FakeGit::new();
    git.push(ok("")).push(ok(
        "scripts/x_test.py\0scripts/__pycache__/a.pyc\0scripts/m.pyc\0",
    ));
    let diverges = t::working_tree_diverges_from_commit(&git, Path::new(ROOT), &json!([])).unwrap();
    assert!(!diverges);
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        ["ls-files", "--others", "-z", "--", ".claude/commands/"]
    );
    assert_eq!(
        argv(&calls[1]),
        ["ls-files", "--others", "-z", "--", "scripts/"]
    );
    git.push(ok("")).push(ok("scripts/new.py\0"));
    assert!(t::working_tree_diverges_from_commit(&git, Path::new(ROOT), &json!([])).unwrap());
}

#[test]
fn surface_scan_types_a_census_like_python() {
    // `for entry in surface_census` / `entry["path"]` / `repo_root / entry["path"]`.
    let git = FakeGit::new();
    let e = t::working_tree_diverges_from_commit(&git, Path::new(ROOT), &json!(5)).unwrap_err();
    assert_eq!(e.message(), "'int' object is not iterable");
    let e = t::working_tree_diverges_from_commit(&git, Path::new(ROOT), &json!(["a"])).unwrap_err();
    assert_eq!(e.message(), "string indices must be integers, not 'str'");
    let e = t::working_tree_diverges_from_commit(&git, Path::new(ROOT), &json!([{}])).unwrap_err();
    assert_eq!(
        (e.class_name(), e.message().as_str()),
        ("KeyError", "'path'")
    );
    let e = t::working_tree_diverges_from_commit(&git, Path::new(ROOT), &json!([{"path": 5}]))
        .unwrap_err();
    assert_eq!(
        e.message(),
        "unsupported operand type(s) for /: 'PosixPath' and 'int'"
    );
    assert!(git.calls().is_empty());
}

#[test]
fn claim_record_draws_its_owner_token_from_the_id_source() {
    // workflow_state.py:6132-6157: git identity (two calls), the git dir, then the token.
    let git = FakeGit::new();
    identity(&git, "/repo", "/repo/.git");
    git.push(ok("/repo/.git\n"));
    let ids = FixedId::new("00112233445566778899aabbccddeeff");
    let record = t::build_claim_record(
        &git,
        &ids,
        Path::new(ROOT),
        &t::ClaimFields {
            work_item_id: &json!("w1"),
            checkpoint_id: &json!("cp1"),
            now: &json!("2026-01-01T00:00:00Z"),
            adopted: &json!(false),
            taken_over_from: Some(&Value::Null),
            takeover_count: &json!(0),
            previous_owner_tokens: &json!(["a"]),
        },
    )
    .unwrap();
    assert_eq!(
        record,
        json!({
            "schema_version": 3, "work_item_id": "w1", "checkpoint_id": "cp1",
            "repo_root": "/repo", "git_common_dir": "/repo/.git", "worktree_root": "/repo",
            "worktree_git_dir": "/repo/.git", "claimed_at": "2026-01-01T00:00:00Z",
            "adopted": false, "owner_token": "00112233445566778899aabbccddeeff",
            "takeover_count": 0, "previous_owner_tokens": ["a"]
        })
    );
    assert_eq!(argv(&git.calls()[2]), ["rev-parse", "--absolute-git-dir"]);
}

#[test]
fn guard_round_trip_publishes_reads_and_releases_by_lease() {
    // workflow_state.py:6762-6800, 6979-7013 through a real claims directory.
    use workflow_core::state_io::held_primitives;
    use workflow_core::temp::SystemTempRoot;
    let dir = scratch("guard");
    let common = dir.join(".git");
    std::fs::create_dir_all(&common).unwrap();
    let common_text = common.to_str().unwrap().to_owned();
    let git = FakeGit::new();
    let again = |n: usize| {
        for _ in 0..n {
            identity(&git, "/repo", &common_text);
        }
    };
    let body = json!({"lease_id": "wf5b-lease-roundtrip", "mode": "destructive"});
    again(1);
    t::publish_guard(&git, &SystemTempRoot, Path::new(ROOT), "w1", &body).unwrap();
    assert!(held_primitives()
        .iter()
        .any(|(p, id)| p == "5" && id == "wf5b-lease-roundtrip"));
    again(1);
    assert_eq!(
        t::read_guard(&git, Path::new(ROOT), "w1").unwrap(),
        Some(body.clone())
    );
    // a second publication loses with `FileExistsError`
    again(1);
    let e = t::publish_guard(&git, &SystemTempRoot, Path::new(ROOT), "w1", &body).unwrap_err();
    assert_eq!(e.class_name(), "FileExistsError");
    // another lease id leaves the guard alone
    again(2);
    t::release_guard_path_locked(
        &git,
        Path::new(ROOT),
        &json!("w1"),
        &json!("some-other-lease"),
    )
    .unwrap();
    again(1);
    assert!(t::read_guard(&git, Path::new(ROOT), "w1")
        .unwrap()
        .is_some());
    // the right one removes it and forgets primitive 5
    again(2);
    t::release_guard_path_locked(
        &git,
        Path::new(ROOT),
        &json!("w1"),
        &json!("wf5b-lease-roundtrip"),
    )
    .unwrap();
    assert!(!held_primitives()
        .iter()
        .any(|(p, id)| p == "5" && id == "wf5b-lease-roundtrip"));
    again(1);
    assert_eq!(t::read_guard(&git, Path::new(ROOT), "w1").unwrap(), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn releasing_without_a_lease_id_is_refused_before_any_git_call() {
    // workflow_state.py:6999-7004: `not isinstance(lease_id, str) or not lease_id`.
    let git = FakeGit::new();
    for bad in [json!(null), json!(""), json!(3), json!(["x"])] {
        let e =
            t::release_guard_path_locked(&git, Path::new(ROOT), &json!("w1"), &bad).unwrap_err();
        assert_eq!(e.class_name(), "CheckpointOwnershipUnavailableError");
        assert!(e.message().starts_with(
            "releasing 'w1''s mutation guard requires the exact lease_id being released, got "
        ));
    }
    assert!(git.calls().is_empty());
}

/// A two-commit repository whose state file holds `before` then `after`.
fn state_repo(name: &str, before: &str, after: &str) -> std::path::PathBuf {
    let dir = scratch(name);
    real_git(&dir, &["init", "-q", "-b", "main"]);
    let state = dir.join("docs/ai-workflow/WORKFLOW_STATE.json");
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, before).unwrap();
    real_git(&dir, &["add", "."]);
    real_git(&dir, &["commit", "-q", "-m", "c0"]);
    std::fs::write(&state, after).unwrap();
    real_git(&dir, &["commit", "-q", "-a", "-m", "c1"]);
    dir
}

#[test]
fn technical_commit_field_diff_with_mixed_key_types_is_ordered_by_document_position() {
    // DIV-HASH-SEED-ORDER: a hand-edited work item that is a list holds elements of two types,
    // `set(a) | set(b)` is a set of a str and an int, and `sorted()` over it raises a `TypeError`
    // whose operand order follows Python's string-hash seed. Rust sorts the document order.
    let dir = state_repo(
        "mixed-keys",
        r#"{"work_items": {"w1": []}}"#,
        r#"{"work_items": {"w1": ["phase", 1]}}"#,
    );
    let git = workflow_core::git::SystemGit::default();
    let e = t::validate_technical_approval_commit(&git, &dir, "HEAD", "w1").unwrap_err();
    assert_eq!(e.class_name(), "TypeError");
    assert_eq!(
        e.message(),
        "'<' not supported between instances of 'int' and 'str'"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn technical_commit_field_diff_of_ints_is_sorted_numerically_in_the_message() {
    // A set of ints is ordered by CPython's table, then `sorted()`: no seed dependence.
    let dir = state_repo(
        "int-keys",
        r#"{"work_items": {"w1": []}}"#,
        r#"{"work_items": {"w1": [10, 2, 33]}}"#,
    );
    let git = workflow_core::git::SystemGit::default();
    let e = t::validate_technical_approval_commit(&git, &dir, "HEAD", "w1").unwrap_err();
    assert_eq!(e.class_name(), "MalformedTechnicalApprovalCommitError");
    assert!(
        e.message()
            .contains("field changes are [2, 10, 33], not a non-empty subset of ['gate_evidence'"),
        "{}",
        e.message()
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn probe_blob_reads_use_the_worktree_path_as_cwd() {
    // workflow_state.py:8100-8141: `_committed_blob(path, "HEAD", INSTALLATION_RECORD_PATH)`
    // runs git in the worktree's own directory, three probes for a present record.
    let dir = scratch("probe");
    let main = dir.join("main");
    std::fs::create_dir_all(&main).unwrap();
    let main_text = main.to_str().unwrap().to_owned();
    let git = FakeGit::new();
    git.push(ok(&format!(
        "worktree {main_text}\nHEAD abc\nbranch refs/heads/main\n\n"
    )));
    git.push(ok("sha\n"))
        .push(ok(""))
        .push(ok(r#"{"workflow_version": "2.6.0"}"#));
    let probe = t::probe_worktrees(&git, Path::new(ROOT)).unwrap();
    assert_eq!(probe["worktrees"][0]["version"], json!("2.6.0"));
    assert_eq!(probe["worktrees"][0]["lagging"], json!(false));
    assert_eq!(probe["worktrees"][0]["branch"], json!("main"));
    assert_eq!(probe["lagging"], json!([]));
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["worktree", "list", "--porcelain"]);
    assert_eq!(
        argv(&calls[3]),
        [
            "cat-file",
            "blob",
            "HEAD:.workflow-manager/installation.json"
        ]
    );
    assert_eq!(
        calls[1].cwd.as_deref().map(|p| p.to_str().unwrap()),
        Some(main_text.as_str())
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn probe_skips_bare_prunable_and_missing_entries() {
    let git = FakeGit::new();
    git.push(ok(
        "worktree /bare\nbare\n\nworktree /gone\nHEAD a\nprunable x\n\nworktree /nonexistent-5b\nHEAD b\n\n",
    ));
    let probe = t::probe_worktrees(&git, Path::new(ROOT)).unwrap();
    assert_eq!(probe["worktrees"], json!([]));
    assert_eq!(probe["skipped"], json!(["/gone", "/nonexistent-5b"]));
    assert_eq!(git.calls().len(), 1);
}
