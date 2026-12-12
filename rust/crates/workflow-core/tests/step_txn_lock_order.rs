//! The step runner's lock order (slice A2a, `docs/protocol/step-conventions.md` section 5): the
//! lifecycle lock first, for the whole step; the state lock from the body's first write to its
//! end. Its own test binary: the held-primitives set is per process, and the lifecycle lock refuses
//! while any other thread of the process holds a primitive.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use workflow_core::git::SystemGit;
use workflow_core::state_io::held_primitives;
use workflow_core::step_txn::with_locks;
use workflow_core::temp::SystemTempRoot;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
}

fn repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wc-step-lock-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("docs/ai-workflow")).unwrap();
    std::fs::write(
        dir.join("docs/ai-workflow/WORKFLOW_STATE.json"),
        "{\n  \"work_items\": {}\n}\n",
    )
    .unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    dir
}

fn held() -> Vec<String> {
    held_primitives().into_iter().map(|(p, _)| p).collect()
}

#[test]
fn the_lifecycle_lock_comes_first_and_the_state_lock_lasts_one_write() {
    let dir = repo();
    let seen = with_locks(
        &SystemGit::default(),
        &SystemTempRoot,
        &dir,
        Some("wi"),
        |txn| {
            let before = held();
            let mut inside = Vec::new();
            txn.publish(|state: &mut Value| {
                inside = held();
                let mut new = state.clone();
                new["x"] = json!(1);
                Ok(new)
            })?;
            Ok((before, inside, held()))
        },
    )
    .unwrap_or_else(|_| panic!("the body succeeds"));
    assert_eq!(
        seen,
        (
            vec!["9".to_owned()],
            vec!["9".to_owned(), "2".to_owned()],
            vec!["9".to_owned()]
        )
    );
    assert!(held().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
