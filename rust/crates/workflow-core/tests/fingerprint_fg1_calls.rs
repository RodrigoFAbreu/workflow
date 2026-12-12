//! Slice FG1: what a recorded parity case cannot show directly. The git calls of the plan-stage
//! `MANIFEST.md` writer, in order (the first id at the resolved base, the root and `HEAD` after it,
//! the recompute at the base as the caller gave it), the temporary file a failed replace leaves
//! behind under the caller's pid, the manifest text over values a declaration can hold, and the
//! first-seen order of the consumed ids. Each expectation was read from the Python line named next
//! to it (`scripts/workflow_fingerprint.py`, Workflow 2.29.22). Every scratch repository sets its
//! own identity, so the tests need no global git configuration.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde_json::{json, Value};
use workflow_core::fingerprint_finalize as ff;
use workflow_core::fingerprint_git::PlanClassification;
use workflow_core::fingerprint_worktree as fw;
use workflow_core::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use workflow_core::pyfmt::ops::PyDict;
use workflow_core::pyfmt::setorder::frozenset_of;

struct Recording {
    inner: SystemGit,
    calls: Mutex<Vec<Vec<String>>>,
}

impl GitRunner for Recording {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        self.calls.lock().unwrap().push(cmd.args.clone());
        self.inner.run(cmd)
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("fg1-calls")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A repository with `v0` (a README) and a later commit adding the protected `docs/plan.md`, and
/// an untracked bundle under `.b/current` whose `REVIEW_REQUEST.md` states the plan-stage id.
fn fixture(name: &str) -> (PathBuf, PlanClassification, String) {
    let root = scratch(name);
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "T"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    std::fs::write(root.join("README.md"), "base\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "c0"]);
    git(&root, &["tag", "v0"]);
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/plan.md"), "# Plan (Revision 1)\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "c1"]);
    let class = PlanClassification {
        protected: frozenset_of(&json!(["docs/plan.md"])).unwrap(),
        excluded_paths: PyDict::of(&json!({})).unwrap(),
        excluded_prefixes: PyDict::of(&json!({".b/": "bundles"})).unwrap(),
    };
    let bundle = root.join(".b/current");
    std::fs::create_dir_all(&bundle).unwrap();
    let (digest, _) = fw::compute_review_content_id_plan_stage(
        &SystemGit::default(),
        &root,
        &json!("v0"),
        "process",
        "wi",
        &json!(1),
        &class,
    )
    .unwrap();
    std::fs::write(
        bundle.join("REVIEW_REQUEST.md"),
        format!("review_content_id: {digest}\n"),
    )
    .unwrap();
    (root, class, digest)
}

#[test]
fn the_plan_writer_resolves_first_reads_root_and_head_then_recomputes_at_the_given_base() {
    // workflow_fingerprint.py:4927 (resolve_base), 4939-4944 (the id at base_full), 4950
    // (current_worktree_root_and_head), 4978-4982 (the recompute at `base`, not `base_full`)
    let (root, class, digest) = fixture("order");
    let git = Recording {
        inner: SystemGit::default(),
        calls: Mutex::new(Vec::new()),
    };
    let (id, _bundle_id) = ff::write_manifest_with_verified_identifiers(
        &git,
        &root,
        &root.join(".b/current"),
        &json!("v0"),
        "process",
        "wi",
        &json!(1),
        &class,
        false,
        None,
        4242,
    )
    .unwrap();
    assert_eq!(id, digest);
    let calls = git.calls.lock().unwrap().clone();
    let sha = git_sha(&root, "v0");
    let resolves: Vec<(usize, &str)> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.first().map(String::as_str) == Some("rev-parse")
                && c.get(1).map(String::as_str) == Some("--verify")
        })
        .map(|(i, c)| (i, c.last().unwrap().as_str()))
        .collect();
    let toplevel = calls
        .iter()
        .position(|c| c == &["rev-parse", "--show-toplevel"])
        .expect("the root is read");
    assert_eq!(calls[toplevel + 1], ["rev-parse", "HEAD"]);
    assert_eq!(resolves[0], (0, "v0^{commit}"), "the caller's base, first");
    assert_eq!(
        resolves[1].1,
        format!("{sha}^{{commit}}"),
        "the first id runs at base_full"
    );
    assert!(resolves[1].0 < toplevel);
    let last = resolves.last().unwrap();
    assert!(last.0 > toplevel);
    assert_eq!(
        last.1, "v0^{commit}",
        "the recompute runs at the base as given"
    );
    assert!(root.join(".b/current/MANIFEST.md").is_file());
    assert!(!root.join(".b/current/.MANIFEST.md.tmp-4242").exists());
}

fn git_sha(root: &Path, rev: &str) -> String {
    git(root, &["rev-parse", rev])
}

#[test]
fn a_failed_replace_leaves_the_temporary_manifest_named_by_the_pid() {
    // workflow_fingerprint.py:4987-4988: write the temp file, then os.replace
    let (root, class, _digest) = fixture("replace");
    std::fs::create_dir_all(root.join(".b/current/MANIFEST.md")).unwrap();
    std::fs::write(root.join(".b/current/MANIFEST.md/x"), "x\n").unwrap();
    let err = ff::write_manifest_with_verified_identifiers(
        &SystemGit::default(),
        &root,
        &root.join(".b/current"),
        &json!("v0"),
        "process",
        "wi",
        &json!(1),
        &class,
        false,
        None,
        77,
    )
    .unwrap_err();
    assert_eq!(err.class_name(), "IsADirectoryError");
    assert!(
        err.message().ends_with("/.b/current/MANIFEST.md'"),
        "{}",
        err.message()
    );
    let left = std::fs::read_to_string(root.join(".b/current/.MANIFEST.md.tmp-77")).unwrap();
    assert!(left.starts_with("# Bundle Manifest\n\nstage: plan\nbundle_id: "));
}

#[test]
fn the_plan_manifest_prints_declared_values_as_str_prints_them() {
    // workflow_fingerprint.py:4661-4692: f-strings over the sorted items; `(none)` only for the
    // prefixes, nothing at all for empty exact-match exclusions
    let class = PlanClassification {
        protected: frozenset_of(&json!(["b.md", "a.md"])).unwrap(),
        excluded_paths: PyDict::of(&json!([[2, null], [1, [1, "x"]]])).unwrap(),
        excluded_prefixes: PyDict::of(&json!({})).unwrap(),
    };
    let text = ff::render_plan_manifest(
        &"c".repeat(64),
        &class,
        None,
        "wi",
        "process",
        &Value::Bool(true),
        "s",
        "/r",
        "h",
    )
    .unwrap();
    assert_eq!(
        text,
        format!(
            "# Bundle Manifest\n\nstage: plan\nreview_content_id: {}\nwork_item_id: wi\n\
             work_item_type: process\nplan_revision: True\nbase_commit: s\nworktree_root: /r\n\
             generation_head: h\n\n## Protected paths\n- a.md\n- b.md\n\n\
             ## Excluded paths (exact match)\n- `1` \u{2014} [1, 'x']\n- `2` \u{2014} None\n\n\
             ## Excluded prefixes (directories)\n(none)\n",
            "c".repeat(64)
        )
    );
    let none = ff::render_plan_manifest(
        "d",
        &PlanClassification {
            protected: frozenset_of(&json!([])).unwrap(),
            excluded_paths: PyDict::of(&json!({})).unwrap(),
            excluded_prefixes: PyDict::of(&json!({"p/": "r"})).unwrap(),
        },
        Some("b"),
        "wi",
        "product",
        &Value::Null,
        "s",
        "/r",
        "h",
    )
    .unwrap();
    assert!(none.contains("bundle_id: b\nreview_content_id: d\n"));
    assert!(!none.contains("plan_revision"));
    assert!(none.ends_with("## Protected paths\n\n## Excluded paths (exact match)\n\n## Excluded prefixes (directories)\n- `p/` \u{2014} r\n"));
}

#[test]
fn consumed_ids_keep_the_first_seen_order_once_each() {
    // workflow_fingerprint.py:3248-3252: a set; the port lists it in first-seen order
    let root = scratch("consumed");
    std::fs::create_dir_all(root.join("docs/ai-workflow")).unwrap();
    std::fs::write(
        root.join("docs/ai-workflow/WORKFLOW_STATE.json"),
        r#"{"work_items": {"wi": {"consumed_plan_review_content_ids": ["b", 1, "a", "b"],
            "plan_review_binding": {"consumed": {"review_content_id": "a"}}}}}"#,
    )
    .unwrap();
    let got = ff::consumed_plan_review_content_ids_of(&SystemGit::default(), &root, "wi").unwrap();
    assert_eq!(got, ["b", "a"]);
}
