//! Step 2c-beta: the git calls of the implementation-stage review-content functions (argv,
//! environment, working directory, order), checked against a recording fake. Each expectation was
//! read from the Python line named next to it (`scripts/workflow_fingerprint.py`, Workflow 2.29.17).

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde_json::{json, Value};
use workflow_core::fingerprint_git as fg;
use workflow_core::git::{FakeGit, GitCommand, GitOutput, RunFailure};
use workflow_core::pyfmt::ops::PyDict;

type Answer = Result<GitOutput, RunFailure>;

fn ok(s: &str) -> Answer {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

const ROOT: &str = "/repo";

fn dict(pairs: &[(Value, &str)]) -> PyDict {
    PyDict::of(&Value::Array(
        pairs.iter().map(|(k, v)| json!([k, v])).collect(),
    ))
    .unwrap()
}

fn class() -> fg::ImplementationClassification {
    fg::ImplementationClassification {
        protected_paths: dict(&[(json!("build.sh"), "b"), (json!(1), "int key")]),
        protected_prefixes: dict(&[(json!("src/"), "code")]),
        excluded_paths: dict(&[(json!("notes.txt"), "n")]),
        excluded_prefixes: dict(&[(json!("docs/"), "d")]),
    }
}

fn tree_line(path: &str) -> String {
    format!("100644 blob {}\t{path}\n", "a".repeat(40))
}

const LITERAL_ENV: [&str; 3] = [
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

#[test]
fn the_worktree_listing_reads_the_tracked_diff_before_the_untracked_files() {
    // workflow_fingerprint.py:1950-1974 (`_changed_tracked_paths` then `_untracked_paths`)
    let git = FakeGit::new();
    git.push(ok("src/b.py\0docs/x.md\0")); // diff --name-only -z <base>
    git.push(ok("src/a.py\0src/b.py\0")); // ls-files --others --exclude-standard -z
    let got =
        fg::implementation_stage_protected_changed_paths(&git, Path::new(ROOT), "BASE", &class())
            .unwrap();
    assert_eq!(got, ["src/a.py", "src/b.py"]);
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["diff", "--name-only", "-z", "BASE"]);
    assert_eq!(
        argv(&calls[1]),
        ["ls-files", "--others", "--exclude-standard", "-z"]
    );
    assert_eq!(calls.len(), 2);
    for c in &calls {
        assert_eq!(
            c.cwd.as_ref().unwrap().as_os_str().as_bytes(),
            ROOT.as_bytes()
        );
        assert!(c.env_remove.is_empty(), "`_run` passes no env");
    }
}

#[test]
fn an_unclassified_path_stops_the_worktree_listing_with_the_implementation_text() {
    let git = FakeGit::new();
    git.push(ok("zz.txt\0aa.txt\0"));
    git.push(ok(""));
    let e =
        fg::implementation_stage_protected_changed_paths(&git, Path::new(ROOT), "BASE", &class())
            .unwrap_err();
    assert_eq!(e.class_name(), "UnclassifiedPathError");
    assert!(e
        .message()
        .starts_with("aa.txt is not classified by the implementation stage"));
}

#[test]
fn the_commit_manifest_classifies_every_path_before_it_reads_any_tree() {
    // workflow_fingerprint.py:1999-2018: the classify loop finishes before the snapshot comprehension
    let git = FakeGit::new();
    git.push(ok("src/a.py\0stray.txt\0"));
    let e = fg::compute_review_content_manifest_implementation_stage_commit(
        &git,
        Path::new(ROOT),
        "BASE",
        "C",
        &class(),
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "UnclassifiedPathError");
    assert_eq!(git.calls().len(), 1, "no ls-tree ran");
}

#[test]
fn the_commit_manifest_snapshots_the_protected_paths_in_sorted_order() {
    let git = FakeGit::new();
    git.push(ok("tests-none\0src/b.py\0docs/y.md\0build.sh\0src/a.py\0"));
    let mut c = class();
    c.protected_prefixes = dict(&[(json!("src/"), "code"), (json!("tests-"), "t")]);
    for p in ["build.sh", "src/a.py", "src/b.py", "tests-none"] {
        git.push(ok(&tree_line(p)));
    }
    let manifest = fg::compute_review_content_manifest_implementation_stage_commit(
        &git,
        Path::new(ROOT),
        "BASE",
        "C",
        &c,
    )
    .unwrap();
    let paths: Vec<&str> = manifest
        .iter()
        .map(|m| m["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["build.sh", "src/a.py", "src/b.py", "tests-none"]);
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["diff", "--name-only", "-z", "BASE", "C"]);
    for (call, path) in calls[1..].iter().zip(paths) {
        assert_eq!(
            argv(call),
            ["--literal-pathspecs", "ls-tree", "C", "--", path]
        );
        assert_eq!(call.env_remove, LITERAL_ENV);
    }
}

#[test]
fn an_absent_protected_path_is_a_tombstone_not_an_error() {
    let git = FakeGit::new();
    git.push(ok("build.sh\0"));
    git.push(ok(""));
    let manifest = fg::compute_review_content_manifest_implementation_stage_commit(
        &git,
        Path::new(ROOT),
        "BASE",
        "C",
        &class(),
    )
    .unwrap();
    assert_eq!(
        manifest,
        [json!({"path": "build.sh", "exists": false, "mode": null, "blob": null})]
    );
}

#[test]
fn the_id_resolves_the_base_then_the_commit_before_the_diff() {
    // workflow_fingerprint.py:2072-2118
    let git = FakeGit::new();
    let (b, c) = ("b".repeat(40), "c".repeat(40));
    git.push(ok(&format!("{b}\n")));
    git.push(ok(&format!("{c}\n")));
    git.push(ok("build.sh\0"));
    git.push(ok(&tree_line("build.sh")));
    let mut cls = class();
    cls.protected_paths = dict(&[(json!("build.sh"), "b")]);
    let (digest, projection) = fg::compute_review_content_id_implementation_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!("v0"),
        &json!("HEAD"),
        "process",
        "wi",
        &cls,
    )
    .unwrap();
    assert_eq!(digest.len(), 64);
    assert_eq!(projection["base_commit"], json!(b));
    assert_eq!(projection["protected_paths"], json!(["build.sh"]));
    assert_eq!(projection["protected_prefixes"], json!(["src/"]));
    assert_eq!(projection["reviewed_implementation_head"], Value::Null);
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["rev-parse", "--verify", "v0^{commit}"]);
    assert_eq!(argv(&calls[1]), ["rev-parse", "--verify", "HEAD^{commit}"]);
    assert_eq!(
        argv(&calls[2]),
        ["diff", "--name-only", "-z", b.as_str(), c.as_str()]
    );
    assert_eq!(
        argv(&calls[3]),
        [
            "--literal-pathspecs",
            "ls-tree",
            c.as_str(),
            "--",
            "build.sh"
        ]
    );
    assert_eq!(calls.len(), 4);
}

#[test]
fn the_projection_is_sorted_after_the_manifest_so_a_mixed_key_error_follows_every_git_call() {
    // `sorted(protected_paths)` of a str and an int key (a list-of-pairs declaration)
    let git = FakeGit::new();
    let (b, c) = ("b".repeat(40), "c".repeat(40));
    git.push(ok(&format!("{b}\n")));
    git.push(ok(&format!("{c}\n")));
    git.push(ok(""));
    let e = fg::compute_review_content_id_implementation_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!("v0"),
        &json!("HEAD"),
        "process",
        "wi",
        &class(),
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "TypeError");
    assert_eq!(
        e.message(),
        "'<' not supported between instances of 'int' and 'str'"
    );
    assert_eq!(git.calls().len(), 3);
}

#[test]
fn the_id_validates_before_any_git_call_and_names_the_work_item_in_an_unclassified_error() {
    let git = FakeGit::new();
    let bad = fg::compute_review_content_id_implementation_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!("v0"),
        &json!("HEAD"),
        "process",
        "BAD ID",
        &class(),
    )
    .unwrap_err();
    assert_eq!(bad.class_name(), "InvalidWorkItemIdError");
    let bad = fg::compute_review_content_id_implementation_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!("v0"),
        &json!("HEAD"),
        "weird",
        "wi",
        &class(),
    )
    .unwrap_err();
    assert_eq!(bad.class_name(), "InvalidWorkItemTypeError");
    assert!(git.calls().is_empty());
    let (b, c) = ("b".repeat(40), "c".repeat(40));
    git.push(ok(&format!("{b}\n")));
    git.push(ok(&format!("{c}\n")));
    git.push(ok("stray.txt\0"));
    let e = fg::compute_review_content_id_implementation_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!("v0"),
        &json!("HEAD"),
        "process",
        "wi",
        &class(),
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "UnclassifiedPathError");
    assert!(
        e.message()
            .contains("of work item wi, docs/ai-workflow/registry/wi-artifacts.json."),
        "{}",
        e.message()
    );
}

#[test]
fn the_work_item_id_is_validated_before_the_type() {
    // workflow_fingerprint.py:2072: validate_work_item_id, then validate_work_item_type
    let git = FakeGit::new();
    let e = fg::compute_review_content_id_implementation_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!("v0"),
        &json!("HEAD"),
        "weird",
        "BAD ID",
        &class(),
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "InvalidWorkItemIdError");
    assert!(git.calls().is_empty());
}
