//! Step 4b: the git calls each ported function makes (argv, environment,
//! stdin, order) and the branches the parity cases cannot reach with a real
//! repository (a non-regular state blob, a 41-character object id, a
//! `core.fileMode` spelling). Each expectation was read from the Python line
//! named next to it.

use std::path::Path;

use serde_json::Value;
use workflow_core::git::{FakeGit, GitCommand, GitOutput};
use workflow_core::git_fingerprint as fp;
use workflow_core::git_state as st;
use workflow_core::trailers::commit_trailers;

/// Removes a scratch directory when dropped, a failed assertion included (`/tmp` is RAM).
struct Remove(std::path::PathBuf);

impl Drop for Remove {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ok(s: &str) -> Result<GitOutput, workflow_core::git::RunFailure> {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn fail(status: i32) -> Result<GitOutput, workflow_core::git::RunFailure> {
    Ok(GitOutput::failed(status, b""))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

const ROOT: &str = "/repo";

#[test]
fn commit_trailers_pipes_log_into_interpret_trailers() {
    // workflow_state.py:2101-2105
    let git = FakeGit::new();
    git.push(ok("subject\n\nA: 1\n\n")).push(ok("A: 1\n"));
    let t = commit_trailers(&git, Path::new(ROOT), "abc").unwrap();
    assert_eq!(t.get("A"), Some("1"));
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["log", "-1", "--format=%B", "abc"]);
    assert_eq!(argv(&calls[1]), ["interpret-trailers", "--parse"]);
    assert_eq!(calls[1].stdin.as_deref(), Some(&b"subject\n\nA: 1\n\n"[..]));
    assert!(calls
        .iter()
        .all(|c| c.env_set.is_empty() && c.env_remove.is_empty()));
}

#[test]
fn is_ancestor_is_status_zero_only() {
    // workflow_state.py:2321
    let git = FakeGit::new();
    git.push(ok("")).push(fail(1)).push(fail(128));
    assert!(st::is_ancestor(&git, Path::new(ROOT), "a", "d").unwrap());
    assert!(!st::is_ancestor(&git, Path::new(ROOT), "a", "d").unwrap());
    assert!(!st::is_ancestor(&git, Path::new(ROOT), "a", "d").unwrap());
    assert_eq!(
        argv(&git.calls()[0]),
        ["merge-base", "--is-ancestor", "a", "d"]
    );
}

#[test]
fn blob_exists_uses_the_hardened_flag_and_environment() {
    // workflow_state.py:13149-13156
    let git = FakeGit::new();
    git.push(ok(""));
    st::blob_exists_at_commit(&git, Path::new(ROOT), "c", "p/q").unwrap();
    let c = &git.calls()[0];
    assert_eq!(argv(c), ["--no-replace-objects", "cat-file", "-e", "c:p/q"]);
    assert_eq!(
        c.env_set,
        vec![("GIT_NO_REPLACE_OBJECTS".to_owned(), "1".to_owned())]
    );
}

#[test]
fn verify_staged_blob_reads_stage_zero() {
    // workflow_state.py:2707-2720: `:0:<path>`; state variant reads `:<path>`
    let git = FakeGit::new();
    git.push(ok("x"));
    let e = st::verify_staged_blob_sha256(&git, Path::new(ROOT), "0:n.md", "00").unwrap_err();
    assert_eq!(e.class_name(), "StagedBlobMismatchError");
    assert_eq!(argv(&git.calls()[0]), ["show", ":0:0:n.md"]);
    let git = FakeGit::new();
    git.push(ok("x"));
    let e = st::verify_staged_plan_approval_state_blob(&git, Path::new(ROOT), "00", "s.json")
        .unwrap_err();
    assert_eq!(e.class_name(), "StagedStateBlobMismatchError");
    assert_eq!(argv(&git.calls()[0]), ["show", ":s.json"]);
}

#[test]
fn pin_runs_diff_ls_tree_hash_object_update_index_in_order() {
    // workflow_state.py:4343-4358
    let git = FakeGit::new();
    git.push(ok("")) // diff --cached: clean
        .push(ok("100755 blob aaaa\tdocs/s.json\n")) // ls-tree
        .push(ok("beef\n")) // hash-object
        .push(ok("")); // update-index
    let sha =
        st::pin_plan_approval_state_blob(&git, Path::new(ROOT), b"new", "docs/s.json").unwrap();
    assert_eq!(sha, "beef");
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        [
            "diff",
            "--name-only",
            "--cached",
            "HEAD",
            "--",
            "docs/s.json"
        ]
    );
    assert_eq!(
        argv(&calls[1]),
        [
            "--no-replace-objects",
            "ls-tree",
            "HEAD",
            "--",
            "docs/s.json"
        ]
    );
    assert_eq!(argv(&calls[2]), ["hash-object", "-w", "--stdin"]);
    assert_eq!(calls[2].stdin.as_deref(), Some(&b"new"[..]));
    assert_eq!(
        argv(&calls[3]),
        [
            "update-index",
            "--add",
            "--cacheinfo",
            "100755,beef,docs/s.json"
        ]
    );
}

#[test]
fn pin_falls_back_to_mode_100644_without_a_head_entry() {
    let git = FakeGit::new();
    git.push(ok(""))
        .push(ok("\n"))
        .push(ok("cafe\n"))
        .push(ok(""));
    st::pin_plan_approval_state_blob(&git, Path::new(ROOT), b"", "s.json").unwrap();
    assert_eq!(
        argv(&git.calls()[3]),
        ["update-index", "--add", "--cacheinfo", "100644,cafe,s.json"]
    );
}

#[test]
fn ls_tree_meta_with_the_wrong_field_count_is_a_value_error() {
    // `mode, _obj_type, blob = meta.split()` (workflow_state.py:11747)
    let git = FakeGit::new();
    git.push(ok("100644 blob\tp\n"));
    let e = st::blob_mode_and_sha_at_commit(&git, Path::new(ROOT), "HEAD", "p").unwrap_err();
    assert_eq!(e.class_name(), "ValueError");
    assert_eq!(
        e.message(),
        "not enough values to unpack (expected 3, got 2)"
    );
}

#[test]
fn status_and_identity_readers_refuse_a_non_regular_blob_and_an_unreadable_one() {
    // workflow_state.py:5681-5693 and 9650-9660
    for mode in ["120000", "160000", "040000"] {
        let git = FakeGit::new();
        git.push(ok(&format!("{mode} blob abc\tstate.json\n")));
        let (kind, detail) =
            st::checkpoint_status_at_commit(&git, Path::new(ROOT), "c", "w", "k", "state.json")
                .unwrap();
        assert_eq!(kind, "undecidable");
        assert_eq!(
            detail["reason"],
            Value::String(format!(
                "state path is not a regular-file blob (mode {mode})"
            ))
        );
    }
    let git = FakeGit::new();
    git.push(ok("100644 blob abc\tstate.json\n"))
        .push(fail(128));
    let (kind, detail) =
        st::identity_query_at_commit(&git, Path::new(ROOT), "c", "state.json", "w", None).unwrap();
    assert_eq!(kind, "undecidable");
    assert_eq!(detail["failure_class"], "blob could not be read");
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["ls-tree", "c", "--", "state.json"]);
    assert_eq!(argv(&calls[1]), ["cat-file", "-p", "abc"]);
}

#[test]
fn short_ls_tree_line_is_an_index_error() {
    let git = FakeGit::new();
    git.push(ok("100644 blob\tstate.json\n"));
    let e = st::checkpoint_status_at_commit(&git, Path::new(ROOT), "c", "w", "k", "state.json")
        .unwrap_err();
    assert_eq!(
        (e.class_name(), e.message().as_str()),
        ("IndexError", "list index out of range")
    );
}

#[test]
fn resolve_base_refuses_a_value_that_is_not_40_characters() {
    // workflow_fingerprint.py:758-761: unreachable with a SHA-1 repository
    let git = FakeGit::new();
    git.push(ok("abcdef\n"));
    let e = fp::resolve_base(&git, Path::new(ROOT), "it's").unwrap_err();
    assert_eq!(e.class_name(), "AmbiguousBaseError");
    assert_eq!(
        e.message(),
        "base \"it's\" resolved to unexpected value: 'abcdef'"
    );
    assert_eq!(
        argv(&git.calls()[0]),
        ["rev-parse", "--verify", "it's^{commit}"]
    );
    let git = FakeGit::new();
    git.push(ok(&format!("{}\n", "a".repeat(64))));
    assert!(fp::resolve_base(&git, Path::new(ROOT), "x").is_err());
    let git = FakeGit::new();
    git.push(ok(&format!("{}\n", "a".repeat(40))));
    assert_eq!(
        fp::resolve_base(&git, Path::new(ROOT), "x").unwrap(),
        "a".repeat(40)
    );
}

#[test]
fn core_file_mode_follows_the_config_answer() {
    // workflow_fingerprint.py:797-803
    let git = FakeGit::new();
    git.push(ok("false\n"))
        .push(ok("true\n"))
        .push(fail(1))
        .push(ok("maybe\n"));
    assert!(!fp::core_file_mode_enabled(&git, Path::new(ROOT)).unwrap());
    assert!(fp::core_file_mode_enabled(&git, Path::new(ROOT)).unwrap());
    assert!(fp::core_file_mode_enabled(&git, Path::new(ROOT)).unwrap());
    assert!(!fp::core_file_mode_enabled(&git, Path::new(ROOT)).unwrap());
    assert_eq!(
        argv(&git.calls()[0]),
        ["config", "--type=bool", "core.fileMode"]
    );
}

#[test]
fn literal_pathspec_calls_drop_the_three_conflicting_variables() {
    // workflow_fingerprint.py:973-1010, 1620-1635
    let git = FakeGit::new();
    git.push(ok("100644 blob abc\ta\n"));
    fp::snapshot_commit(&git, Path::new(ROOT), "c", "a").unwrap();
    let c = &git.calls()[0];
    assert_eq!(argv(c), ["--literal-pathspecs", "ls-tree", "c", "--", "a"]);
    assert_eq!(
        c.env_remove,
        vec![
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS"
        ]
    );
    let git = FakeGit::new();
    git.push(ok("100644 blob abc\ta\n"));
    fp::validate_plan_stage_metadata_path(&git, Path::new(ROOT), "f", "a", Some("c")).unwrap();
    assert_eq!(
        argv(&git.calls()[0]),
        ["--literal-pathspecs", "ls-tree", "c", "--", "a"]
    );
}

#[test]
fn snapshot_refuses_a_non_blob_and_validate_refuses_a_symlink_mode() {
    let git = FakeGit::new();
    git.push(ok("160000 commit abc\tsub\n"));
    let e = fp::snapshot_commit(&git, Path::new(ROOT), "c", "sub").unwrap_err();
    assert_eq!(
        (e.class_name(), e.message().as_str()),
        ("UnsupportedPathTypeError", "sub")
    );
    let git = FakeGit::new();
    git.push(ok("120000 blob abc\tl\n"));
    let e =
        fp::validate_plan_stage_metadata_path(&git, Path::new(ROOT), "plan_path", "l", Some("c"))
            .unwrap_err();
    assert_eq!(e.message(), "plan_path 'l' is not a regular file at c");
    let git = FakeGit::new();
    git.push(ok("100644 blob\tl\n"));
    let e = fp::validate_plan_stage_metadata_path(&git, Path::new(ROOT), "f", "l", Some("c"))
        .unwrap_err();
    assert_eq!(
        e.message(),
        "not enough values to unpack (expected 3, got 2)"
    );
}

#[test]
fn stage_scoped_state_calls_in_the_python_order() {
    // workflow_state.py:21003-21040, with a worktree state file in a scratch root
    use workflow_core::temp::{SystemTempRoot, TempRoot};
    let root = SystemTempRoot.make_dir("wf-4b-scoped-").unwrap();
    let _cleanup = Remove(root.clone());
    let dir = root.join("docs/ai-workflow");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("WORKFLOW_STATE.json"),
        r#"{"work_items": {"a": {"x": 2}, "b": {"y": 9}}}"#,
    )
    .unwrap();
    let head = r#"{"work_items": {"a": {"x": 1}, "b": {"y": 1}}}"#;
    let git = FakeGit::new();
    git.push(ok(head)) // show HEAD:state
        .push(ok("")) // diff --cached
        .push(ok(
            "100644 blob abc\tdocs/ai-workflow/WORKFLOW_STATE.json\n",
        )) // ls-tree
        .push(ok("feed\n")) // hash-object -w
        .push(ok("")); // update-index
    let staged = st::stage_scoped_state(&git, &root, &st::Scope::WorkItem("a".into())).unwrap();
    assert!(staged);
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        ["show", "HEAD:docs/ai-workflow/WORKFLOW_STATE.json"]
    );
    assert_eq!(argv(&calls[2])[0..2], ["--no-replace-objects", "ls-tree"]);
    assert_eq!(argv(&calls[3]), ["hash-object", "-w", "--stdin"]);
    // `b` comes from HEAD, `a` from the worktree; the canonical 2-space form.
    assert_eq!(
        String::from_utf8(calls[3].stdin.clone().unwrap()).unwrap(),
        "{\n  \"work_items\": {\n    \"a\": {\n      \"x\": 2\n    },\n    \"b\": {\n      \"y\": 1\n    }\n  }\n}\n"
    );
    assert_eq!(
        argv(&calls[4]),
        [
            "update-index",
            "--add",
            "--cacheinfo",
            "100644,feed,docs/ai-workflow/WORKFLOW_STATE.json"
        ]
    );
}

#[test]
fn absent_stored_pr_head_probes_with_the_commit_peel() {
    // workflow_state.py:20357-20359
    let git = FakeGit::new();
    git.push(fail(128));
    let item: Value =
        serde_json::from_str(r#"{"gate_evidence": {"pr": {"head": "abc"}}}"#).unwrap();
    assert_eq!(
        st::absent_stored_pr_head(&git, Path::new(ROOT), &item)
            .unwrap()
            .as_deref(),
        Some("abc")
    );
    assert_eq!(argv(&git.calls()[0]), ["cat-file", "-e", "abc^{commit}"]);
}
