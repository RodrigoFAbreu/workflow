//! What a state transaction looks at right before it writes: the state as the last holder of the
//! lock left it, the review pins, and, before a failed step takes its write back (`step_txn`, owner
//! decision OQ2), the file and the index.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;
use workflow_core::constants::STATE_LOCK_PATH;
use workflow_core::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use workflow_core::state_io::{state_transaction, TxOptions};
use workflow_core::step_txn::{with_locks, Txn};
use workflow_core::temp::SystemTempRoot;
use workflow_core::wferr::Error;

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const BASE: &str = "{\n  \"work_items\": {}\n}\n";
const OTHER: &str = "{\n  \"work_items\": {},\n  \"other\": 1\n}\n";

/// The real git, except for the commands that `answer` takes over.
struct Acting<F: Fn(&GitCommand) -> Option<Result<GitOutput, RunFailure>>>(F);

impl<F: Fn(&GitCommand) -> Option<Result<GitOutput, RunFailure>>> GitRunner for Acting<F> {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        (self.0)(cmd).unwrap_or_else(|| SystemGit::default().run(cmd))
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wc-last-look-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("docs/ai-workflow")).unwrap();
    std::fs::write(dir.join(STATE), BASE).unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "user.name", "t"]);
    git(&dir, &["config", "user.email", "t@example.invalid"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    dir
}

fn state(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(STATE)).unwrap()
}

fn staged(dir: &Path) -> String {
    git(dir, &["show", &format!(":{STATE}")])
}

/// Publish a write to commit and stage it.
fn publish_and_stage(txn: &mut Txn<'_>, dir: &Path) {
    txn.publish_for_commit(|state| {
        let mut new = state.clone();
        new["mine"] = json!(1);
        Ok(new)
    })
    .unwrap();
    git(dir, &["add", "--", STATE]);
    txn.note_staged();
}

/// Run a step on a new repository; it fails after `body`.
fn failing(name: &str, runner: &dyn GitRunner, body: impl FnOnce(&mut Txn<'_>, &Path)) -> PathBuf {
    let dir = repo(name);
    let done: Result<(), _> = with_locks(runner, &SystemTempRoot, &dir, None, |txn| {
        body(txn, &dir);
        Err(Error::builtin("RuntimeError", "the step fails").into())
    });
    assert!(done.is_err());
    dir
}

#[test]
fn a_transaction_reads_what_the_last_holder_of_the_lock_wrote() {
    let dir = repo("wait");
    let lock = dir.join(STATE_LOCK_PATH);
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = std::fs::File::create(&lock).unwrap();
    held.lock().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // long enough for the transaction to start and wait for the lock
            std::thread::sleep(std::time::Duration::from_millis(500));
            std::fs::write(dir.join(STATE), OTHER).unwrap();
            drop(held);
        });
        let mine = |state: &mut serde_json::Value| {
            let mut new = state.clone();
            new["mine"] = json!(1);
            Ok(new)
        };
        state_transaction(&dir, mine, TxOptions::default(), &SystemTempRoot).unwrap();
    });
    let written = state(&dir);
    assert!(
        written.contains("mine") && written.contains("other"),
        "{written}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_publish_that_drops_a_review_pin_writes_nothing() {
    let dir = repo("pin");
    let pinned = r#"{"work_items": {"wi": {"technical_review_block_pins": [{"round": 1}]}}}"#;
    std::fs::write(dir.join(STATE), pinned).unwrap();
    let done = with_locks(&SystemGit::default(), &SystemTempRoot, &dir, None, |txn| {
        Ok(txn.publish(|_| Ok(json!({"work_items": {"wi": {}}})))?)
    });
    assert!(done.is_err());
    assert_eq!(state(&dir), pinned);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_step_takes_back_its_file_and_its_staging() {
    let dir = failing("back", &SystemGit::default(), publish_and_stage);
    assert_eq!((state(&dir), staged(&dir)), (BASE.into(), BASE.into()));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_failed_step_keeps_what_another_writer_wrote_since() {
    let dir = failing("file", &SystemGit::default(), |txn, dir| {
        publish_and_stage(txn, dir);
        std::fs::write(dir.join(STATE), OTHER).unwrap();
    });
    assert_eq!(state(&dir), OTHER);
    assert!(staged(&dir).contains("mine"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_published_file_stays_when_the_index_cannot_be_put_back() {
    let refusing = Acting(|cmd| {
        cmd.args.iter().any(|a| a == "update-index").then(|| {
            Ok(GitOutput {
                status: 128,
                stdout: Vec::new(),
                stderr: b"fatal: no index\n".to_vec(),
            })
        })
    });
    let dir = failing("locked", &refusing, publish_and_stage);
    assert!(state(&dir).contains("mine"));
    assert!(staged(&dir).contains("mine"));
    std::fs::remove_dir_all(&dir).unwrap();
}
