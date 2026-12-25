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
//! bytes and its index entries (every stage, with their marks) before the write it is going to
//! commit; when the step then fails (an error or a panic) before [`Txn::commit`] lands, the runner
//! puts both back under the state lock, unless another writer changed the file since; index
//! entries that are no longer the ones the step left stay as they are. A commit that git itself reports as failed
//! but that moved `HEAD` is a landed commit: nothing is restored. This changes only what happens
//! after a failed or interrupted commit; every successful path stays byte-identical to Python.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::constants::{DEFAULT_STATE_PATH, STATE_LOCK_PATH};
use crate::git::{run_bytes, run_text, GitEnv, GitRunner};
use crate::git_transitions as t;
use crate::git_transitions_5b::head_sha_or_none;
use crate::git_transitions_5c_claims::lifecycle_lock;
use crate::pyfmt::os::py_join;
use crate::pyfmt::{py_repr_str, py_strip, py_truthy};
use crate::state_io::{
    acquire_state_lock, assert_technical_review_block_pins_monotonic, make_temp,
    publish_state_file, replace, write_flush_fsync,
};
use crate::state_reader::load_json;
use crate::step_cli::StepError;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// One index entry of the state file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexEntry {
    mode: String,
    oid: String,
    /// `0`, or `1` to `3` while a merge of the file is unresolved.
    stage: String,
    skip_worktree: bool,
    assume_unchanged: bool,
    intent_to_add: bool,
}

/// The empty blob (what `git add --intent-to-add` records) and the empty tree, by object format.
const EMPTY_BLOB_AND_TREE: [(&str, &str); 2] = [
    (
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    ),
    (
        "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
        "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
    ),
];

/// What the state file and its index entries were before the write a step commits.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    /// The file's bytes (`None`: absent).
    bytes: Option<Vec<u8>>,
    /// Every index entry of the path; empty when it is not in the index.
    index: Vec<IndexEntry>,
}

/// The state of one locked run.
pub struct Txn<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub repo_root: PathBuf,
    armed: Option<Snapshot>,
    /// The state file's bytes as the last [`Txn::publish_for_commit`] left them.
    published: Option<Vec<u8>>,
    /// The state file's index entries as this step's staging left them.
    staged: Option<Vec<IndexEntry>>,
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
    /// entries first (under the same lock), so a failure before the commit lands restores both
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
    /// blob hash of those bytes (hashed from the verified bytes themselves). `None`: another writer changed the file since, so nothing may be
    /// committed on the strength of the verification.
    pub fn adopt_for_commit(&mut self, verified: &[u8]) -> R<Option<String>> {
        let _lock = acquire_state_lock(&self.repo_root, Path::new(STATE_LOCK_PATH))?;
        let snap = self.snapshot()?;
        if snap.bytes.as_deref() != Some(verified) {
            return Ok(None);
        }
        let blob = crate::git_state::hash_object(self.git, &self.repo_root, verified)?;
        self.armed = Some(snap);
        self.published = Some(verified.to_vec());
        Ok(Some(blob))
    }

    /// Whether the index now holds `blob` for the state file (after the `git add`).
    pub fn staged_blob_is(&mut self, blob: &str) -> R<bool> {
        self.note_staged();
        let staged = run_text(
            self.git,
            &["git", "rev-parse", &format!(":{DEFAULT_STATE_PATH}")],
            &self.repo_root,
            GitEnv::Inherit,
        )?;
        Ok(py_strip(&staged) == blob)
    }

    /// Remember the state file's index entries as this step's staging left them: only these are
    /// taken back when the step fails.
    pub fn note_staged(&mut self) {
        if self.armed.is_some() {
            self.staged = self.index_entries().ok();
        }
    }

    /// Put the state file's index entries back to what they were before
    /// [`Txn::adopt_for_commit`].
    pub fn unstage(&self) {
        if let Some(snap) = &self.armed {
            let _ = self.restore_index(snap);
        }
    }

    fn snapshot(&self) -> R<Snapshot> {
        let bytes = match std::fs::read(self.state_path()) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::Workflow(crate::pyfmt::os::oserror(&e, None, None))),
        };
        Ok(Snapshot {
            bytes,
            index: self.index_entries()?,
        })
    }

    /// Run git in the repository, with `input` on its standard input when given.
    fn run_git(&self, argv: &[&str], input: Option<&str>) -> R<String> {
        let input = input.map(str::as_bytes);
        let out = run_bytes(self.git, argv, &self.repo_root, GitEnv::Inherit, input)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// Every index entry of the state file, with its marks. An entry that cannot be read in full,
    /// or could not be put back as it is, is an error.
    fn index_entries(&self) -> R<Vec<IndexEntry>> {
        let argv = [
            "git",
            "ls-files",
            "--stage",
            "-v",
            "-z",
            "--",
            DEFAULT_STATE_PATH,
        ];
        let listed = self.run_git(&argv, None)?;
        let mut entries = Vec::new();
        for line in listed.split_terminator('\0') {
            let (head, path) = line.split_once('\t').unwrap_or((line, DEFAULT_STATE_PATH));
            if path != DEFAULT_STATE_PATH {
                continue; // GIT_ICASE_PATHSPECS
            }
            let fields: Vec<&str> = head.split(' ').collect();
            let (tag, mode, oid, stage) = match fields[..] {
                [tag @ ("H" | "h" | "S" | "s"), mode, oid, "0"] => (tag, mode, oid, "0"),
                [tag @ "M", mode, oid, stage @ ("1" | "2" | "3")] => (tag, mode, oid, stage),
                _ => {
                    return Err(Error::builtin(
                        "RuntimeError",
                        format!(
                            "the index entry of {DEFAULT_STATE_PATH} is not one this step can put \
                             back: {}",
                            py_repr_str(line)
                        ),
                    ))
                }
            };
            entries.push(IndexEntry {
                mode: mode.to_owned(),
                oid: oid.to_owned(),
                stage: stage.to_owned(),
                skip_worktree: tag.eq_ignore_ascii_case("s"),
                assume_unchanged: tag == "h" || tag == "s",
                intent_to_add: stage == "0" && self.is_intent_to_add(oid)?,
            });
        }
        Ok(entries)
    }

    /// Whether the entry with this object is an intent to add: it names the empty blob, and a
    /// comparison that leaves such entries out does not show the path.
    fn is_intent_to_add(&self, oid: &str) -> R<bool> {
        let Some((_, tree)) = EMPTY_BLOB_AND_TREE.iter().find(|(blob, _)| *blob == oid) else {
            return Ok(false);
        };
        let argv = [
            "git",
            "diff-index",
            "--cached",
            "--ita-invisible-in-index",
            tree,
            "--",
            DEFAULT_STATE_PATH,
        ];
        Ok(self.run_git(&argv, None)?.is_empty())
    }

    /// Run a `git commit` argv; from here on a failure no longer restores anything. Returns the
    /// new `HEAD`. A commit is landed by what git did, not by what it said: when git fails after
    /// it moved `HEAD` (it can exit non-zero once the commit exists), the commit counts as made.
    pub fn commit(&mut self, argv: &[String]) -> R<String> {
        self.note_staged();
        let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
        let before = head_sha_or_none(self.git, Some(&self.repo_root));
        let ran = run_text(self.git, &refs, &self.repo_root, GitEnv::Inherit);
        if ran.is_ok() || head_sha_or_none(self.git, Some(&self.repo_root)) != before {
            self.committed = true;
        }
        ran?;
        t::head_sha(self.git, &self.repo_root)
    }

    /// Put the state file and its index entries back (OQ2), under the state lock and only while the
    /// file is still what this step published. The index goes first: when it cannot be put back,
    /// or the process stops in between, the published write stays in the file, which the next run
    /// recognises. Best effort: a failure here leaves the step's own refusal standing, as
    /// `state_transaction`'s `on_failure` does.
    fn restore(&self, snap: &Snapshot) {
        let Ok(_lock) = acquire_state_lock(&self.repo_root, Path::new(STATE_LOCK_PATH)) else {
            return;
        };
        if std::fs::read(self.state_path()).ok() != self.published {
            return;
        }
        if self.restore_index(snap).is_err() {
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
    }

    /// Put the state file's index entries back to `snap`'s, only while they are the ones this step
    /// left. Git offers no compare-and-write, so the comparison comes right before the write.
    fn restore_index(&self, snap: &Snapshot) -> R<()> {
        let now = self.index_entries()?;
        if now == snap.index {
            return Ok(());
        }
        let own = match &self.staged {
            Some(staged) => now == *staged,
            // the staging itself failed: it may have staged the published file all the same
            None => {
                let blob = self.run_git(&["git", "hash-object", "--", DEFAULT_STATE_PATH], None)?;
                matches!(&now[..], [e] if e.stage == "0" && e.oid == py_strip(&blob))
            }
        };
        if !own {
            return Ok(());
        }
        self.write_index(&snap.index)
    }

    /// Make `entries` the state file's index entries. One git call, so one replacement of the
    /// index, except for an intent to add, which only `git add` can record.
    fn write_index(&self, entries: &[IndexEntry]) -> R<()> {
        const PATH: &str = DEFAULT_STATE_PATH;
        // core.ignoreStat would mark every entry written here as assume-unchanged
        let update = ["git", "-c", "core.ignoreStat=false", "update-index"];
        let mut argv = update.to_vec();
        let remove = [&update[..], &["--force-remove", "--", PATH]].concat();
        let entry = match entries {
            [] => return self.run_git(&remove, None).map(drop),
            [entry] if entry.stage == "0" => entry,
            unmerged => {
                let mut lines = format!("0 {}\t{PATH}\0", "0".repeat(unmerged[0].oid.len()));
                for e in unmerged {
                    lines += &format!("{} {} {}\t{PATH}\0", e.mode, e.oid, e.stage);
                }
                argv.extend(["-z", "--index-info"]);
                return self.run_git(&argv, Some(&lines)).map(drop);
            }
        };
        let info = format!("{},{},{PATH}", entry.mode, entry.oid);
        if entry.intent_to_add {
            self.run_git(&remove, None)?;
            let chmod = if entry.mode == "100755" {
                "--chmod=+x"
            } else {
                "--chmod=-x"
            };
            self.run_git(&["git", "add", "-f", "-N", chmod, "--", PATH], None)?;
            if !entry.skip_worktree && !entry.assume_unchanged {
                return Ok(());
            }
        } else {
            argv.extend(["--add", "--cacheinfo", &info]);
        }
        // each mark applies to the paths after it, in order
        if entry.skip_worktree {
            argv.extend(["--skip-worktree", PATH]);
        }
        if entry.assume_unchanged {
            argv.extend(["--assume-unchanged", PATH]);
        }
        self.run_git(&argv, None).map(drop)
    }
}

/// Run `body` with the step's locks: the lifecycle lock of `lifecycle` first, for the whole body,
/// when given; the state lock only inside each [`Txn::publish`]. A failure (an error or a panic)
/// after [`Txn::publish_for_commit`] and before a commit lands restores the state file and its
/// index entries, under the state lock.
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
            staged: None,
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

    use crate::git::{start_thread, GitCommand, GitOutput, RunFailure, SystemGit};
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
            staged: None,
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

    /// What the index says of the state file: its entries with their marks, and whether a
    /// comparison that leaves intents to add out shows the path.
    fn index_of(dir: &Path) -> String {
        sh(
            dir,
            &["ls-files", "--stage", "-v", "--", DEFAULT_STATE_PATH],
        ) + &sh(
            dir,
            &[
                "diff-index",
                "--cached",
                "--ita-invisible-in-index",
                EMPTY_BLOB_AND_TREE[0].1,
                "--",
                DEFAULT_STATE_PATH,
            ],
        )
    }

    /// Stage the state file as the scoped staging does: a new entry, without marks.
    fn stage_entry(dir: &Path) {
        let blob = sh(dir, &["hash-object", "-w", DEFAULT_STATE_PATH]);
        let info = format!("100644,{},{DEFAULT_STATE_PATH}", blob.trim());
        sh(dir, &["update-index", "--add", "--cacheinfo", &info]);
    }

    fn index_info(dir: &Path, lines: &str) {
        let git = SystemGit::default();
        let argv = [
            "git",
            "-c",
            "core.ignoreStat=false",
            "update-index",
            "--index-info",
        ];
        run_bytes(&git, &argv, dir, GitEnv::Inherit, Some(lines.as_bytes())).unwrap();
    }

    #[test]
    fn a_failed_step_restores_every_form_of_index_entry() {
        const P: &str = DEFAULT_STATE_PATH;
        let unmerged = |stages: &'static [(u8, &str)]| {
            let stages: Vec<(u8, String)> =
                stages.iter().map(|(n, m)| (*n, (*m).to_owned())).collect();
            move |dir: &Path| {
                let blob = |text: &str| {
                    std::fs::write(dir.join("side"), text).unwrap();
                    sh(dir, &["hash-object", "-w", "side"]).trim().to_owned()
                };
                let mut lines = format!("0 {}\t{P}\n", "0".repeat(40));
                for (stage, mode) in &stages {
                    let oid = blob(&format!("side {stage}"));
                    lines += &format!("{mode} {oid} {stage}\t{P}\n");
                }
                index_info(dir, &lines);
            }
        };
        let marks = |marks: &'static [&str]| {
            move |dir: &Path| {
                for mark in marks {
                    sh(dir, &["update-index", mark, P]);
                }
            }
        };
        let intent = |marks: &'static [&str], chmod: &'static str| {
            move |dir: &Path| {
                sh(dir, &["rm", "-q", "--cached", P]);
                sh(dir, &["add", "-N", chmod, "--", P]);
                for mark in marks {
                    sh(dir, &["update-index", mark, P]);
                }
            }
        };
        type Setup = Box<dyn Fn(&Path)>;
        let forms: Vec<(&str, Setup)> = vec![
            ("clean", Box::new(|_: &Path| ())),
            (
                "absent",
                Box::new(|d: &Path| drop(sh(d, &["rm", "-q", "--cached", P]))),
            ),
            (
                "mode",
                Box::new(|d: &Path| drop(sh(d, &["update-index", "--chmod=+x", P]))),
            ),
            (
                "both sides",
                Box::new(unmerged(&[(1, "100644"), (2, "100755"), (3, "100644")])),
            ),
            (
                "deleted by them",
                Box::new(unmerged(&[(1, "100644"), (2, "100644")])),
            ),
            (
                "deleted by us",
                Box::new(unmerged(&[(1, "100644"), (3, "100755")])),
            ),
            (
                "added by both",
                Box::new(unmerged(&[(2, "100644"), (3, "100644")])),
            ),
            ("added by us", Box::new(unmerged(&[(2, "100644")]))),
            ("added by them", Box::new(unmerged(&[(3, "100644")]))),
            ("base only", Box::new(unmerged(&[(1, "100644")]))),
            ("skip", Box::new(marks(&["--skip-worktree"]))),
            ("assume", Box::new(marks(&["--assume-unchanged"]))),
            (
                "two marks",
                Box::new(marks(&["--skip-worktree", "--assume-unchanged"])),
            ),
            ("intent", Box::new(intent(&[], "--chmod=-x"))),
            ("intent, mode", Box::new(intent(&[], "--chmod=+x"))),
            (
                "intent, marks",
                Box::new(intent(
                    &["--skip-worktree", "--assume-unchanged"],
                    "--chmod=-x",
                )),
            ),
        ];
        for (name, setup) in &forms {
            let dir = repo("txn-forms");
            // every entry this user's git writes would be marked assume-unchanged
            sh(&dir, &["config", "core.ignoreStat", "true"]);
            sh(&dir, &["update-index", "--no-assume-unchanged", P]);
            setup(&dir);
            let before = (index_of(&dir), std::fs::read(dir.join(P)).unwrap());
            let git = SystemGit::default();
            let result: Result<(), StepError> =
                with_locks(&git, &SystemTempRoot, &dir, None, |txn| {
                    txn.publish_for_commit(write_x)?;
                    stage_entry(&dir);
                    assert_ne!(index_of(&dir), before.0, "{name}");
                    txn.note_staged();
                    Err(crate::step_cli::refusal("X", "refused"))
                });
            assert!(result.is_err());
            let after = (index_of(&dir), std::fs::read(dir.join(P)).unwrap());
            assert_eq!(after, before, "{name}");
        }
    }

    #[test]
    fn index_entries_that_changed_after_the_staging_stay() {
        let dir = repo("txn-other-entry");
        let git = SystemGit::default();
        let result: Result<(), StepError> = with_locks(&git, &SystemTempRoot, &dir, None, |txn| {
            txn.publish_for_commit(write_x)?;
            stage_entry(&dir);
            txn.note_staged();
            sh(&dir, &["update-index", "--chmod=+x", DEFAULT_STATE_PATH]);
            Err(crate::step_cli::refusal("X", "refused"))
        });
        assert!(result.is_err());
        assert!(index_of(&dir).starts_with("H 100755 "));
    }

    #[test]
    fn index_entries_that_cannot_be_read_refuse_before_the_write() {
        let dir = repo("txn-unread");
        let before = std::fs::read(dir.join(DEFAULT_STATE_PATH)).unwrap();
        std::fs::write(dir.join(".git/index"), "no index").unwrap();
        let git = SystemGit::default();
        let result: Result<(), StepError> = with_locks(&git, &SystemTempRoot, &dir, None, |txn| {
            txn.publish_for_commit(write_x)?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(dir.join(DEFAULT_STATE_PATH)).unwrap(), before);
    }

    /// Has the system refuse the `nth` thread of a `git commit`.
    struct RefusedThread(SystemGit, usize);

    impl GitRunner for RefusedThread {
        fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
            let commit = cmd.args.first().is_some_and(|a| a == "commit");
            let started = std::cell::Cell::new(0);
            self.0.run_with(cmd, &|job| {
                if commit && started.replace(started.get() + 1) == self.1 {
                    return Err(std::io::Error::from_raw_os_error(11));
                }
                start_thread(job)
            })
        }
    }

    #[test]
    fn a_refused_thread_leaves_no_commit_behind() {
        for nth in 0..2 {
            let dir = repo("txn-thread");
            // written by another program, so that no thread here holds it open when git runs it
            let script = "mkdir -p .git/hooks && cd .git/hooks && \
                printf '#!/bin/sh\\n: > .git/ran\\nsleep 1\\n' > pre-commit && chmod +x pre-commit";
            let made = std::process::Command::new("sh")
                .args(["-c", script])
                .current_dir(&*dir)
                .status();
            assert!(made.unwrap().success());
            let state = || {
                (
                    sh(&dir, &["rev-parse", "HEAD"]),
                    index_of(&dir),
                    std::fs::read(dir.join(DEFAULT_STATE_PATH)).unwrap(),
                )
            };
            let before = state();
            let git = RefusedThread(SystemGit::default(), nth);
            let result: Result<String, StepError> =
                with_locks(&git, &SystemTempRoot, &dir, None, |txn| {
                    txn.publish_for_commit(write_x)?;
                    sh(&dir, &["add", "--", DEFAULT_STATE_PATH]);
                    Ok(txn.commit(&commit_argv("s", &[], &["T: 1".into()]))?)
                });
            let Err(StepError::Raised(error)) = result else {
                panic!("the step fails");
            };
            assert_eq!(error.class_name(), "BlockingIOError");
            std::thread::sleep(std::time::Duration::from_millis(2000));
            assert!(!dir.join(".git/ran").exists(), "git commit never ran");
            assert_eq!(state(), before);
        }
    }
}
