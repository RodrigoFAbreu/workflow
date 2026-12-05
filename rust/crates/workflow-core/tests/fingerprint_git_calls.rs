//! Step 2c-alpha: the git calls each ported function of `fingerprint_git` makes (argv, environment,
//! working directory, order) and the branches the parity cases cannot reach with a real repository
//! (a success of the strict local-generation check, whose worktree root is the run's own).
//! Each expectation was read from the Python line named next to it.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use workflow_core::fingerprint_git as fg;
use workflow_core::git::{FakeGit, GitCommand, GitOutput, RunFailure};
use workflow_core::pyfmt::ops::PyDict;
use workflow_core::pyfmt::setorder::frozenset_of;

type Answer = Result<GitOutput, RunFailure>;

fn ok(s: &str) -> Answer {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn fail(status: i32) -> Answer {
    Ok(GitOutput::failed(status, b""))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

/// The working directory as bytes: `Path ==` ignores `//` and `.`, the text of a path does not.
fn cwd_bytes(c: &GitCommand) -> Option<&[u8]> {
    c.cwd.as_ref().map(|p| p.as_os_str().as_bytes())
}

const ROOT: &str = "/repo";
const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const ART: &str = "docs/ai-workflow/registry/wi-artifacts.json";

fn state() -> String {
    json!({"work_items": {"wi": {
        "work_item_id": "wi", "work_item_type": "process", "plan_path": "p.md",
        "registry_path": "r.json", "mapping_path": "m.json", "base_commit": "v0"}}})
    .to_string()
}

fn artifacts() -> String {
    json!({"work_item_id": "wi", "plan_stage": {
        "protected_paths": ["p.md", "r.json", "m.json"],
        "excluded_paths": {"docs/ai-workflow/WORKFLOW_STATE.json": "state"},
        "excluded_prefixes": {"docs/ai-workflow/registry/": "declarations"}}})
    .to_string()
}

fn tree_line(path: &str) -> String {
    format!("100644 blob {}\t{path}\n", "a".repeat(40))
}

/// The answers `resolve_plan_stage_metadata(repo, "wi", at_commit="C")` reads, in order.
fn resolve_script(git: &FakeGit) {
    git.push(ok(&state()));
    for p in ["p.md", "r.json", "m.json"] {
        git.push(ok(&tree_line(p)));
    }
    git.push(ok("")); // cat-file -e artifacts
    git.push(ok(r#"{"work_item_id": "wi"}"#)); // registry
    git.push(ok(r#"{"work_item_id": "wi", "plan_revision": 3}"#)); // mapping is read before artifacts
    git.push(ok(&artifacts()));
    git.push(ok("")).push(ok(&artifacts())); // load_plan_stage_classification: exists, read
    git.push(ok(r#"{"plan_revision": 3}"#)); // load_plan_revision: registry
    git.push(ok("# Plan (Revision 3)\n")); // and the plan
}

#[test]
fn resolve_plan_stage_metadata_reads_everything_at_the_commit_in_python_order() {
    // workflow_fingerprint.py:1056-1167
    let git = FakeGit::new();
    resolve_script(&git);
    let m = fg::resolve_plan_stage_metadata(&git, Path::new(ROOT), "wi", Some("C")).unwrap();
    assert_eq!(m.plan_revision, json!(3));
    assert_eq!(m.base_commit, json!("v0"));
    assert_eq!(m.protected_paths.len(), 3);
    let calls = git.calls();
    let shown: Vec<Vec<&str>> = calls.iter().map(argv).collect();
    let tree = |p: &'static str| vec!["--literal-pathspecs", "ls-tree", "C", "--", p];
    let want: Vec<Vec<&str>> = vec![
        vec!["show", "C:docs/ai-workflow/WORKFLOW_STATE.json"],
        tree("p.md"),
        tree("r.json"),
        tree("m.json"),
        vec![
            "cat-file",
            "-e",
            "C:docs/ai-workflow/registry/wi-artifacts.json",
        ],
        vec!["show", "C:r.json"],
        vec!["show", "C:m.json"],
        vec!["show", "C:docs/ai-workflow/registry/wi-artifacts.json"],
        vec![
            "cat-file",
            "-e",
            "C:docs/ai-workflow/registry/wi-artifacts.json",
        ],
        vec!["show", "C:docs/ai-workflow/registry/wi-artifacts.json"],
        vec!["show", "C:r.json"],
        vec!["show", "C:p.md"],
    ];
    assert_eq!(shown, want);
    // the three ls-tree calls drop the conflicting pathspec modes from the environment (line 978)
    for c in &calls[1..4] {
        assert_eq!(
            c.env_remove,
            [
                "GIT_GLOB_PATHSPECS",
                "GIT_NOGLOB_PATHSPECS",
                "GIT_ICASE_PATHSPECS"
            ]
        );
    }
    assert!(calls.iter().all(|c| cwd_bytes(c) == Some(ROOT.as_bytes())));
    assert_eq!(STATE, "docs/ai-workflow/WORKFLOW_STATE.json");
    assert_eq!(ART, "docs/ai-workflow/registry/wi-artifacts.json");
}

#[test]
fn the_commit_source_review_content_id_runs_rev_parse_diff_and_ls_tree() {
    // workflow_fingerprint.py:1787-1818, 1720-1765, 1576-1596, 1654-1666
    let git = FakeGit::new();
    resolve_script(&git);
    let sha = "b".repeat(40);
    git.push(ok(&format!("{sha}\n"))); // rev-parse --verify v0^{commit}
    git.push(ok("p.md\0docs/ai-workflow/WORKFLOW_STATE.json\0")); // diff --name-only -z
    for p in ["m.json", "p.md", "r.json"] {
        git.push(ok(&tree_line(p)));
    }
    let (digest, projection) = fg::compute_review_content_id_plan_stage_at_commit_for_work_item(
        &git,
        Path::new(ROOT),
        "wi",
        "C",
        None,
    )
    .unwrap();
    assert_eq!(digest.len(), 64);
    assert_eq!(projection["base_commit"], json!(sha));
    assert_eq!(projection["plan_revision"], json!(3));
    assert_eq!(
        projection["protected_paths"],
        json!(["m.json", "p.md", "r.json"])
    );
    let calls = git.calls();
    let rest: Vec<Vec<&str>> = calls[12..].iter().map(argv).collect();
    assert_eq!(rest[0], ["rev-parse", "--verify", "v0^{commit}"]);
    assert_eq!(rest[1], ["diff", "--name-only", "-z", sha.as_str(), "C"]);
    // the manifest reads the protected paths in sorted order
    assert_eq!(rest[2][..4], ["--literal-pathspecs", "ls-tree", "C", "--"]);
    assert_eq!(
        rest[2..].iter().map(|a| a[4]).collect::<Vec<_>>(),
        ["m.json", "p.md", "r.json"]
    );
}

#[test]
fn an_explicit_base_replaces_the_declared_one() {
    // workflow_fingerprint.py:1812: `base if base is not None else metadata.base_commit`
    let git = FakeGit::new();
    resolve_script(&git);
    let sha = "c".repeat(40);
    git.push(ok(&format!("{sha}\n"))).push(ok(""));
    for p in ["m.json", "p.md", "r.json"] {
        git.push(ok(&tree_line(p)));
    }
    fg::compute_review_content_id_plan_stage_at_commit_for_work_item(
        &git,
        Path::new(ROOT),
        "wi",
        "C",
        Some("other"),
    )
    .unwrap();
    assert_eq!(
        argv(&git.calls()[12]),
        ["rev-parse", "--verify", "other^{commit}"]
    );
}

#[test]
fn a_base_that_is_not_a_string_is_formatted_the_way_python_formats_it() {
    // `f"{base}^{{commit}}"` and `repr(base)`: an int base is `5^{commit}` and `base 5 does not resolve`
    let git = FakeGit::new();
    git.push(fail(128));
    let class = fg::PlanClassification {
        protected: frozenset_of(&json!([])).unwrap(),
        excluded_paths: PyDict::new(),
        excluded_prefixes: PyDict::new(),
    };
    let err = fg::compute_review_content_id_plan_stage_at_commit(
        &git,
        Path::new(ROOT),
        &json!(5),
        "C",
        "process",
        "wi",
        &json!(3),
        &class,
    )
    .unwrap_err();
    assert_eq!(err.class_name(), "AmbiguousBaseError");
    assert_eq!(
        err.message(),
        "base 5 does not resolve to exactly one commit"
    );
    assert_eq!(
        argv(&git.calls()[0]),
        ["rev-parse", "--verify", "5^{commit}"]
    );
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wc-fgit-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_local_generation_check_passes_when_the_manifest_names_this_root_and_head() {
    // workflow_fingerprint.py:3885-3946: the strict mode accepts exactly one well-formed line of
    // each field, and the comparison reads `git rev-parse --show-toplevel` then `git rev-parse HEAD`
    // (a parity case cannot name the run's own root in a recorded manifest; its writer step does)
    let dir = scratch("gen");
    let head = "d".repeat(40);
    let manifest = dir.join("MANIFEST.md");
    std::fs::write(
        &manifest,
        format!("worktree_root: /w/tree\ngeneration_head: {head}\n"),
    )
    .unwrap();
    let git = FakeGit::new();
    git.push(ok("/w/tree\n")).push(ok(&format!("{head}\n")));
    fg::assert_local_generation_matches(&git, Path::new(ROOT), manifest.to_str().unwrap(), true)
        .unwrap();
    let calls = git.calls();
    assert_eq!(argv(&calls[0]), ["rev-parse", "--show-toplevel"]);
    assert_eq!(argv(&calls[1]), ["rev-parse", "HEAD"]);

    let git = FakeGit::new();
    git.push(ok("/other\n")).push(ok(&format!("{head}\n")));
    let e = fg::assert_local_generation_matches(
        &git,
        Path::new(ROOT),
        manifest.to_str().unwrap(),
        false,
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "WorktreeOrHeadMismatchError");
    assert_eq!(
        e.message(),
        "MANIFEST.md was generated in worktree '/w/tree', this is '/other'"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_strict_mode_checks_the_fields_before_any_git_call() {
    // workflow_fingerprint.py:3935-3944: the occurrence count first, then the grammar
    let dir = scratch("strict");
    let manifest = dir.join("MANIFEST.md");
    let git = FakeGit::new();
    for (text, want) in [
        ("", "must record exactly one worktree_root: line"),
        ("worktree_root: /a\nworktree_root: /b\n", "found 2"),
        (
            "worktree_root: a\n",
            "worktree_root: line is not well-formed",
        ),
        (
            "worktree_root: /a\n",
            "must record exactly one generation_head: line",
        ),
        (
            "worktree_root: /a\ngeneration_head: xx\n",
            "generation_head: line is not well-formed",
        ),
    ] {
        std::fs::write(&manifest, text).unwrap();
        let e = fg::assert_local_generation_matches(
            &git,
            Path::new(ROOT),
            manifest.to_str().unwrap(),
            true,
        )
        .unwrap_err();
        assert_eq!(e.class_name(), "WorktreeOrHeadMismatchError");
        assert!(e.message().contains(want), "{} / {want}", e.message());
    }
    assert!(git.calls().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_consumed_marker_hashes_the_review_with_git_hash_object() {
    // workflow_fingerprint.py:2351-2378: `git hash-object -- <rel>` in the repository root
    let dir = scratch("marker");
    let fb = dir.join(".ai-review/wi/feedback");
    std::fs::create_dir_all(&fb).unwrap();
    std::fs::write(fb.join("FUNCTIONAL_REVIEW.md"), "x").unwrap();
    let blob = "e".repeat(40);
    std::fs::write(fb.join("FUNCTIONAL_REVIEW.consumed"), format!("{blob}\n")).unwrap();
    let git = FakeGit::new();
    git.push(ok(&format!("{blob}\n")));
    // no state file: the layout is the scoped one (resolve_feedback_layout: absent state)
    let e = fg::assert_functional_review_not_already_consumed(&git, &dir, "wi").unwrap_err();
    assert_eq!(e.class_name(), "FunctionalReviewAlreadyAppliedError");
    let c = &git.calls()[0];
    assert_eq!(
        argv(c),
        [
            "hash-object",
            "--",
            ".ai-review/wi/feedback/FUNCTIONAL_REVIEW.md"
        ]
    );
    assert_eq!(cwd_bytes(c), Some(dir.as_os_str().as_bytes()));
    assert!(e.message().contains(&format!("(blob {blob})")));

    // a marker that differs passes
    let git = FakeGit::new();
    git.push(ok(&format!("{}\n", "f".repeat(40))));
    fg::assert_functional_review_not_already_consumed(&git, &dir, "wi").unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tree_ish_value_is_sorted_the_way_python_sorts_the_protected_set() {
    // `sorted(protected)` over ints raises the unorderable pair of CPython's list.sort (set order of
    // 1, None, 3 is None, 1, 3), then `subprocess.run` refuses a non-str argument
    let git = FakeGit::new();
    let set = frozenset_of(&json!([3, null, 1])).unwrap();
    let e = fg::compute_review_content_manifest_plan_stage_commit(&git, Path::new(ROOT), "C", &set)
        .unwrap_err();
    assert_eq!(e.class_name(), "TypeError");
    assert!(e
        .message()
        .starts_with("'<' not supported between instances of"));
    assert!(git.calls().is_empty());

    let set = frozenset_of(&json!([2, 1])).unwrap();
    let e = fg::compute_review_content_manifest_plan_stage_commit(&git, Path::new(ROOT), "C", &set)
        .unwrap_err();
    assert_eq!(
        e.message(),
        "expected str, bytes or os.PathLike object, not int"
    );
}

#[test]
fn the_implementation_loader_exposes_str_keys_for_a_step_5b_caller() {
    // a list of pairs gives non-str keys; `str_keys` is what `path in mapping` can match
    let git = FakeGit::new();
    git.push(ok("")); // cat-file -e
    git.push(ok(&json!({"implementation_stage": {
            "protected_paths": [["a.py", "x"], [1, "y"], [null, "z"]],
            "protected_prefixes": {"src/": "code"},
            "excluded_paths": {"docs/x.md": "d"},
            "excluded_prefixes": [["docs/", "d"]]}})
    .to_string()));
    let c = fg::load_implementation_stage_classification(&git, Path::new(ROOT), ART, Some("C"))
        .unwrap();
    assert_eq!(c.protected_paths.len(), 3);
    assert_eq!(c.protected_paths.str_keys(), ["a.py"]);
    assert_eq!(
        c.protected_paths.keys(),
        [json!("a.py"), json!(1), Value::Null]
    );
    assert_eq!(c.excluded_prefixes.str_keys(), ["docs/"]);
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        [
            "cat-file",
            "-e",
            "C:docs/ai-workflow/registry/wi-artifacts.json"
        ]
    );
    assert_eq!(
        argv(&calls[1]),
        ["show", "C:docs/ai-workflow/registry/wi-artifacts.json"]
    );
}

const LITERAL_ENV: [&str; 3] = [
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

fn head_declaration() -> String {
    json!({"work_item_id": "wi", "plan_stage": {
        "protected_paths": ["p.md", "r.json", "m.json", "gone.md"],
        "excluded_prefixes": {"docs/ai-workflow/registry/": "declarations"}}})
    .to_string()
}

#[test]
fn the_removal_set_reads_the_declaration_at_head_and_snapshots_at_head() {
    // workflow_fingerprint.py:1307-1334: `cat-file -e HEAD:<decl>`, `show HEAD:<decl>`, the same two
    // again through load_plan_stage_classification(at_commit="HEAD"), then `ls-tree HEAD -- <path>`
    let dir = scratch("removal");
    let git = FakeGit::new();
    git.push(ok("")).push(ok(&head_declaration()));
    git.push(ok("")).push(ok(&head_declaration()));
    git.push(ok(&tree_line("gone.md")));
    let current = frozenset_of(&json!(["p.md", "r.json", "m.json"])).unwrap();
    let removals = fg::plan_approval_removal_paths(&git, &dir, ART, &current).unwrap();
    assert_eq!(removals, ["gone.md"]);
    let calls = git.calls();
    let shown: Vec<Vec<&str>> = calls.iter().map(argv).collect();
    let decl = format!("HEAD:{ART}");
    assert_eq!(
        shown,
        vec![
            vec!["cat-file", "-e", decl.as_str()],
            vec!["show", decl.as_str()],
            vec!["cat-file", "-e", decl.as_str()],
            vec!["show", decl.as_str()],
            vec!["--literal-pathspecs", "ls-tree", "HEAD", "--", "gone.md"],
        ]
    );
    assert_eq!(calls[4].env_remove, LITERAL_ENV);
    assert!(calls[..4].iter().all(|c| c.env_remove.is_empty()));
    assert!(calls
        .iter()
        .all(|c| cwd_bytes(c) == Some(dir.as_os_str().as_bytes())));
    // a path still in the worktree is never snapshotted
    std::fs::write(dir.join("gone.md"), "x").unwrap();
    let git = FakeGit::new();
    git.push(ok("")).push(ok(&head_declaration()));
    git.push(ok("")).push(ok(&head_declaration()));
    let removals = fg::plan_approval_removal_paths(&git, &dir, ART, &current).unwrap();
    assert!(removals.is_empty());
    assert_eq!(git.calls().len(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_approval_member_set_runs_ls_files_then_the_head_reads() {
    // workflow_fingerprint.py:1192-1304 with an unchanged declaration: the three `ls-files
    // --error-unmatch` of the worktree resolver, the removal reads at HEAD, then one more
    // `cat-file -e` and `show` at HEAD to compare the declaration with the worktree
    let dir = scratch("approval");
    let put = |rel: &str, text: &str| {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    put(STATE, &state());
    put("r.json", r#"{"work_item_id": "wi", "plan_revision": 3}"#);
    put("m.json", r#"{"work_item_id": "wi"}"#);
    put("p.md", "# Plan (Revision 3)\n");
    put(ART, &artifacts());
    let git = FakeGit::new();
    for _ in 0..3 {
        git.push(ok("p.md\n"));
    }
    git.push(ok("")).push(ok(&artifacts())); // removal: exists, read
    git.push(ok("")).push(ok(&artifacts())); // load_plan_stage_classification at HEAD
    git.push(ok("")).push(ok(&artifacts())); // exists and read again for the comparison
    let plan = fg::resolve_plan_stage_approval_commit_paths(&git, &dir, "wi", STATE).unwrap();
    assert_eq!(plan.artifacts_declaration_path, None);
    assert_eq!(plan.removal_paths, Vec::<String>::new());
    assert_eq!(
        plan.paths,
        [
            json!("p.md"),
            json!("r.json"),
            json!("m.json"),
            json!(STATE)
        ]
    );
    let calls = git.calls();
    let shown: Vec<Vec<&str>> = calls.iter().map(argv).collect();
    let decl = format!("HEAD:{ART}");
    let ls = |p: &'static str| {
        vec![
            "--literal-pathspecs",
            "ls-files",
            "--error-unmatch",
            "--",
            p,
        ]
    };
    assert_eq!(
        shown,
        vec![
            ls("p.md"),
            ls("r.json"),
            ls("m.json"),
            vec!["cat-file", "-e", decl.as_str()],
            vec!["show", decl.as_str()],
            vec!["cat-file", "-e", decl.as_str()],
            vec!["show", decl.as_str()],
            vec!["cat-file", "-e", decl.as_str()],
            vec!["show", decl.as_str()],
        ]
    );
    for c in &calls[..3] {
        assert_eq!(c.env_remove, LITERAL_ENV);
    }
    assert!(calls
        .iter()
        .all(|c| cwd_bytes(c) == Some(dir.as_os_str().as_bytes())));
    let _ = std::fs::remove_dir_all(&dir);
}
