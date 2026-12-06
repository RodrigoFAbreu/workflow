//! Step 5g, part 2: the two failures the parity harness cannot set up. The second `git show` of
//! `verify_plan_approval_commit` failing after the first succeeded (a concurrent change of the
//! object store), and a witness rollback of `request_plan_amendment_transaction` failing after
//! the state publish failed (both publishes stage in directories the harness cannot fail apart).
//!
//! The lock primitives are process-wide, so the tests of this file run one at a time.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};
use workflow_core::gate_policy_history::{Gp, GpCache};
use workflow_core::git::{FakeGit, GitOutput, SystemGit};
use workflow_core::git_transitions_5g2 as g;
use workflow_core::temp::{FixedRootTemp, TempRoot};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn a_failed_second_show_is_the_missing_record_naming_the_called_process_error() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeGit::new();
    fake.push(Ok(GitOutput::ok(b"{}")));
    fake.push(Ok(GitOutput::failed(128, b"fatal: bad object")));
    let cache = GpCache::new();
    let journal = json!({"expected_post_state_sha256": sha256_hex(b"{}"), "work_item_id": "wi"});
    let e = g::verify_plan_approval_commit(
        Gp::new(&fake, &cache),
        Path::new("/r"),
        &journal,
        "c",
        STATE,
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "MissingApprovalRecordError");
    assert_eq!(
        e.message(),
        "wi/plan: docs/ai-workflow/WORKFLOW_STATE.json at c cannot be read as JSON (Command \
         '['git', 'show', 'c:docs/ai-workflow/WORKFLOW_STATE.json']' returned non-zero exit \
         status 128.)"
    );
    assert_eq!(fake.calls().len(), 2);
}

/// A scratch directory removed on drop, a failed assertion included.
struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@a")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@a")
        .env("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

const RCID: &str = "1010c9a7c518727be6a3f4d8ad6d5bb7ab86646bbffdcd71850db816538c90bf";

/// The fixture of `git5g2-rpat-publish-fails-rolls-back` (without its `chmod`): the approval
/// commit of `wi` on top of `v0`, the item at `IMPLEMENTING`.
fn amendment_repo(tag: &str) -> (TestDir, PathBuf) {
    let dir = std::env::temp_dir().join(format!("wc-5g2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = TestDir(dir);
    let root = std::fs::canonicalize(&dir.0).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "a"]);
    git(&root, &["config", "user.email", "a@a"]);
    write(&root, "README.md", "base\n");
    write(&root, "docs/plan.md", "# Plan (Revision 3)\n\nbody\n");
    write(
        &root,
        "docs/registry.json",
        "{\n  \"work_item_id\": \"wi\",\n  \"checkpoints\": [\n    {\n      \"id\": \"CP1\"\n    }\n  ]\n}\n",
    );
    write(
        &root,
        ".workflow-manager/installation.json",
        "{\n  \"workflow_version\": \"2.29.19\"\n}\n",
    );
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "c0"]);
    git(&root, &["tag", "v0"]);
    let state = json!({"schema_version": 1, "active_work_item_id": "wi", "work_items": {"wi": {
        "work_item_id": "wi", "work_item_type": "process", "governing_workflow_version": "2.2",
        "phase": "IMPLEMENTING", "plan_path": "docs/plan.md", "registry_path": "docs/registry.json",
        "base_commit": "v0", "plan_revision": 3,
        "plan_approval": {"status": "CURRENT", "approved_review_content_id": RCID},
        "checkpoints": {"CP1": {"status": "COMPLETE"}}, "current_checkpoint_id": null,
        "amendment_history": [], "state_revision": 4, "last_transition": "t0"}}});
    write(
        &root,
        STATE,
        &format!("{}\n", serde_json::to_string_pretty(&state).unwrap()),
    );
    git(&root, &["add", "-A"]);
    let message = format!("approve\n\nWorkflow-Plan-Approval: {RCID}\nWorkflow-Work-Item: wi\n");
    git(&root, &["commit", "-q", "-m", &message]);
    (dir, root)
}

/// A `TempRoot` whose state-file temp refuses with `EACCES`, after which every later temp file
/// refuses with `ENOSPC`.
struct FailingAfterState {
    inner: FixedRootTemp,
    armed: Cell<bool>,
}

impl TempRoot for FailingAfterState {
    fn root(&self) -> io::Result<PathBuf> {
        self.inner.root()
    }

    fn make_dir(&self, prefix: &str) -> io::Result<PathBuf> {
        self.inner.make_dir(prefix)
    }

    fn make_file(
        &self,
        dir: Option<&Path>,
        prefix: &str,
        suffix: &str,
    ) -> io::Result<(PathBuf, std::fs::File)> {
        if self.armed.get() {
            return Err(io::Error::from_raw_os_error(28));
        }
        if prefix.starts_with(".WORKFLOW_STATE.json-") {
            self.armed.set(true);
            return Err(io::Error::from_raw_os_error(13));
        }
        self.inner.make_file(dir, prefix, suffix)
    }
}

#[test]
fn a_failed_witness_rollback_replaces_the_failed_state_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, root) = amendment_repo("rollback");
    let temp = FailingAfterState {
        inner: FixedRootTemp::new(&root),
        armed: Cell::new(false),
    };
    let e = g::request_plan_amendment_transaction(
        &SystemGit::default(),
        &temp,
        &root,
        "wi",
        &Value::String("r".into()),
        "2026-06-07T08:09:10Z",
    )
    .unwrap_err();
    assert!(temp.armed.get(), "the state publish was reached");
    assert_eq!(e.class_name(), "OSError", "{}", e.message());
    assert!(
        e.message()
            .starts_with("[Errno 28] No space left on device: ")
            && e.message().contains(".amendment"),
        "{}",
        e.message()
    );
}
