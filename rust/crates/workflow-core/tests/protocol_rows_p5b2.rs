//! Slice P5b-2 of the protocol port: the parts of `workflow_protocol_test.py` that need only
//! `next-action` at the `REVISING_PLAN` rows 7a, 8, 8a and 9. `TestNeverWrites` (its `next-action`
//! half, over the class's own `REVISING_PLAN` state with a content-bound REVISE; the `reconcile` half
//! waits for slice P6), and the rows' answers past the first match through `Context` directly (the
//! parity cases `p5b2-steps-*` hold them to Python). `TestRevisingPlanRows` and the plan half of
//! `TestIngestToApplyRouting` are mirrored by the parity cases `p5b2-*` (see `docs/protocol/p5b2.md`).

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use workflow_core::clock::SystemClock;
use workflow_core::fingerprint_manifest::compute_bundle_id;
use workflow_core::forge::SystemEnviron;
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::protocol_cli::{main as protocol_main, ProtocolCliSeams};
use workflow_core::protocol_next::{Context, NextActionEnv};
use workflow_core::protocol_rows::row_predicate;
use workflow_core::protocol_rows_p5b2::apply_plan_round;
use workflow_core::temp::SystemTempRoot;

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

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

/// A repository with one commit, a `REVISING_PLAN` item whose consumed content is `A` (no registry:
/// `NEEDS_EDIT`), its plan bundle (a manifest stating the directory's own `bundle_id`) and the
/// state beside it. Returns the directory, its root and the bundle id.
fn repo(tag: &str, gv: &str) -> (TestDir, PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("wc-p5b2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TestDir(dir);
    let root = std::fs::canonicalize(&dir.0).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    write(&root, ".gitignore", ".ai-review/\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "c0"]);
    let item = json!({"work_item_type": "process", "work_item_kind": "process", "work_item_id": "wi",
                      "parent_work_item_id": null, "governing_workflow_version": gv,
                      "phase": "REVISING_PLAN", "checkpoints": {}, "plan_review_stages": null,
                      "plan_revision": 1, "state_revision": 1, "base_commit": "0".repeat(40),
                      "feedback_layout": "scoped",
                      "plan_review_binding": {"status": "CONSUMED", "at": "t0", "published": null,
                                              "bound": null,
                                              "consumed": {"review_content_id": A, "plan_revision": 1,
                                                           "legacy": false}}});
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
            "stage: plan\nwork_item_id: wi\nbase_commit: {}\nplan_revision: 1\nbundle_id: {id}\n\
             review_content_id: {A}\n",
            "0".repeat(40)
        )
    };
    write(&bundle, "MANIFEST.md", &manifest(&"0".repeat(64)));
    let (bid, _) = compute_bundle_id(&bundle, None).unwrap();
    write(&bundle, "MANIFEST.md", &manifest(&bid));
    assert_eq!(compute_bundle_id(&bundle, None).unwrap().0, bid);
    (dir, root, bid)
}

fn feedback(root: &Path, text: &str) {
    write(root, ".ai-review/wi/feedback/REVIEW_FEEDBACK.md", text);
}

fn verdict(lines: &[&str]) -> String {
    format!(
        "# Review Decision\n\nStatus: REVISE\n\n{}\n\n## Blocking findings\n\n- a finding\n",
        lines.join("\n")
    )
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

/// `TestNeverWrites` (the `next-action` half, its `REVISING_PLAN` state with a REVISE of the
/// consumed content): the state's bytes and mtime and `git status --porcelain --ignored` are the same
/// after the decision (row 8, the content binding).
#[test]
fn next_action_at_revising_plan_leaves_the_state_and_the_worktree_untouched() {
    for gv in ["2.1", "2.2"] {
        let (_dir, root, _) = repo(&format!("never-writes-{gv}"), gv);
        feedback(
            &root,
            &verdict(&["Work item: wi", &format!("review_content_id: {A}")]),
        );
        let state_path = root.join(STATE);
        let before = (
            std::fs::read(&state_path).unwrap(),
            std::fs::metadata(&state_path).unwrap().modified().unwrap(),
        );
        let status_before = git(&root, &["status", "--porcelain", "--ignored"]);
        let (body, status) = next_action(&root);
        assert_eq!(status, 0, "{body}");
        assert_eq!(body["result"]["row"], "8", "{body}");
        assert_eq!(body["result"]["action"]["id"], "plan.apply_review");
        assert_eq!(
            body["result"]["reason"]["text"],
            "the REVISE binds by content"
        );
        let after = (
            std::fs::read(&state_path).unwrap(),
            std::fs::metadata(&state_path).unwrap().modified().unwrap(),
        );
        assert_eq!(after, before, "{gv}");
        assert_eq!(
            git(&root, &["status", "--porcelain", "--ignored"]),
            status_before
        );
    }
}

/// Each row's own answer over one context, past the first match: an unbindable REVISE (no review
/// content id, no bundle fields, the item named) is row 8a's, whatever rows 7a and 8 say first,
/// and the binding error keeps the attributes row 8a reads.
#[test]
fn every_row_answers_over_one_context() {
    let (_dir, root, bid) = repo("rows", "2.2");
    feedback(&root, &verdict(&["Work item: wi"]));
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = NextActionEnv::new(&git, &temp);
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join(STATE)).unwrap()).unwrap();
    let mut ctx = Context::new(env, &root, &state, Some("wi")).unwrap();
    let mut answers = Vec::new();
    for row in ["7a", "8", "8a", "9"] {
        ctx.row_id = Some(row.into());
        let m = row_predicate(row).unwrap()(&mut ctx).unwrap();
        answers.push(m.map(|m| m.code));
    }
    assert_eq!(
        answers,
        [
            None,
            None,
            Some(json!("review_feedback_unbound")),
            Some(json!("plan_needs_authoring"))
        ]
    );
    // one read of each condition function, reused by the later rows
    assert_eq!(ctx.reached.len(), 3 * 4);
    ctx.row_id = Some("8a".into());
    let round = apply_plan_round(&mut ctx).unwrap();
    assert_eq!(round.mode, "bundle");
    let binding = round.binding.unwrap();
    assert_eq!(binding.kind, Some("guard"));
    let error = binding.error.unwrap();
    assert_eq!(error.class_name(), "MissingFeedbackBindingFieldError");
    assert!(matches!(
        error.attr("binding"),
        Some(workflow_core::errors::Attr::Str(s)) if s == "bundle"
    ));
    assert!(matches!(
        error.attr("bundle_id"),
        Some(workflow_core::errors::Attr::OptStr(Some(s))) if *s == bid
    ));
    // at row 7a the same error is an acceptance: no match there
    ctx.row_id = Some("7a".into());
    assert_eq!(
        apply_plan_round(&mut ctx).unwrap().binding.unwrap().kind,
        Some("acceptance")
    );
}

/// No feedback file: `fb` answers no text and nothing present, and row 9 decides.
#[test]
fn without_feedback_the_round_is_empty_and_row_9_decides() {
    let (_dir, root, _) = repo("no-feedback", "2.1");
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = NextActionEnv::new(&git, &temp);
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join(STATE)).unwrap()).unwrap();
    let mut ctx = Context::new(env, &root, &state, Some("wi")).unwrap();
    ctx.row_id = Some("7a".into());
    let fb = ctx.fb().unwrap();
    assert_eq!(
        fb,
        json!({"path": ".ai-review/wi/feedback/REVIEW_FEEDBACK.md", "text": null, "fields": {},
               "present": false})
    );
    let round = apply_plan_round(&mut ctx).unwrap();
    assert!(round.mode.is_null() && round.binding.is_none());
    let (body, _) = next_action(&root);
    assert_eq!(body["result"]["row"], "9");
}
