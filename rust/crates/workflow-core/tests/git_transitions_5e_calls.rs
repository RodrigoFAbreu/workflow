//! Step 5e: the git calls (argv and order) of the claim, release and lifecycle functions, read
//! from `workflow_state.py` 2.29.18 with `subprocess.run` patched (`tests/data/git_5e_calls.json`),
//! and the history walk of `_resolving_commits_trailers` against a scripted git.
//!
//! The lock primitives are process-wide, so the tests of this file run one at a time.

use std::path::Path;
use std::sync::Mutex;

use serde_json::{json, Value};
use workflow_core::git::{FakeGit, GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use workflow_core::git_transitions_5c_claims as c;
use workflow_core::git_transitions_5d as d;
use workflow_core::git_transitions_5e_claims::claim_checkpoint;
use workflow_core::git_transitions_5e_lifecycle::{evaluate_lifecycle, resolving_commits_trailers};
use workflow_core::ids::SequenceIds;
use workflow_core::temp::FixedRootTemp;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A scratch directory removed on drop, a failed assertion included (`/tmp` is a RAM file system).
struct TestDir(std::path::PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }
}

impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs every command against the real git and writes down what it was.
struct Recording {
    inner: SystemGit,
    calls: Mutex<Vec<String>>,
}

impl Recording {
    fn new() -> Self {
        Recording {
            inner: SystemGit::default(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

impl GitRunner for Recording {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        let code = match cmd.args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["rev-parse", "--absolute-git-dir"] => "abs".to_owned(),
            ["rev-parse", "--show-toplevel"] => "top".to_owned(),
            ["rev-parse", "--git-common-dir"] => "common".to_owned(),
            ["worktree", "list", "--porcelain"] => "wl".to_owned(),
            _ => cmd.args.join(" "),
        };
        self.calls.lock().unwrap().push(code);
        self.inner.run(cmd)
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@a")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@a")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

/// A repository with the state and installation record the Python recorder committed.
fn repo(tag: &str) -> (TestDir, std::path::PathBuf) {
    let dir = TestDir::new(tag);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "a"]);
    git(&dir, &["config", "user.email", "a@a"]);
    std::fs::create_dir_all(dir.join("docs/ai-workflow")).unwrap();
    std::fs::create_dir_all(dir.join(".workflow-manager")).unwrap();
    std::fs::write(
        dir.join("docs/ai-workflow/WORKFLOW_STATE.json"),
        r#"{"work_items": {"w1": {"phase": "IMPLEMENTING", "checkpoints": {}, "amendment_history": []}}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join(".workflow-manager/installation.json"),
        r#"{"workflow_version": "2.29.18"}"#,
    )
    .unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "c0"]);
    let root = std::fs::canonicalize(&dir).unwrap();
    (dir, root)
}

fn want(name: &str) -> Vec<String> {
    let recorded: Value = serde_json::from_str(include_str!("data/git_5e_calls.json")).unwrap();
    recorded[name]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn claim_checkpoint_git_calls_follow_the_python_sequence() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, root) = repo("5e-claim-calls");
    let rec = Recording::new();
    let temp = FixedRootTemp::new(".");
    let ids = SequenceIds::starting_after(0x5e00);
    let claim = claim_checkpoint(&rec, &temp, &ids, &root, "w1", "cp1", "t").unwrap();
    assert_eq!(rec.take(), want("claim_checkpoint_fresh"));
    assert_eq!(claim["checkpoint_id"], "cp1");
    // the second call finds its own claim at the exclusive publication and returns it
    let again = claim_checkpoint(&rec, &temp, &ids, &root, "w1", "cp1", "t").unwrap();
    assert_eq!(rec.take(), want("claim_checkpoint_again"));
    assert_eq!(again["owner_token"], claim["owner_token"]);
}

#[test]
fn evaluate_lifecycle_git_calls_follow_the_python_sequence() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, root) = repo("5e-evaluate-calls");
    let rec = Recording::new();
    let temp = FixedRootTemp::new(".");
    let run = || {
        c::lifecycle_lock(&rec, &root, "w1", || {
            rec.take();
            evaluate_lifecycle(&rec, &temp, &root, "w1", "claim", None)
        })
        .unwrap()
    };
    let (witness, probe) = run();
    assert_eq!(rec.take(), want("evaluate_lifecycle_absent_none"));
    assert_eq!(witness["status"], "NONE");
    assert_eq!(probe["lagging"], json!([]));
    run();
    assert_eq!(rec.take(), want("evaluate_lifecycle_none_present"));
}

#[test]
fn release_checkpoint_git_calls_follow_the_python_sequence() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (_dir, root) = repo("5e-release-calls");
    let rec = Recording::new();
    let temp = FixedRootTemp::new(".");
    let ids = SequenceIds::starting_after(0x5e10);
    let claim = claim_checkpoint(&rec, &temp, &ids, &root, "w1", "cp1", "t").unwrap();
    rec.take();
    let token = claim["owner_token"].as_str().unwrap().to_owned();
    d::release_checkpoint(&rec, &temp, &ids, &root, "w1", "cp1", &token, "release").unwrap();
    assert_eq!(rec.take(), want("release_checkpoint"));
}

fn ok(s: &str) -> Result<GitOutput, RunFailure> {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

#[test]
fn resolving_commits_trailers_refuses_a_failed_history_walk_after_one_call() {
    let fake = FakeGit::new();
    fake.push(Ok(GitOutput::failed(128, b"fatal")));
    let e = resolving_commits_trailers(&fake, Path::new("/wt"), "HEAD", 1, "w1").unwrap_err();
    assert_eq!(e.class_name(), "LifecycleStateUnreadableError");
    assert_eq!(e.message(), "cannot walk HEAD's history in /wt");
    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        argv(&calls[0]),
        [
            "rev-list",
            "--full-history",
            "HEAD",
            "--",
            "docs/ai-workflow/WORKFLOW_STATE.json"
        ]
    );
}

#[test]
fn resolving_commits_trailers_of_an_empty_walk_is_empty() {
    let fake = FakeGit::new();
    fake.push(ok(""));
    let set = resolving_commits_trailers(&fake, Path::new("/wt"), "abc", 2, "w1").unwrap();
    assert!(set.is_empty());
    assert_eq!(fake.calls().len(), 1);
}
