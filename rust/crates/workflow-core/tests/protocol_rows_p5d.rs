//! Slice P5d of the protocol port: the parts of `workflow_protocol_test.py` that need only
//! `next-action` at rows 16a-21, 30a-32, 35a and 36. `TestNeverWrites` (its `next-action` half, at a
//! `"1"` item awaiting its external plan review and at `APPLYING_REVIEW_FEEDBACK`; the `reconcile`
//! half waits for slice P6), and the boundary rows 33, 34 and 35 (slice P5e's `technical_gate`):
//! still `NotImplementedError` naming this slice, reached past row 32. `TestV1PlanRound`,
//! `TestImplementationReviewRowsV1` and `TestApplyingRows` are mirrored by the parity cases `p5d-*`
//! (see `PROTOCOL.md`).

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use workflow_core::clock::SystemClock;
use workflow_core::fingerprint_manifest::compute_bundle_id;
use workflow_core::forge::SystemEnviron;
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::protocol_cli::{main as protocol_main, ProtocolCliSeams};
use workflow_core::protocol_rows::row_predicate;
use workflow_core::temp::SystemTempRoot;

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const C64: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

/// A scratch directory removed on drop, a failed assertion included.
struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@a")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@a")
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A repository with one commit, a work item at `phase`/`gv` (`base_commit` the commit), its
/// bundle at `.ai-review/wi/current/` (a manifest of `stage` stating the directory's own
/// `bundle_id`, no generation lines) and the state beside it. Returns the directory, its root, the
/// base commit and the bundle id.
fn repo(tag: &str, phase: &str, gv: &str, stage: &str) -> (TestDir, PathBuf, String, String) {
    let dir = std::env::temp_dir().join(format!("wc-p5d-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TestDir(dir);
    let root = std::fs::canonicalize(&dir.0).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    write(&root, ".gitignore", ".ai-review/\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "c0"]);
    let base = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let item = json!({"work_item_type": "process", "work_item_kind": "process", "work_item_id": "wi",
                      "parent_work_item_id": null, "governing_workflow_version": gv,
                      "phase": phase, "checkpoints": {}, "plan_review_stages": null,
                      "plan_revision": 1, "state_revision": 1, "base_commit": base,
                      "feedback_layout": "scoped"});
    let state =
        json!({"schema_version": 1, "active_work_item_id": "wi", "work_items": {"wi": item}});
    write(
        &root,
        STATE,
        &format!("{}\n", serde_json::to_string_pretty(&state).unwrap()),
    );
    let bundle = root.join(".ai-review/wi/current");
    write(&bundle, "REVIEW_REQUEST.md", "# Review request\n");
    let manifest = |id: &str| {
        format!(
            "stage: {stage}\nwork_item_id: wi\nbase_commit: {base}\nbundle_id: {id}\n\
             review_content_id: {C64}\n"
        )
    };
    write(&bundle, "MANIFEST.md", &manifest(&"0".repeat(64)));
    let (bid, _) = compute_bundle_id(&bundle, None).unwrap();
    write(&bundle, "MANIFEST.md", &manifest(&bid));
    assert_eq!(compute_bundle_id(&bundle, None).unwrap().0, bid);
    (dir, root, base, bid)
}

fn feedback(root: &Path, status: &str, lines: &[&str]) {
    write(
        root,
        ".ai-review/wi/feedback/REVIEW_FEEDBACK.md",
        &format!(
            "# Review Decision\n\nStatus: {status}\n\n{}\n\n## Blocking findings\n\n- a finding\n",
            lines.join("\n")
        ),
    );
}

fn next_action(root: &Path) -> (Value, i32) {
    let git = SystemGit::default();
    let seams = ProtocolCliSeams {
        git: &git,
        temp: &SystemTempRoot,
        ids: &SystemIds,
        clock: &SystemClock,
        environ: &SystemEnviron,
    };
    let argv: Vec<String> = vec![
        "--repo-root".into(),
        root.to_string_lossy().into(),
        "next-action".into(),
    ];
    let out = protocol_main(&seams, &argv, Some(root));
    (serde_json::from_str(&out.stdout).unwrap(), out.status)
}

/// Runs `next-action` and asserts the state's bytes and mtime and `git status --porcelain
/// --ignored` are the same after it; returns the result.
fn next_action_never_writes(root: &Path) -> Value {
    let state_path = root.join(STATE);
    let stamp = || {
        (
            std::fs::read(&state_path).unwrap(),
            std::fs::metadata(&state_path).unwrap().modified().unwrap(),
        )
    };
    let before = stamp();
    let status_before = git(root, &["status", "--porcelain", "--ignored"]);
    let (body, status) = next_action(root);
    assert_eq!(status, 0, "{body}");
    assert_eq!(stamp(), before);
    assert_eq!(
        git(root, &["status", "--porcelain", "--ignored"]),
        status_before
    );
    body["result"].clone()
}

/// `TestNeverWrites` (the `next-action` half) at a `"1"` item awaiting its external plan review:
/// a current APPROVE with the plan gate reachable is row 19, and nothing is written.
#[test]
fn next_action_at_the_v1_plan_review_leaves_the_state_and_the_worktree_untouched() {
    let (_dir, root, base, bid) = repo(
        "never-writes-plan",
        "AWAITING_EXTERNAL_PLAN_REVIEW",
        "1",
        "plan",
    );
    feedback(
        &root,
        "APPROVE",
        &[
            &format!("Reviewed bundle ID: {bid}"),
            &format!("Reviewed base commit: {base}"),
            "Work item: wi",
        ],
    );
    let result = next_action_never_writes(&root);
    assert_eq!(result["row"], "19", "{result}");
    assert_eq!(result["action"]["id"], "plan.approve");
    assert_eq!(result["action"]["worker"]["user_only"], true);
}

/// `TestNeverWrites` (the `next-action` half) at `APPLYING_REVIEW_FEEDBACK`: a content-bound REVISE
/// is row 36, and nothing is written.
#[test]
fn next_action_at_applying_review_feedback_leaves_the_state_and_the_worktree_untouched() {
    let (_dir, root, _, _) = repo(
        "never-writes-apply",
        "APPLYING_REVIEW_FEEDBACK",
        "2.2",
        "implementation",
    );
    feedback(&root, "REVISE", &[&format!("review_content_id: {C64}")]);
    let result = next_action_never_writes(&root);
    assert_eq!(result["row"], "36", "{result}");
    assert_eq!(result["action"]["id"], "implementation.apply_review");
}

/// Rows 33, 34 and 35 read slice P5e's `technical_gate`: they stay pending, naming this slice.
#[test]
fn rows_33_to_35_are_pending_naming_this_slice() {
    for row in ["33", "34", "35"] {
        let Err(e) = row_predicate(row) else {
            panic!("row {row} is pending")
        };
        assert_eq!(e.class_name(), "NotImplementedError");
        assert_eq!(
            e.message(),
            format!("workflow_protocol._row_{row} is not ported (step 6, slice P5d)")
        );
    }
}

/// Past row 32 (a stale APPROVE: no row of 30a-32 matches), `next-action` stops at row 33 with the
/// registry's `NotImplementedError` (an `internal_error`), never with a decision.
#[test]
fn past_row_32_next_action_stops_at_row_33() {
    for gv in ["1", "2.1"] {
        let (_dir, root, base, _) = repo(
            &format!("boundary-{gv}"),
            "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
            gv,
            "implementation",
        );
        feedback(
            &root,
            "APPROVE",
            &[
                &format!("Reviewed bundle ID: {}", "f".repeat(64)),
                &format!("Reviewed base commit: {base}"),
                "Work item: wi",
            ],
        );
        let (body, status) = next_action(&root);
        assert_eq!(status, 1, "{body}");
        assert_eq!(body["error"]["code"], "internal_error", "{body}");
        assert_eq!(
            body["error"]["message"],
            "NotImplementedError: workflow_protocol._row_33 is not ported (step 6, slice P5d)"
        );
    }
}
