//! Slice P5a of the protocol port: the parts of `workflow_protocol_test.py` that need only
//! `next-action` at the rows this slice ports. `TestNeverWrites` (its `next-action` half; the
//! `reconcile` half and its `REVISING_PLAN` state wait for slices P6 and P5b-2),
//! `TestUnaware1_1Consumer.test_a_legacy_ready_item_stalls_and_the_retirement_is_unknown_to_it`
//! (the other two tests of the class need rows 38c (P5f) and the schema), and
//! `TestDeclaredCalls` (every call a P5a row reaches is declared; an undeclared one is refused).
//! `TestUnawareConsumer` needs rows 14a, 38d, 38e and 38h: its row 14a part is slice P5c's parity
//! cases (`protocol-p5c-decide-pair-approval-*-default-policy`), the rest waits for slice P5f.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use workflow_core::clock::SystemClock;
use workflow_core::forge::SystemEnviron;
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::protocol_catalogue::{ACTION_IDS, CONDITION_CALLS};
use workflow_core::protocol_cli::{main as protocol_main, ProtocolCliSeams};
use workflow_core::protocol_next::{
    condition_function_module, evaluate_catalogue, Context, NextActionEnv, Stop,
};
use workflow_core::temp::SystemTempRoot;

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const CONFIG: &str = "docs/ai-workflow/WORKFLOW_CONFIG.json";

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

fn item(phase: &str, gv: &str) -> Value {
    json!({"work_item_type": "process", "work_item_kind": "process", "work_item_id": "wi",
           "parent_work_item_id": null, "governing_workflow_version": gv, "phase": phase,
           "checkpoints": {}, "plan_review_stages": null, "plan_revision": 1, "state_revision": 1,
           "base_commit": "0".repeat(40)})
}

/// A repository with one commit and the state (`wi` at `(phase, gv)`, active) beside it.
fn repo(tag: &str, phase: &str, gv: &str) -> (TestDir, PathBuf) {
    let dir = std::env::temp_dir().join(format!("wc-p5a-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TestDir(dir);
    let root = std::fs::canonicalize(&dir.0).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    write(&root, "README.md", "base\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "c0"]);
    let state = json!({"schema_version": 1, "active_work_item_id": "wi",
                       "work_items": {"wi": item(phase, gv)}});
    write(
        &root,
        STATE,
        &format!("{}\n", serde_json::to_string_pretty(&state).unwrap()),
    );
    (dir, root)
}

fn next_action(root: &Path, extra: &[&str]) -> (Value, i32) {
    let git = SystemGit::default();
    let seams = ProtocolCliSeams {
        git: &git,
        temp: &SystemTempRoot,
        ids: &SystemIds,
        clock: &SystemClock,
        environ: &SystemEnviron,
    };
    let mut argv: Vec<String> = vec![
        "--repo-root".into(),
        root.to_string_lossy().into(),
        "next-action".into(),
    ];
    argv.extend(extra.iter().map(|s| (*s).to_owned()));
    let out = protocol_main(&seams, &argv, Some(root));
    (serde_json::from_str(&out.stdout).unwrap(), out.status)
}

/// `TestNeverWrites` (the `next-action` half): the state's bytes and mtime and the worktree's
/// `git status --porcelain --ignored` are the same after a decision, at every kind of P5a row.
#[test]
fn next_action_leaves_the_state_and_the_worktree_untouched() {
    for (tag, phase, gv, marker, row) in [
        ("planning", "PLANNING", "2.2", false, "7"),
        ("rejected", "AWAITING_EXTERNAL_PLAN_REVIEW", "1", true, "6"),
        ("legacy", "LEGACY_READY", "2.1", false, "3"),
    ] {
        let (_dir, root) = repo(&format!("never-writes-{tag}"), phase, gv);
        if marker {
            write(&root, ".ai-review/wi/REJECTED", "withdrawn\n");
        }
        let state_path = root.join(STATE);
        let before = (
            std::fs::read(&state_path).unwrap(),
            std::fs::metadata(&state_path).unwrap().modified().unwrap(),
        );
        let status_before = git(&root, &["status", "--porcelain", "--ignored"]);
        let (body, status) = next_action(&root, &[]);
        assert_eq!(status, 0, "{body}");
        assert_eq!(body["result"]["row"], row);
        let after = (
            std::fs::read(&state_path).unwrap(),
            std::fs::metadata(&state_path).unwrap().modified().unwrap(),
        );
        assert_eq!(after, before, "{tag}");
        assert_eq!(
            git(&root, &["status", "--porcelain", "--ignored"]),
            status_before
        );
    }
    // the no-item rows read the config and git, and write nothing either
    let (_dir, root) = repo("never-writes-no-item", "PLANNING", "2.2");
    write(
        &root,
        STATE,
        "{\"schema_version\": 1, \"active_work_item_id\": null, \"work_items\": {}}\n",
    );
    write(
        &root,
        CONFIG,
        "{\"schema_version\": 1, \"default_workflow_version\": \"2.2\", \"supported_versions\": [\"2.2\"]}",
    );
    let status_before = git(&root, &["status", "--porcelain", "--ignored"]);
    let (body, _) = next_action(&root, &[]);
    assert_eq!(body["result"]["row"], "1");
    assert_eq!(
        git(&root, &["status", "--porcelain", "--ignored"]),
        status_before
    );
}

/// `TestUnaware1_1Consumer.consumer_1_1`: an unknown action id is `blocked` (obligation 3), an
/// automatic decision runs (obligation 5), anything else stalls.
fn consumer_1_1(action: &Value, disposition: &str) -> &'static str {
    const NEW_1_2_ACTION_IDS: [&str; 2] = ["legacy.retire", "implementation.resume"];
    if let Some(id) = action.get("id").and_then(Value::as_str) {
        if !ACTION_IDS.contains(&id) || NEW_1_2_ACTION_IDS.contains(&id) {
            return "blocked";
        }
    }
    if disposition == "automatic" {
        "run"
    } else {
        "stalled"
    }
}

#[test]
fn a_legacy_ready_item_stalls_and_the_retirement_is_unknown_to_a_1_1_consumer() {
    for gv in ["1", "2.1", "2.2"] {
        let (_dir, root) = repo(&format!("unaware-{gv}"), "LEGACY_READY", gv);
        let (body, status) = next_action(&root, &["--work-item", "wi"]);
        assert_eq!(status, 0);
        let decision = &body["result"];
        assert_eq!(
            consumer_1_1(
                &decision["action"],
                decision["disposition"].as_str().unwrap()
            ),
            "stalled"
        );
        let alternatives = decision["alternatives"].as_array().unwrap();
        assert!(!alternatives.is_empty());
        for alternative in alternatives {
            assert_eq!(alternative["id"], "legacy.retire");
            assert_eq!(consumer_1_1(alternative, "blocked"), "blocked");
        }
    }
    assert_eq!(
        consumer_1_1(&json!({"id": "legacy.retire"}), "automatic"),
        "blocked"
    );
}

/// `TestDeclaredCalls`: every call a P5a row reaches is declared by its row; an undeclared call is
/// `AssertionError`.
#[test]
fn every_reached_call_is_declared_and_an_undeclared_one_is_refused() {
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = NextActionEnv::new(&git, &temp);
    for (tag, phase, gv) in [
        ("planning", "PLANNING", "2.2"),
        ("ready", "AWAITING_PLAN_APPROVAL", "2.1"),
        ("v1", "AWAITING_EXTERNAL_PLAN_REVIEW", "1"),
    ] {
        let (_dir, root) = repo(&format!("declared-{tag}"), phase, gv);
        write(&root, ".ai-review/wi/REJECTED", "x\n");
        let state: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join(STATE)).unwrap()).unwrap();
        let (_decision, ctx) = evaluate_catalogue(env, &root, &state, Some("wi")).unwrap();
        assert!(!ctx.reached.is_empty());
        for (row, function) in &ctx.reached {
            let (_, calls) = CONDITION_CALLS.iter().find(|(id, _)| id == row).unwrap();
            assert!(
                calls.iter().any(|c| c.function == function),
                "{row} {function}"
            );
        }
    }
    let state = json!({"work_items": {"wi": item("PLANNING", "2.2")}});
    let root = Path::new(".");
    let mut ctx = Context::new(env, root, &state, Some("wi")).unwrap();
    ctx.row_id = Some("7".into());
    match ctx.call("load_config", None, |_| Ok(Value::Null)) {
        Err(Stop::Raised(e)) => {
            assert_eq!(e.class_name(), "AssertionError");
            assert_eq!(
                e.message(),
                "catalogue row 7 calls load_config, which its CONDITION_CALLS entry does not declare"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(ctx.reached.is_empty());
}

/// Every function `CONDITION_CALLS` names resolves on a module (`_fn`); the parity case
/// `protocol-p5a-modules-table` holds the modules to Python's table.
#[test]
fn every_condition_function_has_a_module() {
    for (_, calls) in CONDITION_CALLS {
        for call in *calls {
            assert!(
                condition_function_module(call.function).is_some(),
                "{}",
                call.function
            );
        }
    }
    assert_eq!(condition_function_module("load_config "), None);
}

/// The two guards' `None`: Python goes on to the next row. Row 5's is visible at `PLANNING` and
/// `AMENDING_PLAN` on "2.1"/"2.2", where row 7 answers; row 6's only past a later slice's row, so
/// no parity case shows it and the predicates are called directly (`protocol_next_boundary.rs`
/// pins every pair).
#[test]
fn rows_5_and_6_pass_when_their_guards_pass() {
    use workflow_core::protocol_rows::row_predicate;
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = NextActionEnv::new(&git, &temp);
    let (_dir, root) = repo("guards-pass", "REVISING_PLAN", "2.2");
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(root.join(STATE)).unwrap()).unwrap();
    let mut ctx = Context::new(env, &root, &state, Some("wi")).unwrap();
    for row in ["5", "6"] {
        ctx.row_id = Some(row.into());
        let predicate = row_predicate(row).unwrap();
        assert_eq!(predicate(&mut ctx).unwrap(), None, "row {row}");
    }
    assert_eq!(
        ctx.memo_value("plan_review_publication_status", None)["status"],
        "LEGACY_UNMARKED"
    );
    // the evaluation then reaches row 7a, a row of slice P5b-2
    let e = evaluate_catalogue(env, &root, &state, Some("wi"))
        .err()
        .unwrap();
    assert_eq!(e.class_name(), "NotImplementedError");
    assert_eq!(
        e.message(),
        "workflow_protocol._row_7a is not ported (step 6, slice P5b-2)"
    );
}

/// Slice P5c's accessors with no item: Python hands `resolve_feedback_dir` and
/// `resolve_bundle_dir` the `None` id, and `validate_work_item_id` refuses it. Inside `fb()`'s
/// call that is `_ConditionRefused` (rows 11 and 11a declare no class for the parser); in
/// `generation_refuses`, which resolves the bundle directory outside any call, the
/// `InvalidWorkItemIdError` itself. No row reaches either without an item (rows 10 to 16 are item
/// rows), so no parity case shows it and the accessors are called directly.
#[test]
fn the_p5c_accessors_refuse_a_missing_item_id_as_python_does() {
    let git = SystemGit::default();
    let temp = SystemTempRoot;
    let env = NextActionEnv::new(&git, &temp);
    let state = json!({"work_items": {}});
    let mut ctx = Context::new(env, Path::new("."), &state, None).unwrap();
    for row in ["11", "11a"] {
        ctx.row_id = Some(row.into());
        match ctx.fb() {
            Err(Stop::Refused { row_id, exc }) => {
                assert_eq!(row_id, row);
                assert_eq!(exc.class_name(), "InvalidWorkItemIdError");
                assert_eq!(exc.message(), "None");
            }
            other => panic!("{other:?}"),
        }
        match ctx.plan_generation_refuses() {
            Err(Stop::Raised(e)) => {
                assert_eq!(e.class_name(), "InvalidWorkItemIdError");
                assert_eq!(e.message(), "None");
            }
            other => panic!("{:?}", other.map(|_| ())),
        }
    }
    let reached: Vec<(&str, &str)> = ctx
        .reached
        .iter()
        .map(|(row, function)| (row.as_str(), function.as_str()))
        .collect();
    assert_eq!(
        reached,
        [
            ("11", "parse_review_feedback_header"),
            ("11a", "parse_review_feedback_header")
        ]
    );
}
