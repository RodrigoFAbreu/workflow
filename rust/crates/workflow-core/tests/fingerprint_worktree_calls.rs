//! Step 2c-gamma: the git calls and the file-system reads of the worktree review-content
//! functions (argv, stdin, order, which reads happen at all), checked against a recording fake and a
//! scratch directory under the build's own target directory. Each expectation was read from the
//! Python line named next to it (`scripts/workflow_fingerprint.py`, Workflow 2.29.17).

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use workflow_core::fingerprint_git as fg;
use workflow_core::fingerprint_worktree as fw;
use workflow_core::git::{FakeGit, GitCommand, GitOutput, RunFailure};
use workflow_core::pyfmt::ops::PyDict;
use workflow_core::pyfmt::setorder::frozenset_of;

type Answer = Result<GitOutput, RunFailure>;

fn ok(s: &str) -> Answer {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("fw-calls")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const SHA: &str = "0123456789012345678901234567890123456789";

#[test]
fn a_regular_file_asks_git_for_the_file_mode_then_hashes_the_path() {
    // workflow_fingerprint.py:1615-1618: `_core_file_mode_enabled`, then `_hash_object`
    let root = scratch("regular");
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    std::fs::set_permissions(root.join("a.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let git = FakeGit::new();
    git.push(ok("true\n"));
    git.push(ok(&format!("{SHA}\n")));
    let got = fw::snapshot_worktree(&git, &root, &json!("a.txt")).unwrap();
    assert_eq!(got, json!({"exists": true, "mode": "100755", "blob": SHA}));
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["config", "--type=bool", "core.fileMode"]);
    assert_eq!(argv(&calls[1]), ["hash-object", "--", "a.txt"]);
    assert_eq!(calls.len(), 2);
}

#[test]
fn an_absent_path_and_a_directory_never_reach_git() {
    // workflow_fingerprint.py:1608-1613: the exists and is_file tests come first
    let root = scratch("absent");
    std::fs::create_dir(root.join("d")).unwrap();
    let git = FakeGit::new();
    let got = fw::snapshot_worktree(&git, &root, &json!("nope")).unwrap();
    assert_eq!(got, json!({"exists": false, "mode": null, "blob": null}));
    let e = fw::snapshot_worktree(&git, &root, &json!("d")).unwrap_err();
    assert_eq!(e.class_name(), "UnsupportedPathTypeError");
    assert_eq!(e.message(), "d");
    assert!(git.calls().is_empty());
}

#[test]
fn a_fifo_is_an_unsupported_path_type_and_never_reaches_git() {
    // the harness cannot snapshot a fifo (it would block), so this is the only pin
    let root = scratch("fifo");
    assert!(std::process::Command::new("mkfifo")
        .arg(root.join("ff"))
        .status()
        .unwrap()
        .success());
    let git = FakeGit::new();
    let e = fw::snapshot_worktree(&git, &root, &json!("ff")).unwrap_err();
    assert_eq!(e.class_name(), "UnsupportedPathTypeError");
    assert!(git.calls().is_empty());
}

#[test]
fn a_link_hashes_its_target_text_on_stdin_and_never_asks_about_the_file_mode() {
    // workflow_fingerprint.py:1603-1606
    let root = scratch("link");
    symlink("target-text", root.join("ln")).unwrap();
    let git = FakeGit::new();
    git.push(ok(&format!("{SHA}\n")));
    let got = fw::snapshot_worktree(&git, &root, &json!("ln")).unwrap();
    assert_eq!(got, json!({"exists": true, "mode": "120000", "blob": SHA}));
    let calls = git.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(argv(&calls[0]), ["hash-object", "--stdin", "-t", "blob"]);
    assert_eq!(calls[0].stdin.as_deref(), Some(&b"target-text"[..]));
}

#[test]
fn a_link_target_that_is_not_utf8_is_a_unicode_encode_error_before_git_runs() {
    // `os.readlink` is a surrogate-escaped str; `.encode()` is strict: the first run of escapes
    use std::os::unix::ffi::OsStrExt;
    let root = scratch("nonutf8");
    let link = |name: &str, target: &[u8]| {
        symlink(std::ffi::OsStr::from_bytes(target), root.join(name)).unwrap();
    };
    link("one", b"ab\xffcd");
    link("run", b"\xc3\xa9x\xff\xfe\xfdy");
    link("first", b"\xff");
    link("trunc", b"a\xe2\x82b");
    let git = FakeGit::new();
    let message = |name: &str| {
        fw::snapshot_worktree(&git, &root, &json!(name))
            .unwrap_err()
            .message()
    };
    assert_eq!(
        message("one"),
        "'utf-8' codec can't encode character '\\udcff' in position 2: surrogates not allowed"
    );
    assert_eq!(
        message("run"),
        "'utf-8' codec can't encode characters in position 2-4: surrogates not allowed"
    );
    assert_eq!(
        message("first"),
        "'utf-8' codec can't encode character '\\udcff' in position 0: surrogates not allowed"
    );
    assert_eq!(
        message("trunc"),
        "'utf-8' codec can't encode characters in position 1-2: surrogates not allowed"
    );
    assert!(git.calls().is_empty());
}

#[test]
fn a_path_that_is_not_a_str_is_the_type_error_of_the_join() {
    let root = scratch("typeerror");
    let git = FakeGit::new();
    for (value, name) in [
        (json!(5), "int"),
        (json!(true), "bool"),
        (json!(null), "NoneType"),
    ] {
        let e = fw::snapshot_worktree(&git, &root, &value).unwrap_err();
        assert_eq!(
            e.message(),
            format!("unsupported operand type(s) for /: 'PosixPath' and '{name}'")
        );
    }
    assert!(git.calls().is_empty());
}

#[test]
fn the_plan_gate_lists_the_tracked_diff_then_the_untracked_files() {
    // workflow_fingerprint.py:1561-1573 (`_changed_tracked_paths | _untracked_paths`, sorted)
    let root = scratch("gate");
    let git = FakeGit::new();
    git.push(ok("zz.txt\0mm.txt\0"));
    git.push(ok("aa.txt\0"));
    let class = fg::PlanClassification {
        protected: frozenset_of(&json!(["zz.txt", "mm.txt"])).unwrap(),
        excluded_paths: PyDict::of(&json!({})).unwrap(),
        excluded_prefixes: PyDict::of(&json!({})).unwrap(),
    };
    let e =
        fw::assert_all_changed_paths_classified_worktree(&git, &root, "BASE", &class).unwrap_err();
    assert_eq!(e.class_name(), "UnclassifiedPathError");
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["diff", "--name-only", "-z", "BASE"]);
    assert_eq!(
        argv(&calls[1]),
        ["ls-files", "--others", "--exclude-standard", "-z"]
    );
}

#[test]
fn the_plan_manifest_snapshots_in_sorted_order_and_stops_at_the_first_absent_path() {
    // workflow_fingerprint.py:1640-1651
    let root = scratch("manifest");
    std::fs::write(root.join("b.txt"), "b\n").unwrap();
    std::fs::write(root.join("d.txt"), "d\n").unwrap();
    let git = FakeGit::new();
    git.push(ok("true\n"));
    git.push(ok(&format!("{SHA}\n")));
    let protected = frozenset_of(&json!(["d.txt", "c.txt", "b.txt"])).unwrap();
    let e = fw::compute_review_content_manifest_plan_stage_worktree(&git, &root, &protected)
        .unwrap_err();
    assert_eq!(e.class_name(), "AbsentProtectedPathError");
    assert_eq!(e.message(), "c.txt");
    let calls = git.calls();
    assert_eq!(calls.len(), 2, "d.txt is never reached");
    assert_eq!(argv(&calls[1]), ["hash-object", "--", "b.txt"]);
}

#[test]
fn the_implementation_manifest_reads_disk_once_per_protected_path_and_a_deletion_is_a_tombstone() {
    // workflow_fingerprint.py:1977-1993
    let root = scratch("impl");
    std::fs::write(root.join("kept.py"), "k\n").unwrap();
    let git = FakeGit::new();
    git.push(ok("gone.py\0kept.py\0")); // diff --name-only -z
    git.push(ok("")); // ls-files --others
    git.push(ok("true\n")); // config (kept.py only: gone.py is absent)
    git.push(ok(&format!("{SHA}\n")));
    let class = fg::ImplementationClassification {
        protected_paths: PyDict::of(&json!({"gone.py": "g", "kept.py": "k"})).unwrap(),
        protected_prefixes: PyDict::of(&json!({})).unwrap(),
        excluded_paths: PyDict::of(&json!({})).unwrap(),
        excluded_prefixes: PyDict::of(&json!({})).unwrap(),
    };
    let got = fw::compute_review_content_manifest_implementation_stage_worktree(
        &git, &root, "BASE", &class,
    )
    .unwrap();
    let expected: Vec<Value> = vec![
        json!({"path": "gone.py", "exists": false, "mode": null, "blob": null}),
        json!({"path": "kept.py", "exists": true, "mode": "100644", "blob": SHA}),
    ];
    assert_eq!(got, expected);
    assert_eq!(git.calls().len(), 4);
}

fn plan_class() -> fg::PlanClassification {
    fg::PlanClassification {
        protected: frozenset_of(&json!([])).unwrap(),
        excluded_paths: PyDict::of(&json!({})).unwrap(),
        excluded_prefixes: PyDict::of(&json!({})).unwrap(),
    }
}

fn impl_class() -> fg::ImplementationClassification {
    fg::ImplementationClassification {
        protected_paths: PyDict::of(&json!({})).unwrap(),
        protected_prefixes: PyDict::of(&json!({})).unwrap(),
        excluded_paths: PyDict::of(&json!({})).unwrap(),
        excluded_prefixes: PyDict::of(&json!({})).unwrap(),
    }
}

#[test]
fn the_ids_check_the_work_item_id_then_the_type_before_any_git_call() {
    // workflow_fingerprint.py:1696-1697 and 2043-2044 (`validate_work_item_id`, then `_type`)
    let root = scratch("validate");
    let git = FakeGit::new();
    let plan = |wtype: &str, wid: &str| {
        fw::compute_review_content_id_plan_stage(
            &git,
            &root,
            &json!("HEAD"),
            wtype,
            wid,
            &json!(1),
            &plan_class(),
        )
        .unwrap_err()
    };
    let imp = |wtype: &str, wid: &str| {
        fw::compute_review_content_id_implementation_stage(
            &git,
            &root,
            &json!("HEAD"),
            wtype,
            wid,
            &impl_class(),
        )
        .unwrap_err()
    };
    for e in [plan("task", "Bad Id"), imp("task", "Bad Id")] {
        assert_eq!(e.class_name(), "InvalidWorkItemIdError");
    }
    for e in [plan("task", "wi"), imp("task", "wi")] {
        assert_eq!(e.class_name(), "InvalidWorkItemTypeError");
        assert_eq!(e.message(), "task");
    }
    assert!(git.calls().is_empty());
}
