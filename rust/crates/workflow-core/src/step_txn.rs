//! The transaction runner and the commit writer of the step subcommands (step 7, slice A2a;
//! `docs/protocol/step-conventions.md`, "The transaction runner" and "The commit writer").
//!
//! A committing step runs inside [`with_locks`]: the lifecycle lock (primitive 9) first, for the
//! whole step, when the body takes it. `WORKFLOW_STATE.lock` (primitive 2) is held only for each
//! `state_transaction`-equivalent ([`Txn::publish`]: re-read, mutate, the pin-ledger check, the
//! canonical publish) and released before the step goes on, so the evaluations between writes,
//! `git commit` (and the repository hooks it runs) and the post-commit validators run without it,
//! as the frozen bodies do. Nothing else is acquired while the state lock (2) is held (a debug
//! assertion in the held-primitive tracking, `state_io::note_primitive_acquired`). The lifecycle
//! lock is a pure source, never taken while another primitive is held
//! (`LifecycleLockOrderError`). The state lock is taken at the point the frozen body first takes
//! it, not earlier, so every refusal before the first write is free of the lock file Python never
//! creates there.
//!
//! Owner decision OQ2 (A2-INV section 6): [`Txn::publish_for_commit`] remembers the state file's
//! bytes and its index entry before the write it is going to commit; when the step then fails
//! (an error or a panic) before [`Txn::commit`] lands, the runner puts both back under the state
//! lock, unless another writer changed the file since. A commit that git itself reports as failed
//! but that moved `HEAD` is a landed commit: nothing is restored. This changes only what happens
//! after a failed or interrupted commit; every successful path stays byte-identical to Python.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{DEFAULT_STATE_PATH, STATE_LOCK_PATH};
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_transitions as t;
use crate::git_transitions_5b::head_sha_or_none;
use crate::git_transitions_5c_claims::lifecycle_lock;
use crate::pyfmt::os::py_join;
use crate::pyfmt::{py_strip, py_truthy};
use crate::state_io::{
    acquire_state_lock, assert_technical_review_block_pins_monotonic, make_temp,
    publish_state_file, replace, write_flush_fsync,
};
use crate::state_reader::load_json;
use crate::step_cli::StepError;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// What the state file and its index entry were before the write a step commits.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    /// The file's bytes (`None`: absent).
    bytes: Option<Vec<u8>>,
    /// `git ls-files --stage -- <state>`: `"<mode> <sha> <stage>\t<path>"`, empty when the path is
    /// not in the index.
    index: String,
}

/// The state of one locked run.
pub struct Txn<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub repo_root: PathBuf,
    armed: Option<Snapshot>,
    /// The state file's bytes as the last [`Txn::publish_for_commit`] left them.
    published: Option<Vec<u8>>,
    committed: bool,
}

impl<'a> Txn<'a> {
    fn state_path(&self) -> PathBuf {
        py_join(&self.repo_root, Path::new(DEFAULT_STATE_PATH))
    }

    /// `_load_json(path) or {}`, the re-read `state_transaction` makes.
    pub fn read_state(&self) -> R<Value> {
        Ok(match load_json(&self.state_path())? {
            Some(v) if py_truthy(&v) => v,
            _ => Value::Object(Map::new()),
        })
    }

    /// `state_transaction(repo_root, mutator)`: the state lock for exactly this call (taken
    /// here, released on return), then re-read, mutate, the pin-ledger check, publish. Returns
    /// the published state.
    pub fn publish(&mut self, mutator: impl FnOnce(&mut Value) -> R<Value>) -> R<Value> {
        let _lock = acquire_state_lock(&self.repo_root, Path::new(STATE_LOCK_PATH))?;
        self.publish_locked(mutator)
    }

    fn publish_locked(&self, mutator: impl FnOnce(&mut Value) -> R<Value>) -> R<Value> {
        let mut state = self.read_state()?;
        let new_state = mutator(&mut state)?;
        assert_technical_review_block_pins_monotonic(&state, &new_state)?;
        publish_state_file(&self.state_path(), &new_state, self.temp)?;
        Ok(new_state)
    }

    /// [`Txn::publish`] of the write this step commits: remembers the state file and its index
    /// entry first (under the same lock), so a failure before the commit lands restores both
    /// (OQ2).
    pub fn publish_for_commit(&mut self, mutator: impl FnOnce(&mut Value) -> R<Value>) -> R<Value> {
        let _lock = acquire_state_lock(&self.repo_root, Path::new(STATE_LOCK_PATH))?;
        if self.armed.is_none() {
            self.armed = Some(self.snapshot()?);
        }
        let new_state = self.publish_locked(mutator)?;
        self.published = std::fs::read(self.state_path()).ok();
        Ok(new_state)
    }

    /// OQ2, the recovered write: under the state lock, arm the restore on the file as it stands
    /// when it is still exactly `verified` (the bytes the recogniser checked), and return git's
    /// blob hash of it. `None`: another writer changed the file since, so nothing may be
    /// committed on the strength of the verification.
    pub fn adopt_for_commit(&mut self, verified: &[u8]) -> R<Option<String>> {
        let _lock = acquire_state_lock(&self.repo_root, Path::new(STATE_LOCK_PATH))?;
        let snap = self.snapshot()?;
        if snap.bytes.as_deref() != Some(verified) {
            return Ok(None);
        }
        let blob = run_text(
            self.git,
            &["git", "hash-object", "--", DEFAULT_STATE_PATH],
            &self.repo_root,
            GitEnv::Inherit,
        )?;
        self.armed = Some(snap);
        self.published = Some(verified.to_vec());
        Ok(Some(py_strip(&blob).to_owned()))
    }

    /// Whether the index now holds `blob` for the state file (after the `git add`).
    pub fn staged_blob_is(&self, blob: &str) -> R<bool> {
        let staged = run_text(
            self.git,
            &["git", "rev-parse", &format!(":{DEFAULT_STATE_PATH}")],
            &self.repo_root,
            GitEnv::Inherit,
        )?;
        Ok(py_strip(&staged) == blob)
    }

    /// Put the state file's index entry back to what it was before [`Txn::adopt_for_commit`].
    pub fn unstage(&self) {
        if let Some(snap) = &self.armed {
            self.restore_index(snap);
        }
    }

    fn snapshot(&self) -> R<Snapshot> {
        let bytes = match std::fs::read(self.state_path()) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::Workflow(crate::pyfmt::os::oserror(&e, None, None))),
        };
        let index = run_text(
            self.git,
            &["git", "ls-files", "--stage", "--", DEFAULT_STATE_PATH],
            &self.repo_root,
            GitEnv::Inherit,
        )?;
        Ok(Snapshot {
            bytes,
            index: py_strip(&index).to_owned(),
        })
    }

    /// Run a `git commit` argv; from here on a failure no longer restores anything. Returns the
    /// new `HEAD`. A commit is landed by what git did, not by what it said: when git fails after
    /// it moved `HEAD` (it can exit non-zero once the commit exists), the commit counts as made.
    pub fn commit(&mut self, argv: &[String]) -> R<String> {
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let before = head_sha_or_none(self.git, Some(&self.repo_root));
        let ran = run_text(self.git, &refs, &self.repo_root, GitEnv::Inherit);
        if ran.is_ok() || head_sha_or_none(self.git, Some(&self.repo_root)) != before {
            self.committed = true;
        }
        ran?;
        t::head_sha(self.git, &self.repo_root)
    }

    /// Put the state file and its index entry back (OQ2), under the state lock and only while the
    /// file is still what this step published. Best effort: a failure here leaves the step's own
    /// refusal standing, as `state_transaction`'s `on_failure` does.
    fn restore(&self, snap: &Snapshot) {
        let Ok(_lock) = acquire_state_lock(&self.repo_root, Path::new(STATE_LOCK_PATH)) else {
            return;
        };
        if std::fs::read(self.state_path()).ok() != self.published {
            return;
        }
        let path = self.state_path();
        match &snap.bytes {
            Some(bytes) => {
                let dir = crate::pyfmt::os::py_parent(&path);
                if let Ok((tmp, mut file)) =
                    make_temp(self.temp, &dir, ".WORKFLOW_STATE.json-", ".tmp")
                {
                    if write_flush_fsync(&mut file, bytes).is_err() || replace(&tmp, &path).is_err()
                    {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        self.restore_index(snap);
    }

    fn restore_index(&self, snap: &Snapshot) {
        let entry = snap.index.split_once('\t').map(|(head, _)| head.to_owned());
        let argv: Vec<String> = match entry.as_deref().map(|h| h.split(' ').collect::<Vec<_>>()) {
            Some(parts) if parts.len() == 3 => vec![
                "git".into(),
                "update-index".into(),
                "--add".into(),
                "--cacheinfo".into(),
                format!("{},{},{}", parts[0], parts[1], DEFAULT_STATE_PATH),
            ],
            _ => vec![
                "git".into(),
                "update-index".into(),
                "--force-remove".into(),
                "--".into(),
                DEFAULT_STATE_PATH.into(),
            ],
        };
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let _ = run_text(self.git, &refs, &self.repo_root, GitEnv::Inherit);
    }
}

/// Run `body` with the step's locks: the lifecycle lock of `lifecycle` first, for the whole body,
/// when given; the state lock only inside each [`Txn::publish`]. A failure (an error or a panic)
/// after [`Txn::publish_for_commit`] and before a commit lands restores the state file and its
/// index entry, under the state lock.
pub fn with_locks<T>(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    lifecycle: Option<&str>,
    body: impl FnOnce(&mut Txn<'_>) -> Result<T, StepError>,
) -> Result<T, StepError> {
    let run = || -> Result<T, StepError> {
        let _sink_rule = crate::state_io::StateLockSinkRule::enforce();
        let mut txn = Txn {
            git,
            temp,
            repo_root: repo_root.to_path_buf(),
            armed: None,
            published: None,
            committed: false,
        };
        let attempt = catch_unwind(AssertUnwindSafe(|| body(&mut txn)));
        if !matches!(attempt, Ok(Ok(_))) && !txn.committed {
            if let Some(snap) = txn.armed.take() {
                txn.restore(&snap);
            }
        }
        drop(txn);
        match attempt {
            Ok(result) => result,
            Err(panic) => resume_unwind(panic),
        }
    };
    match lifecycle {
        None => run(),
        Some(work_item_id) => {
            let mut out = None;
            lifecycle_lock(git, repo_root, work_item_id, || {
                out = Some(run());
                Ok(())
            })
            .map_err(StepError::Raised)?;
            out.expect("the body ran")
        }
    }
}

/// The commit writer: `git commit -q -m <subject> [-m <attribution lines>] -m <trailers>`. Git
/// joins the `-m` paragraphs with one blank line, so the trailers are the message's final
/// paragraph and the attribution lines (`Co-Authored-By:`, `Claude-Session:`) their own
/// paragraph before it (OPUS-R129-001), as `commit_pending_applying_review_feedback_entry` writes.
pub fn commit_argv(subject: &str, attribution: &[String], trailers: &[String]) -> Vec<String> {
    let mut argv: Vec<String> = vec![
        "git".into(),
        "commit".into(),
        "-q".into(),
        "-m".into(),
        subject.into(),
    ];
    if !attribution.is_empty() {
        argv.push("-m".into());
        argv.push(attribution.join("\n"));
    }
    argv.push("-m".into());
    argv.push(trailers.join("\n"));
    argv
}

/// The fields of a work item that differ between `head_item` and `item` (a key present with a
/// null value differs from an absent one), as `commit_pending_applying_review_feedback_entry`
/// computes them.
pub fn field_diff(head_item: &Map<String, Value>, item: &Map<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = head_item
        .keys()
        .chain(item.keys())
        .filter(|k| {
            head_item.contains_key(k.as_str()) != item.contains_key(k.as_str())
                || !crate::pyfmt::py_eq(
                    head_item.get(k.as_str()).unwrap_or(&Value::Null),
                    item.get(k.as_str()).unwrap_or(&Value::Null),
                )
        })
        .cloned()
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// The pending-write recogniser of OQ2, generic part: the working item differs from `HEAD`'s,
/// every differing field is in `allowed` (the step's commit field set), and every field of
/// `required` differs. The step adds its own conditions on the values.
pub fn pending_field_set(
    head_item: Option<&Value>,
    item: &Value,
    allowed: &[&str],
    required: &[&str],
) -> bool {
    let (Some(Value::Object(head)), Value::Object(work)) = (head_item, item) else {
        return false;
    };
    let diff = field_diff(head, work);
    !diff.is_empty()
        && diff.iter().all(|f| allowed.contains(&f.as_str()))
        && required.iter().all(|r| diff.iter().any(|f| f == r))
}

/// The pending-write recogniser's rebuild input (OQ2): `state` with the work item's `fields` put
/// back at `head`'s values (absent there: removed) and its `state_revision` one step below the
/// published one. `None` when the item is missing or the published revision does not stand above
/// `HEAD`'s (the write always steps it).
pub fn reset_pending_write(
    state: &Value,
    head: &Map<String, Value>,
    work_item_id: &str,
    fields: &[&str],
) -> Option<Value> {
    let published = state["work_items"][work_item_id]["state_revision"].as_i64()?;
    let head_revision = head
        .get("state_revision")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    if published <= head_revision {
        return None;
    }
    let mut reset = state.clone();
    let Some(Value::Object(work)) = reset
        .get_mut("work_items")
        .and_then(|items| items.get_mut(work_item_id))
    else {
        return None;
    };
    for field in fields {
        match head.get(*field) {
            Some(v) => work.insert((*field).to_owned(), v.clone()),
            None => work.remove(*field),
        };
    }
    work.insert("state_revision".to_owned(), Value::from(published - 1));
    Some(reset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::git::SystemGit;
    use crate::state_io::held_primitives;
    use crate::temp::SystemTempRoot;
    use crate::testdir::TestDir;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// A repository with a committed state file `{"work_items": {}}`.
    fn repo(tag: &str) -> TestDir {
        let dir = TestDir::new(tag);
        sh(&dir, &["init", "-q"]);
        // `Txn::commit` runs plain `git commit`: the repository carries the identity, not the
        // machine's global config (a CI runner has none)
        sh(&dir, &["config", "user.name", "t"]);
        sh(&dir, &["config", "user.email", "t@example.invalid"]);
        let state = dir.join(DEFAULT_STATE_PATH);
        std::fs::create_dir_all(state.parent().unwrap()).unwrap();
        std::fs::write(&state, "{\n  \"work_items\": {}\n}\n").unwrap();
        sh(&dir, &["add", "-A"]);
        sh(&dir, &["commit", "-q", "-m", "base"]);
        dir
    }

    /// The primitives this process holds for `dir` (the registry is per process; tests share it).
    fn held_here(dir: &Path) -> Vec<String> {
        let root = crate::pyfmt::os::path_text(dir);
        held_primitives()
            .into_iter()
            .filter(|(_, id)| id.contains(root.as_str()))
            .map(|(p, _)| p)
            .collect()
    }

    fn write_x(state: &mut Value) -> R<Value> {
        let mut new = state.clone();
        new["x"] = json!(1);
        Ok(new)
    }

    fn failing(dir: &Path, arm: bool, commit: bool) -> (Vec<u8>, String) {
        let git = SystemGit::default();
        let result: Result<(), StepError> = with_locks(&git, &SystemTempRoot, dir, None, |txn| {
            if arm {
                txn.publish_for_commit(write_x)?;
            } else {
                txn.publish(write_x)?;
            }
            sh(dir, &["add", "--", DEFAULT_STATE_PATH]);
            if commit {
                txn.commit(&commit_argv("s", &[], &["T: 1".into()]))?;
            }
            Err(crate::step_cli::refusal("X", "refused"))
        });
        assert!(result.is_err());
        assert!(held_here(dir).is_empty(), "every lock is released");
        (
            std::fs::read(dir.join(DEFAULT_STATE_PATH)).unwrap(),
            sh(dir, &["status", "--porcelain=v1", "--untracked-files=no"]),
        )
    }

    #[test]
    fn a_failure_before_the_commit_restores_the_state_file_and_its_index_entry() {
        let dir = repo("txn-restore");
        let before = std::fs::read(dir.join(DEFAULT_STATE_PATH)).unwrap();
        let (bytes, status) = failing(&dir, true, false);
        assert_eq!(bytes, before);
        assert_eq!(status, "");
    }

    /// The step conventions' rule: nothing else is acquired while the state lock (2) is held. A
    /// debug build panics at the acquisition; the unwind releases the state lock.
    #[cfg(debug_assertions)]
    #[test]
    fn acquiring_another_primitive_under_the_state_lock_is_a_panic() {
        let dir = repo("txn-sink");
        let git = SystemGit::default();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = with_locks(&git, &SystemTempRoot, &dir, None, |txn| {
                txn.publish(|state: &mut Value| {
                    let _other = crate::state_io::PrimitiveHeld::new("9", "elsewhere");
                    Ok(state.clone())
                })?;
                Ok(())
            });
        }));
        let message = outcome
            .err()
            .and_then(|p| p.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        assert!(
            message.contains("acquired while the state lock (2) is held"),
            "{message}"
        );
        assert!(held_here(&dir).is_empty());
    }

    #[test]
    fn the_state_lock_lasts_one_publish_and_is_free_for_the_commit() {
        let dir = repo("txn-scope");
        let git = SystemGit::default();
        let seen: Result<Vec<String>, StepError> =
            with_locks(&git, &SystemTempRoot, &dir, None, |txn| {
                txn.publish_for_commit(write_x)?;
                Ok(held_here(&dir))
            });
        assert!(seen.is_ok_and(|held| held.is_empty()));
    }

    #[test]
    fn a_write_that_is_not_committed_by_design_is_never_restored() {
        let dir = repo("txn-plain");
        let (bytes, status) = failing(&dir, false, false);
        assert!(String::from_utf8(bytes).unwrap().contains("\"x\": 1"));
        assert_eq!(status, "M  docs/ai-workflow/WORKFLOW_STATE.json\n");
    }

    #[test]
    fn a_failure_after_the_commit_keeps_the_commit_and_the_state() {
        let dir = repo("txn-after");
        let (bytes, status) = failing(&dir, true, true);
        assert!(String::from_utf8(bytes).unwrap().contains("\"x\": 1"));
        assert_eq!(status, "");
        assert_eq!(sh(&dir, &["log", "-1", "--format=%B"]), "s\n\nT: 1\n\n");
    }

    #[test]
    fn the_commit_message_puts_the_trailers_last_and_attribution_before_them() {
        assert_eq!(
            commit_argv("s", &[], &["A: 1".into(), "B: 2".into()]),
            vec!["git", "commit", "-q", "-m", "s", "-m", "A: 1\nB: 2"]
        );
        assert_eq!(
            commit_argv("s", &["C: x".into(), "D: y".into()], &["A: 1".into()]),
            vec![
                "git",
                "commit",
                "-q",
                "-m",
                "s",
                "-m",
                "C: x\nD: y",
                "-m",
                "A: 1"
            ]
        );
    }

    #[test]
    fn the_field_diff_counts_presence_and_value() {
        let head = json!({"a": 1, "b": null, "c": [1]});
        let work = json!({"a": 1, "c": [2], "d": null});
        let (Value::Object(h), Value::Object(w)) = (&head, &work) else {
            unreachable!()
        };
        assert_eq!(field_diff(h, w), vec!["b", "c", "d"]);
    }

    #[test]
    fn a_pending_write_needs_its_required_fields_and_nothing_outside_its_set() {
        let head = json!({"phase": "A", "x": 1, "t": null});
        let ok = json!({"phase": "B", "x": 1, "t": {}});
        let allowed = ["phase", "t"];
        assert!(pending_field_set(
            Some(&head),
            &ok,
            &allowed,
            &["phase", "t"]
        ));
        let stray = json!({"phase": "B", "x": 2, "t": {}});
        assert!(!pending_field_set(
            Some(&head),
            &stray,
            &allowed,
            &["phase", "t"]
        ));
        let partial = json!({"phase": "B", "x": 1, "t": null});
        assert!(!pending_field_set(
            Some(&head),
            &partial,
            &allowed,
            &["phase", "t"]
        ));
        assert!(!pending_field_set(None, &ok, &allowed, &["phase"]));
        assert!(!pending_field_set(Some(&head), &head, &allowed, &[]));
    }

    /// OQ2, the recovered write: the verified bytes bind the commit. A file that changed since is
    /// not adopted; a staged blob other than the verified one is detected and unstaged.
    #[test]
    fn an_adopted_write_is_bound_to_the_verified_bytes() {
        let git = SystemGit::default();
        let dir = repo("adopt-bound");
        let state = dir.join(DEFAULT_STATE_PATH);
        let verified = b"{\n  \"work_items\": {},\n  \"x\": 1\n}\n".to_vec();
        std::fs::write(&state, &verified).unwrap();
        let mut txn = Txn {
            git: &git,
            temp: &SystemTempRoot,
            repo_root: dir.to_path_buf(),
            armed: None,
            published: None,
            committed: false,
        };
        // another writer got in after the verification: nothing is adopted
        let other = b"{\n  \"work_items\": {},\n  \"x\": 2\n}\n".to_vec();
        assert_eq!(txn.adopt_for_commit(&other).unwrap(), None);
        let blob = txn.adopt_for_commit(&verified).unwrap().expect("adopted");
        sh(&dir, &["add", "--", DEFAULT_STATE_PATH]);
        assert!(txn.staged_blob_is(&blob).unwrap());
        // a write after the adoption lands in the index: not the verified blob, put back
        std::fs::write(&state, &other).unwrap();
        sh(&dir, &["add", "--", DEFAULT_STATE_PATH]);
        assert!(!txn.staged_blob_is(&blob).unwrap());
        txn.unstage();
        assert!(sh(&dir, &["diff", "--cached", "--name-only"]).is_empty());
    }
}
