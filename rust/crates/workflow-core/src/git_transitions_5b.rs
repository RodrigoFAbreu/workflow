//! The git- and IO-reaching helpers and transitions of `workflow_state.py` (port
//! step 5b: 38 functions, plus `_working_tree_diverges_from_commit`, held back from
//! slice 5a). Each function names its Python original and line (Workflow 2.29.17);
//! every git call goes through the 4a seam ([`crate::git`]) and the files through the
//! 3d primitives ([`crate::claims_io`], [`crate::state_io`]), which these functions
//! reuse and never re-implement.
//!
//! Parameters that Python stores or prints as they came (`_build_claim_record`'s fields,
//! `_release_guard_path_locked`'s ids, a claim, a census, a witness) are `serde_json`
//! [`Value`]s, so a hand-edited document of the wrong type raises Python's `TypeError`,
//! `AttributeError` or `KeyError` text (D-011). Identifiers that every call site takes
//! from a command line or a state key (`work_item_id`, `gap_oid`) are `&str`; the parity
//! shim ([`crate::git_transitions_5b_ops`]) raises Python's `AttributeError` of
//! `.encode()` for any other type before it calls them.
//!
//! The three mappings of `any_protected_path_*` are passed as their key lists: Python only
//! asks `path in mapping` and iterates the prefix mappings, and the callers validate them
//! (`_validate_exclusion_prefixes`) before this point.
//!
//! `_publish_guard` takes a guard body whose `lease_id` is a str: the body is built by the
//! library itself (`uuid4().hex`), so another type is outside the parity domain (D-007);
//! the process-global registry of 3d is keyed by str.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::claims_io::{local_identity_observation, read_claim_bytes, validate_worktree_identity};
use crate::constants::{
    ACTIVATION_ROLLBACK_PREDECESSOR, CLAIMS_RELDIR, CLAIM_SCHEMA_VERSION,
    IDENTITY_GAP_AUTHORIZATIONS_RELDIR, IDENTITY_GAP_LOCK_RELPATH, INSTALLATION_RECORD_PATH,
    LIFECYCLE_MIN_RELEASE, STATE_WRITER_SURFACE_PREFIXES, TECHNICAL_APPROVAL_COMMIT_FIELDS,
    WORKTREE_IDENTITY_PATH,
};
use crate::errors::{Attr, WorkflowError};
use crate::fingerprint::classify_path_implementation_stage;
use crate::git::{run_text, GitEnv, GitRunner};
use crate::git_fingerprint::hash_object;
use crate::git_state::{
    checkpoint_status_at_commit, identity_query_at_commit, is_ancestor, sha256_hex,
    DEFAULT_STATE_PATH,
};
use crate::git_transitions as t;
use crate::ids::IdSource;
use crate::pyconst::Lit;
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_lt, py_sorted, py_subscript, Hashing};
use crate::pyfmt::os::{
    path_text, py_is_dir, py_is_file, py_is_symlink, py_join, py_realpath, read_bytes,
    unlink_missing_ok,
};
use crate::pyfmt::{py_eq, py_repr_str, py_repr_value, py_type_name};
use crate::state_io::{
    drop_guard_lock, held_primitives, loads_raw, note_primitive_acquired, note_primitive_released,
    LoadFail,
};
use crate::state_reader::{load_json, py_path_str};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn unavailable(msg: String) -> Error {
    Error::workflow("CheckpointOwnershipUnavailableError", msg)
}

fn str_value(s: &str) -> Value {
    Value::String(s.to_owned())
}

/// `hashlib.sha256(text.encode()).hexdigest()`, the "token, not a path" of every claim file.
fn token_of(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

/// `.encode()` of a value that must be a str: the `AttributeError` of any other type.
pub fn encode_arg(value: &Value) -> R<&str> {
    match value {
        Value::String(s) => Ok(s),
        other => Err(Error::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'encode'", py_type_name(other)),
        )),
    }
}

/// An argument of a git argv that Python only tests for truthiness before it reaches
/// `subprocess`: any value but a str is the `TypeError` of `os.fsencode` (hand-edited
/// `reviewed_implementation_head`, `reviewed_content_commit`).
pub fn fspath_arg(value: &Value) -> R<&str> {
    match value {
        Value::String(s) => Ok(s),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "expected str, bytes or os.PathLike object, not {}",
                py_type_name(other)
            ),
        )),
    }
}

// ---------------------------------------------------------------------------
// The index and the dirty paths.
// ---------------------------------------------------------------------------

/// `assert_plan_approval_index_clean(repo_root)` (workflow_state.py:2796): `git diff
/// --cached HEAD` must name nothing, else `DirtyIndexBeforeStagingError`.
pub fn assert_plan_approval_index_clean(git: &dyn GitRunner, repo_root: &Path) -> R<()> {
    let already = t::git_path_set(
        git,
        &[
            "git",
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            "--cached",
            "HEAD",
        ],
        repo_root,
    )?;
    if already.is_empty() {
        return Ok(());
    }
    Err(Error::workflow(
        "DirtyIndexBeforeStagingError",
        format!(
            "Git index already differs from HEAD before staging began: {} -- \
             resolve or unstage these first. A staged `git mv` of a protected path is the \
             usual cause: unstage both sides (`git --literal-pathspecs restore --staged -- \
             <old> <new>`), keep \
             the rename in the working tree, and re-run -- the approval commit stages the \
             removal and the addition itself",
            t::repr_sorted(&already)
        ),
    ))
}

/// `_hash_dirty_paths(repo_root)` (workflow_state.py:5437): `(path, sha256)` of every dirty
/// path that is a file now, in sorted path order; a deleted path is omitted.
pub fn hash_dirty_paths(git: &dyn GitRunner, repo_root: &Path) -> R<Vec<(String, String)>> {
    let mut entries = Vec::new();
    for path in t::dirty_paths(git, repo_root)? {
        let full = py_join(repo_root, Path::new(&path));
        if !py_is_file(&full) {
            continue;
        }
        let bytes = read_bytes(&full).map_err(|e| Error::Workflow(e.exception(&full)))?;
        entries.push((path, sha256_hex(&bytes)));
    }
    Ok(entries)
}

/// The four key lists the implementation-stage classifier reads (`path in mapping`, the prefix
/// mappings iterated).
#[derive(Debug, Clone, Copy)]
pub struct PathClasses<'a> {
    pub protected_paths: &'a [&'a str],
    pub protected_prefixes: &'a [&'a str],
    pub excluded_paths: &'a [&'a str],
    pub excluded_prefixes: &'a [&'a str],
}

impl PathClasses<'_> {
    /// `fingerprint.classify_path_implementation_stage(path, ...) == "protected"`.
    fn is_protected(&self, path: &str) -> R<bool> {
        Ok(classify_path_implementation_stage(
            path,
            self.protected_paths,
            self.protected_prefixes,
            self.excluded_paths,
            self.excluded_prefixes,
        )? == "protected")
    }
}

/// `any_protected_path_dirty(repo_root, protected_paths, protected_prefixes, excluded_paths,
/// excluded_prefixes)` (workflow_state.py:10089): is any dirty path `protected`? A dirty
/// path neither set names is `UnclassifiedPathError`, in sorted order, before any later
/// protected path is reached.
pub fn any_protected_path_dirty(
    git: &dyn GitRunner,
    repo_root: &Path,
    classes: &PathClasses<'_>,
) -> R<bool> {
    for path in t::dirty_paths(git, repo_root)? {
        if classes.is_protected(&path)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `any_protected_path_changed_since(repo_root, base, head, ...)`
/// (workflow_state.py:10118): the committed-history counterpart.
pub fn any_protected_path_changed_since(
    git: &dyn GitRunner,
    repo_root: &Path,
    base: &str,
    head: &str,
    classes: &PathClasses<'_>,
) -> R<bool> {
    for path in t::changed_paths_between(git, repo_root, base, head)? {
        if classes.is_protected(&path)? {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------
// Worktree identity and origination.
// ---------------------------------------------------------------------------

/// `verify_dirty_resume_safety(repo_root, work_item_id, *, path=WORKTREE_IDENTITY_PATH)`
/// (workflow_state.py:5563): this worktree's own identity document must exist, record this
/// worktree, and carry an entry for the work item.
pub fn verify_dirty_resume_safety(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    path: &Path,
) -> R<()> {
    let full_path = py_join(repo_root, path);
    let Some(data) = load_json(&full_path)? else {
        return Err(Error::workflow(
            "WorktreeIdentityMissingError",
            format!(
                "{} not found -- cannot resume {}'s IN_PROGRESS checkpoint from a worktree \
                 with no local identity record",
                path_text(path),
                py_repr_value(work_item_id)
            ),
        ));
    };
    validate_worktree_identity(&data)?;
    let (repo_root_id, git_common_dir, worktree_root) = t::git_identity(git, repo_root)?;
    let recorded = [
        py_subscript(&data, "repo_root")?,
        py_subscript(&data, "git_common_dir")?,
        py_subscript(&data, "worktree_root")?,
    ];
    let here = [repo_root_id, git_common_dir, worktree_root];
    if !recorded
        .iter()
        .zip(&here)
        .all(|(r, h)| py_eq(r, &Value::String(h.clone())))
    {
        return Err(Error::workflow(
            "WorktreeIdentityMismatchError",
            format!(
                "{} records a different worktree's identity than this one -- resume {}'s \
                 IN_PROGRESS checkpoint from the worktree that started it",
                path_text(path),
                py_repr_value(work_item_id)
            ),
        ));
    }
    // `work_item_id not in <dict>`: a list or dict id is unhashable, any other non-str is absent.
    py_key(work_item_id, Hashing::DictKey)?;
    let expected = py_get(&data, "expected_dirty_paths_by_work_item")?;
    let listed = matches!(
        (expected, work_item_id),
        (Some(Value::Object(m)), Value::String(id)) if m.contains_key(id)
    );
    if !listed {
        return Err(Error::workflow(
            "WorktreeIdentityMissingError",
            format!(
                "{} has no expected_dirty_paths_by_work_item entry for {} -- this worktree \
                 never started (or lost the record for) this work item's IN_PROGRESS checkpoint",
                path_text(path),
                py_repr_value(work_item_id)
            ),
        ));
    }
    Ok(())
}

fn py_str_of(v: &Value) -> String {
    crate::pyfmt::py_str_value(v)
}

fn evidence_object(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_owned(), v);
    }
    Value::Object(m)
}

/// `checkpoint_origination_provable(repo_root, work_item_id, checkpoint_id, *,
/// state_rel_path=None)` (workflow_state.py:5737): the evidence dict of an admission, or
/// `CheckpointOriginationUnprovableError` (with the evidence) when any commit of the
/// reference observes the checkpoint `IN_PROGRESS` or cannot be decided.
pub fn checkpoint_origination_provable(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: &str,
    state_rel_path: Option<&str>,
) -> R<Value> {
    let state_rel_path = match state_rel_path {
        Some(p) if !p.is_empty() => p,
        _ => DEFAULT_STATE_PATH,
    };
    let commits = t::origination_reference_commits(git, repo_root, state_rel_path)?;
    let examined = Value::from(commits.len());
    if commits.is_empty() {
        return Ok(evidence_object(vec![
            ("decision", str_value("admit")),
            ("route", str_value("no_reference_commits")),
            ("state_rel_path", str_value(state_rel_path)),
            ("examined_commits", Value::from(0)),
        ]));
    }
    let mut observed: Option<Value> = None;
    let mut undecidable: Option<Value> = None;
    for commit in &commits {
        let (outcome, detail) = checkpoint_status_at_commit(
            git,
            repo_root,
            commit,
            work_item_id,
            checkpoint_id,
            state_rel_path,
        )?;
        if outcome == "in_progress" && observed.is_none() {
            observed = Some(detail);
        } else if outcome == "undecidable" && undecidable.is_none() {
            undecidable = Some(detail);
        }
    }
    if let Some(observed) = observed {
        let commit = py_subscript(&observed, "commit")?.clone();
        return Err(Error::Workflow(
            WorkflowError::checkpoint_origination_unprovable(
                format!(
                    "{} checkpoint {} is IN_PROGRESS at commit {} in the origination \
                     reference -- a checkout, merge, or reset could have supplied this \
                     worktree's own IN_PROGRESS state, so automatic resume cannot be \
                     trusted (D-Checkpoint-Ownership's explicit-takeover escape is not yet \
                     implemented -- stop and reconcile manually)",
                    py_repr_str(work_item_id),
                    py_repr_str(checkpoint_id),
                    py_str_of(&commit)
                ),
                evidence_object(vec![
                    ("route", str_value("observed")),
                    ("commit", commit),
                    ("status", str_value("IN_PROGRESS")),
                    ("state_rel_path", str_value(state_rel_path)),
                    ("examined_commits", examined),
                ]),
            ),
        ));
    }
    if let Some(undecidable) = undecidable {
        let commit = py_subscript(&undecidable, "commit")?.clone();
        let reason = py_subscript(&undecidable, "reason")?.clone();
        return Err(Error::Workflow(
            WorkflowError::checkpoint_origination_unprovable(
                format!(
                    "{} checkpoint {}'s origination reference contains an undecidable \
                     commit ({}: {}) -- origination is unprovable, not proved",
                    py_repr_str(work_item_id),
                    py_repr_str(checkpoint_id),
                    py_str_of(&commit),
                    py_str_of(&reason)
                ),
                evidence_object(vec![
                    ("route", str_value("undecidable")),
                    ("commit", commit),
                    ("reason", reason),
                    ("state_rel_path", str_value(state_rel_path)),
                    ("examined_commits", examined),
                ]),
            ),
        ));
    }
    Ok(evidence_object(vec![
        ("decision", str_value("admit")),
        ("route", str_value("scanned_all_decidable")),
        ("state_rel_path", str_value(state_rel_path)),
        ("examined_commits", examined),
    ]))
}

/// `_scan_identity_reference(repo_root, work_item_id, checkpoint_id=None, *,
/// state_rel_path=None)` (workflow_state.py:9703): WFR-66's scan of every commit of the
/// origination reference for the queried key.
pub fn scan_identity_reference(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    checkpoint_id: Option<&str>,
    state_rel_path: Option<&str>,
) -> R<Value> {
    let state_rel_path = match state_rel_path {
        Some(p) if !p.is_empty() => p,
        _ => DEFAULT_STATE_PATH,
    };
    let wid = str_value(work_item_id);
    let cid = checkpoint_id.map_or(Value::Null, str_value);
    let commits = match t::origination_reference_commits(git, repo_root, state_rel_path) {
        Ok(c) => c,
        Err(Error::Workflow(exc)) if exc.class() == "CheckpointOriginationUnprovableError" => {
            return Err(Error::Workflow(
                WorkflowError::identity_reference_undecidable(
                    format!(
                        "the identity reference could not be resolved for {}: {}",
                        py_repr_str(state_rel_path),
                        exc.message()
                    ),
                    evidence_object(vec![
                        ("route", str_value("undecidable")),
                        ("work_item_id", wid),
                        ("checkpoint_id", cid),
                        ("state_rel_path", str_value(state_rel_path)),
                        ("examined_commits", Value::from(0)),
                        ("reference_unresolvable", Value::Bool(true)),
                        ("undecidable_commits", Value::Array(Vec::new())),
                    ]),
                ),
            ));
        }
        Err(other) => return Err(other),
    };
    let examined = Value::from(commits.len());
    if commits.is_empty() {
        return Ok(evidence_object(vec![
            ("decision", str_value("admit")),
            ("route", str_value("no_reference_commits")),
            ("work_item_id", wid),
            ("checkpoint_id", cid),
            ("state_rel_path", str_value(state_rel_path)),
            ("examined_commits", Value::from(0)),
        ]));
    }
    let mut observed: Option<Value> = None;
    let mut undecidable_commits: Vec<Value> = Vec::new();
    for commit in &commits {
        let (outcome, detail) = identity_query_at_commit(
            git,
            repo_root,
            commit,
            state_rel_path,
            work_item_id,
            checkpoint_id,
        )?;
        if outcome == "observed" && observed.is_none() {
            observed = Some(detail);
        } else if outcome == "undecidable" {
            undecidable_commits.push(evidence_object(vec![
                ("commit", py_subscript(&detail, "commit")?.clone()),
                (
                    "failure_class",
                    py_subscript(&detail, "failure_class")?.clone(),
                ),
            ]));
        }
    }
    if let Some(observed) = observed {
        return Ok(evidence_object(vec![
            ("decision", str_value("observed")),
            ("commit", py_subscript(&observed, "commit")?.clone()),
            ("reason", py_subscript(&observed, "reason")?.clone()),
            ("work_item_id", wid),
            ("checkpoint_id", cid),
            ("state_rel_path", str_value(state_rel_path)),
            ("examined_commits", examined),
        ]));
    }
    if !undecidable_commits.is_empty() {
        let mut identity = py_repr_str(work_item_id);
        if let Some(c) = checkpoint_id {
            identity.push('/');
            identity.push_str(&py_repr_str(c));
        }
        return Err(Error::Workflow(
            WorkflowError::identity_reference_undecidable(
                format!(
                    "the identity reference for {identity} is undecidable at {} commit(s) -- \
                 neither observed nor provably never observed; \
                 authorize_identity_reference_gap is the one explicit, evidence-bound escape",
                    undecidable_commits.len()
                ),
                evidence_object(vec![
                    ("route", str_value("undecidable")),
                    ("work_item_id", wid),
                    ("checkpoint_id", cid),
                    ("state_rel_path", str_value(state_rel_path)),
                    ("examined_commits", examined),
                    ("reference_unresolvable", Value::Bool(false)),
                    ("undecidable_commits", Value::Array(undecidable_commits)),
                ]),
            ),
        ));
    }
    Ok(evidence_object(vec![
        ("decision", str_value("admit")),
        ("route", str_value("scanned_all_decidable")),
        ("work_item_id", wid),
        ("checkpoint_id", cid),
        ("state_rel_path", str_value(state_rel_path)),
        ("examined_commits", examined),
    ]))
}

/// `claim_is_this_worktree(repo_root, claim)` (workflow_state.py:6121): does the claim record
/// name this worktree? A claim that is not a dict is `AttributeError` (after the git calls).
pub fn claim_is_this_worktree(git: &dyn GitRunner, repo_root: &Path, claim: &Value) -> R<bool> {
    let (repo_root_id, common, worktree_root) = t::git_identity(git, repo_root)?;
    let mut recorded = Vec::with_capacity(3);
    for key in ["repo_root", "git_common_dir", "worktree_root"] {
        recorded.push(py_get(claim, key)?.cloned().unwrap_or(Value::Null));
    }
    Ok([repo_root_id, common, worktree_root]
        .iter()
        .zip(&recorded)
        .all(|(h, r)| py_eq(r, &Value::String(h.clone()))))
}

/// The fields `_build_claim_record` stores as they came.
pub struct ClaimFields<'a> {
    pub work_item_id: &'a Value,
    pub checkpoint_id: &'a Value,
    pub now: &'a Value,
    pub adopted: &'a Value,
    /// `None` and JSON `null` both omit `taken_over_from`.
    pub taken_over_from: Option<&'a Value>,
    pub takeover_count: &'a Value,
    /// `list(previous_owner_tokens)`: any iterable.
    pub previous_owner_tokens: &'a Value,
}

/// `_build_claim_record(repo_root, work_item_id, checkpoint_id, now, *, adopted=False,
/// taken_over_from=None, takeover_count=0, previous_owner_tokens=())`
/// (workflow_state.py:6132). The owner token is `secrets.token_hex(16)`, drawn from `ids`.
pub fn build_claim_record(
    git: &dyn GitRunner,
    ids: &dyn IdSource,
    repo_root: &Path,
    fields: &ClaimFields<'_>,
) -> R<Value> {
    let (repo_root_id, common, worktree_root) = t::git_identity(git, repo_root)?;
    let worktree_git_dir = t::worktree_git_dir(git, repo_root)?;
    let token = ids.next_hex()?;
    let previous = Value::Array(py_iter(fields.previous_owner_tokens)?);
    let mut record = Map::new();
    record.insert("schema_version".into(), Value::from(CLAIM_SCHEMA_VERSION));
    record.insert("work_item_id".into(), fields.work_item_id.clone());
    record.insert("checkpoint_id".into(), fields.checkpoint_id.clone());
    record.insert("repo_root".into(), Value::String(repo_root_id));
    record.insert("git_common_dir".into(), Value::String(common));
    record.insert("worktree_root".into(), Value::String(worktree_root));
    record.insert("worktree_git_dir".into(), Value::String(worktree_git_dir));
    record.insert("claimed_at".into(), fields.now.clone());
    record.insert("adopted".into(), fields.adopted.clone());
    record.insert("owner_token".into(), Value::String(token));
    record.insert("takeover_count".into(), fields.takeover_count.clone());
    record.insert("previous_owner_tokens".into(), previous);
    if let Some(from) = fields.taken_over_from.filter(|v| !v.is_null()) {
        record.insert("taken_over_from".into(), from.clone());
    }
    Ok(Value::Object(record))
}

/// `_here_identity(repo_root)` (workflow_state.py:8936): `{root, git_dir, branch}`.
pub fn here_identity(git: &dyn GitRunner, repo_root: &Path) -> R<Value> {
    let (_, _, worktree_root) = t::git_identity(git, repo_root)?;
    let git_dir = t::worktree_git_dir(git, repo_root)?;
    let branch = t::symbolic_head_branch(git, repo_root)?;
    Ok(evidence_object(vec![
        ("root", Value::String(worktree_root)),
        ("git_dir", Value::String(git_dir)),
        ("branch", branch.map_or(Value::Null, Value::String)),
    ]))
}

// ---------------------------------------------------------------------------
// The claims directory and the files in it.
// ---------------------------------------------------------------------------

fn common_dir_child(git: &dyn GitRunner, repo_root: &Path, rel: &str) -> R<PathBuf> {
    let (_, common, _) = t::git_identity(git, repo_root)?;
    Ok(py_join(Path::new(&common), Path::new(rel)))
}

/// `claims_dir(repo_root)` (workflow_state.py:5889): `<git common dir>/CLAIMS_RELDIR`.
pub fn claims_dir(git: &dyn GitRunner, repo_root: &Path) -> R<PathBuf> {
    common_dir_child(git, repo_root, CLAIMS_RELDIR)
}

fn claims_file(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
    suffix: &str,
) -> R<PathBuf> {
    let token = token_of(work_item_id);
    Ok(py_join(
        &claims_dir(git, repo_root)?,
        Path::new(&format!("{token}{suffix}")),
    ))
}

/// `claim_path(repo_root, work_item_id)` (workflow_state.py:5894).
pub fn claim_path(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<PathBuf> {
    claims_file(git, repo_root, work_item_id, ".json")
}

/// `guard_path(repo_root, work_item_id)` (workflow_state.py:5904).
pub fn guard_path(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<PathBuf> {
    claims_file(git, repo_root, work_item_id, ".lease")
}

/// `guard_mutation_lock_path(repo_root, work_item_id)` (workflow_state.py:5913).
pub fn guard_mutation_lock_path(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<PathBuf> {
    claims_file(git, repo_root, work_item_id, ".guardlock")
}

/// `lifecycle_lock_path(repo_root, work_item_id)` (workflow_state.py:7854).
pub fn lifecycle_lock_path(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<PathBuf> {
    claims_file(git, repo_root, work_item_id, ".lifecycle.lock")
}

/// `amendment_witness_path(repo_root, work_item_id)` (workflow_state.py:7859).
pub fn amendment_witness_path(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<PathBuf> {
    claims_file(git, repo_root, work_item_id, ".amendment.json")
}

/// `identity_gap_authorizations_dir(repo_root)` (workflow_state.py:9810).
pub fn identity_gap_authorizations_dir(git: &dyn GitRunner, repo_root: &Path) -> R<PathBuf> {
    common_dir_child(git, repo_root, IDENTITY_GAP_AUTHORIZATIONS_RELDIR)
}

/// `identity_gap_lock_path(repo_root)` (workflow_state.py:9824).
pub fn identity_gap_lock_path(git: &dyn GitRunner, repo_root: &Path) -> R<PathBuf> {
    common_dir_child(git, repo_root, IDENTITY_GAP_LOCK_RELPATH)
}

/// `identity_gap_authorization_path(repo_root, gap_oid)` (workflow_state.py:9815): named by a
/// digest of the digest.
pub fn identity_gap_authorization_path(
    git: &dyn GitRunner,
    repo_root: &Path,
    gap_oid: &str,
) -> R<PathBuf> {
    let token = token_of(gap_oid);
    Ok(py_join(
        &identity_gap_authorizations_dir(git, repo_root)?,
        Path::new(&format!("{token}.json")),
    ))
}

/// `read_guard(repo_root, work_item_id)` (workflow_state.py:6762): the guard body, `None`
/// when absent; torn, unreadable and malformed guards are `CheckpointOwnershipUnavailableError`.
pub fn read_guard(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<Option<Value>> {
    let path = guard_path(git, repo_root, work_item_id)?;
    let Some(raw) = read_claim_bytes(&path)? else {
        return Ok(None);
    };
    let data = match loads_raw(&raw) {
        Ok(v) => v,
        Err(LoadFail::Other(e)) => return Err(e.into()),
        Err(LoadFail::Decode(text)) | Err(LoadFail::Unicode(text)) => {
            return Err(unavailable(format!(
                "{} exists but could not be read as JSON ({text}) -- refusing to mutate \
                 checkpoint state behind an undecidable mutation guard",
                path_text(&path)
            )));
        }
    };
    let lease_is_str =
        matches!(&data, Value::Object(m) if matches!(m.get("lease_id"), Some(Value::String(_))));
    if !lease_is_str {
        return Err(unavailable(format!(
            "{} is not a well-formed mutation guard",
            path_text(&path)
        )));
    }
    Ok(Some(data))
}

/// `_publish_guard(repo_root, work_item_id, body)` (workflow_state.py:6781): publishes the
/// guard exclusively, locked under its lease, and records primitive `"5"`.
pub fn publish_guard(
    git: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &str,
    body: &Value,
) -> R<()> {
    let path = guard_path(git, repo_root, work_item_id)?;
    let lease = py_subscript(body, "lease_id")?;
    let Value::String(lease) = lease else {
        return Err(Error::builtin(
            "TypeError",
            "a guard body's lease_id must be a str (outside the parity domain, D-007)",
        ));
    };
    crate::claims_io::publish_claim_exclusive(&path, body, Some(lease), temp)?;
    note_primitive_acquired("5", lease);
    Ok(())
}

/// `_release_guard_path_locked(repo_root, work_item_id, lease_id)`
/// (workflow_state.py:6979): compare-and-delete on the lease id; the caller holds the
/// guard-mutation lock. An absent or empty lease id is a refusal; an undecidable guard is left in place.
pub fn release_guard_path_locked(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    lease_id: &Value,
) -> R<()> {
    let lease = match lease_id {
        Value::String(s) if !s.is_empty() => s.as_str(),
        _ => {
            return Err(unavailable(format!(
                "releasing {}'s mutation guard requires the exact lease_id being released, \
                 got {} -- an absent lease id is a refusal, never a wildcard that removes \
                 whatever guard is present",
                py_repr_value(work_item_id),
                py_repr_value(lease_id)
            )));
        }
    };
    let wid = encode_arg(work_item_id)?;
    let path = guard_path(git, repo_root, wid)?;
    let held = match read_guard(git, repo_root, wid) {
        Ok(h) => h,
        Err(e) if e.class_name() == "CheckpointOwnershipUnavailableError" => return Ok(()),
        Err(e) => return Err(e),
    };
    let Some(held) = held else {
        return Ok(());
    };
    if !py_eq(py_subscript(&held, "lease_id")?, lease_id) {
        return Ok(());
    }
    unlink_missing_ok(&path)?;
    drop_guard_lock(Some(lease));
    note_primitive_released("5", lease);
    Ok(())
}

/// `lifecycle_lock_held(repo_root, work_item_id)` (workflow_state.py:7897): does this process
/// hold primitive `"9"` for the work item?
pub fn lifecycle_lock_held(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<bool> {
    let path = path_text(&lifecycle_lock_path(git, repo_root, work_item_id)?);
    Ok(held_primitives()
        .iter()
        .any(|(p, id)| p == "9" && *id == path))
}

/// `assert_lifecycle_lock_held(repo_root, work_item_id)` (workflow_state.py:7902).
pub fn assert_lifecycle_lock_held(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<()> {
    if lifecycle_lock_held(git, repo_root, work_item_id)? {
        return Ok(());
    }
    Err(Error::Workflow(WorkflowError::lifecycle_refusal(
        "LifecycleLockNotHeldError",
        format!(
            "{}: this operation requires the repository-global lifecycle lock (primitive 9) \
             -- call request_plan_amendment_transaction, never \
             state_transaction(request_plan_amendment) directly",
            py_repr_str(work_item_id)
        ),
        None,
    )))
}

/// `read_amendment_witness_bytes(repo_root, work_item_id)` (workflow_state.py:8210): the
/// witness bytes, `None` when absent; an unreadable witness is
/// `AmendmentWitnessUnavailableError` carrying `{"witness_path": ...}`.
pub fn read_amendment_witness_bytes(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &str,
) -> R<Option<Vec<u8>>> {
    let path = amendment_witness_path(git, repo_root, work_item_id)?;
    match read_claim_bytes(&path) {
        Ok(raw) => Ok(raw),
        Err(exc) if exc.class() == "CheckpointOwnershipUnavailableError" => {
            Err(Error::Workflow(WorkflowError::lifecycle_refusal(
                "AmendmentWitnessUnavailableError",
                format!(
                    "the amendment witness {} cannot be read ({}) -- refusing (INV-3)",
                    path_text(&path),
                    exc.message()
                ),
                Some(evidence_object(vec![(
                    "witness_path",
                    Value::String(path_text(&path)),
                )])),
            )))
        }
        Err(other) => Err(other.into()),
    }
}

/// `_witness_sha256(repo_root, work_item_id)` (workflow_state.py:8464): the digest of the
/// witness bytes, of the empty string when there is none.
pub fn witness_sha256(git: &dyn GitRunner, repo_root: &Path, work_item_id: &str) -> R<String> {
    let raw = read_amendment_witness_bytes(git, repo_root, work_item_id)?;
    Ok(sha256_hex(raw.as_deref().unwrap_or(&[])))
}

// ---------------------------------------------------------------------------
// Ownership evidence.
// ---------------------------------------------------------------------------

/// `_ownership_escape_hint(repo_root, work_item_id, claim)` (workflow_state.py:9355): what
/// the operator does next, for an absent, self-owned or foreign claim.
pub fn ownership_escape_hint(
    git: &dyn GitRunner,
    repo_root: &Path,
    work_item_id: &Value,
    claim: Option<&Value>,
) -> R<String> {
    let wid = py_repr_value(work_item_id);
    let Some(claim) = claim else {
        return Ok(format!(
            "no claim exists for {wid} -- the escape for a locally IN_PROGRESS checkpoint \
             this worktree cannot prove it originated is the explicit takeover (take_over_claim)"
        ));
    };
    let shown = |key: &str| -> R<String> {
        Ok(match py_get(claim, key)? {
            Some(v) => py_repr_value(v),
            None => "None".to_owned(),
        })
    };
    if claim_is_this_worktree(git, repo_root, claim)? {
        return Ok(format!(
            "{wid} checkpoint {} is claimed by this worktree ({}); continue it here -- no \
             takeover applies, and nothing needs to be removed by hand",
            shown("checkpoint_id")?,
            shown("worktree_root")?
        ));
    }
    Ok(format!(
        "{wid} checkpoint {} is claimed by worktree {}; resume it there, or take the claim \
         over explicitly (take_over_claim) after reviewing the takeover evidence",
        shown("checkpoint_id")?,
        shown("worktree_root")?
    ))
}

/// `_attach_ownership_evidence(repo_root, exc, work_item_id, claim)`
/// (workflow_state.py:9379): sets `exc.ownership_evidence`, once. A failure part-way leaves
/// whatever was attached before it, as Python does.
pub fn attach_ownership_evidence(
    git: &dyn GitRunner,
    repo_root: &Path,
    exc: &mut WorkflowError,
    work_item_id: &Value,
    claim: Option<&Value>,
) -> R<()> {
    if matches!(exc.attr("ownership_evidence"), Some(Attr::Json(v)) if !v.is_null()) {
        return Ok(());
    }
    let (holder, claimed_checkpoint) = match claim {
        Some(c) => (
            py_get(c, "worktree_root")?.cloned().unwrap_or(Value::Null),
            py_get(c, "checkpoint_id")?.cloned().unwrap_or(Value::Null),
        ),
        None => (Value::Null, Value::Null),
    };
    let escape = ownership_escape_hint(git, repo_root, work_item_id, claim)?;
    exc.set_attr(
        "ownership_evidence",
        Attr::Json(evidence_object(vec![
            ("claim", claim.cloned().unwrap_or(Value::Null)),
            ("holder", holder),
            ("claimed_checkpoint", claimed_checkpoint),
            ("escape", Value::String(escape)),
        ])),
    );
    if !exc.is_a("CheckpointOriginationUnprovableError") {
        return Ok(());
    }
    let claim_state = match claim {
        None => "absent",
        Some(c) if claim_is_this_worktree(git, repo_root, c)? => "self_owned",
        Some(_) => "foreign",
    };
    let local_identity = local_identity_observation(repo_root, Path::new(WORKTREE_IDENTITY_PATH))?;
    let origination = match exc.attr("evidence") {
        Some(Attr::Json(v)) => v.clone(),
        _ => {
            return Err(Error::builtin(
                "AttributeError",
                format!("'{}' object has no attribute 'evidence'", exc.class()),
            ))
        }
    };
    if let Some(Attr::Json(Value::Object(m))) = exc.attr_mut("ownership_evidence") {
        m.insert("local_identity".into(), local_identity);
        m.insert("claim_state".into(), str_value(claim_state));
        m.insert("origination".into(), origination);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Release lag.
// ---------------------------------------------------------------------------

/// `workflow_release_lags(version)` (workflow_state.py:7970): true when the version has no
/// orderable key or sorts below `LIFECYCLE_MIN_RELEASE`.
pub fn workflow_release_lags(version: &Value) -> R<bool> {
    let key = t::workflow_release_version_key(version)?;
    let minimum = t::workflow_release_version_key(&str_value(LIFECYCLE_MIN_RELEASE))?;
    let Some(key) = key else {
        return Ok(true);
    };
    let minimum = minimum.unwrap_or_default();
    Ok(py_lt(&Value::Array(key), &Value::Array(minimum))?)
}

/// `Path(worktree_root)`: the `TypeError` of any type but str.
fn path_arg(value: &Value) -> R<&str> {
    match value {
        Value::String(s) => Ok(s),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "argument should be a str or an os.PathLike object where __fspath__ returns a \
                 str, not '{}'",
                py_type_name(other)
            ),
        )),
    }
}

/// `installed.get("workflow_version") if isinstance(installed, dict) else None`.
fn installed_version(installed: &Value) -> Value {
    match installed {
        Value::Object(m) => m.get("workflow_version").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// `_working_tree_release_is_current(worktree_root)` (workflow_state.py:8643): does the
/// working tree's own installation record name a release at or above `LIFECYCLE_MIN_RELEASE`?
pub fn working_tree_release_is_current(worktree_root: &Value) -> R<bool> {
    let root = path_arg(worktree_root)?;
    let full = py_join(Path::new(root), Path::new(INSTALLATION_RECORD_PATH));
    if root.contains('\0') {
        return Err(Error::builtin("ValueError", "embedded null byte"));
    }
    let Ok(raw) = read_bytes(&full) else {
        return Ok(false);
    };
    let installed = match loads_raw(&raw) {
        Ok(v) => v,
        Err(LoadFail::Other(e)) => return Err(e.into()),
        Err(_) => return Ok(false),
    };
    Ok(!workflow_release_lags(&installed_version(&installed))?)
}

/// `_probe_worktrees(repo_root)` (workflow_state.py:8100): every registered worktree with its
/// `HEAD`-committed installation record's `workflow_version`, and which of them lag.
pub fn probe_worktrees(git: &dyn GitRunner, repo_root: &Path) -> R<Value> {
    let mut worktrees: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for entry in t::registered_worktrees(git, repo_root)? {
        let Some(Value::String(path)) = entry.get("worktree") else {
            continue;
        };
        if entry.contains_key("bare") {
            continue;
        }
        if entry.contains_key("prunable") || !py_is_dir(Path::new(path)) {
            skipped.push(str_value(path));
            continue;
        }
        let branch_ref = match entry.get("branch") {
            Some(Value::String(s)) => s.as_str(),
            _ => "",
        };
        let real = py_realpath(Path::new(path))?;
        let mut record = Map::new();
        record.insert("path".into(), str_value(path));
        record.insert("realpath".into(), Value::String(py_path_str(&real)));
        record.insert(
            "branch".into(),
            branch_ref
                .strip_prefix("refs/heads/")
                .map_or(Value::Null, str_value),
        );
        record.insert(
            "head".into(),
            entry.get("HEAD").cloned().unwrap_or(Value::Null),
        );
        record.insert("version".into(), Value::Null);
        record.insert("lagging".into(), Value::Bool(true));
        let raw = match t::committed_blob(git, Path::new(path), "HEAD", INSTALLATION_RECORD_PATH) {
            Ok(raw) => raw,
            Err(e) if e.class_name() == "LifecycleStateUnreadableError" => None,
            Err(e) => return Err(e),
        };
        if let Some(raw) = raw {
            let version = match loads_raw(&raw) {
                Ok(installed) => installed_version(&installed),
                Err(LoadFail::Other(e)) => return Err(e.into()),
                Err(_) => Value::Null,
            };
            record.insert(
                "lagging".into(),
                Value::Bool(workflow_release_lags(&version)?),
            );
            record.insert("version".into(), version);
        }
        worktrees.push(Value::Object(record));
    }
    let lagging: Vec<Value> = worktrees
        .iter()
        .filter(|w| w.get("lagging") == Some(&Value::Bool(true)))
        .cloned()
        .collect();
    Ok(evidence_object(vec![
        ("worktrees", Value::Array(worktrees)),
        ("skipped", Value::Array(skipped)),
        ("lagging", Value::Array(lagging)),
    ]))
}

// ---------------------------------------------------------------------------
// History.
// ---------------------------------------------------------------------------

fn rollback_predecessor(value: &str) -> Option<&'static str> {
    if let Lit::Map(pairs) = ACTIVATION_ROLLBACK_PREDECESSOR {
        for (key, predecessor) in pairs {
            if let (Lit::Str(k), Lit::Str(p)) = (key, predecessor) {
                if *k == value {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// `(kind, destination_version, commit)` of the latest activation event.
pub type ActivationEvent = (String, Option<String>, String);

/// `find_latest_activation_event(repo_root, head="HEAD")` (workflow_state.py:10174): the
/// most recent `Workflow-Activation` or `Workflow-Rollback` trailer on the first-parent
/// chain, `None` when neither ever landed.
pub fn find_latest_activation_event(
    git: &dyn GitRunner,
    repo_root: &Path,
    head: &str,
) -> R<Option<ActivationEvent>> {
    for commit in t::first_parent_commits_ordered(git, repo_root, head)? {
        let trailers = crate::trailers::commit_trailers(git, repo_root, &commit)?;
        if let Some(value) = trailers.get("Workflow-Activation") {
            return Ok(Some((
                "activation".to_owned(),
                Some(crate::pyfmt::py_strip(value).to_owned()),
                commit,
            )));
        }
        if let Some(value) = trailers.get("Workflow-Rollback") {
            let value = crate::pyfmt::py_strip(value);
            return Ok(Some((
                "rollback".to_owned(),
                rollback_predecessor(value).map(str::to_owned),
                commit,
            )));
        }
    }
    Ok(None)
}

/// `is_activated(repo_root, head="HEAD")` (workflow_state.py:10242).
pub fn is_activated(git: &dyn GitRunner, repo_root: &Path, head: &str) -> R<bool> {
    let Some((kind, destination, commit)) = find_latest_activation_event(git, repo_root, head)?
    else {
        return Ok(false);
    };
    let (activated, _description) =
        t::activation_event_description(git, repo_root, &kind, destination.as_deref(), &commit)?;
    Ok(activated)
}

/// `_package_tracked_subtree(repo_root, commit, package_dir)` (workflow_state.py:13164): the
/// tracked `.py` blobs under `package_dir/` at `commit`.
pub fn package_tracked_subtree(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    package_dir: &str,
) -> R<Vec<String>> {
    Ok(
        t::ls_tree_at_commit(git, repo_root, commit, &format!("{package_dir}/"))?
            .into_iter()
            .filter(|e| e.path.ends_with(".py"))
            .map(|e| e.path)
            .collect(),
    )
}

/// `_commit_own_changed_paths(repo_root, commit)` (workflow_state.py:15503): the paths one
/// commit changes relative to its first parent.
pub fn commit_own_changed_paths(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> R<BTreeSet<String>> {
    let parent = t::parent_of(git, repo_root, commit)?;
    t::changed_paths_between(git, repo_root, &parent, commit)
}

/// `validate_technical_approval_commit(repo_root, commit, work_item_id)`
/// (workflow_state.py:15641): the commit's own diff must be a non-empty subset of
/// `TECHNICAL_APPROVAL_COMMIT_FIELDS` of that work item, including both `technical_approval`
/// and `phase`, and touch nothing else (`MalformedTechnicalApprovalCommitError`).
pub fn validate_technical_approval_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &str,
) -> R<()> {
    let malformed = |m: String| Error::workflow("MalformedTechnicalApprovalCommitError", m);
    if let Some(outside) = t::forbidden_state_mutation(git, repo_root, commit, work_item_id)? {
        return Err(malformed(format!(
            "{commit} is a technical-approval commit for {} but also changed {outside} -- a \
             technical-approval commit may only ever touch its own work item's fields (item 267)",
            py_repr_str(work_item_id)
        )));
    }
    let field_diff = t::work_item_field_diff_set(git, repo_root, commit, work_item_id)?;
    let allowed = |k: &Value| matches!(k, Value::String(s) if TECHNICAL_APPROVAL_COMMIT_FIELDS.contains(&s.as_str()));
    if field_diff.is_empty() || !field_diff.iter().all(allowed) {
        let shown = t::repr_values(&py_sorted(&field_diff)?);
        let fields: Vec<Value> = TECHNICAL_APPROVAL_COMMIT_FIELDS
            .iter()
            .map(|f| str_value(f))
            .collect();
        return Err(malformed(format!(
            "{commit}'s own {} field changes are {shown}, not a non-empty subset of {}",
            py_repr_str(work_item_id),
            t::repr_values(&py_sorted(&fields)?)
        )));
    }
    let has = |name: &str| {
        field_diff
            .iter()
            .any(|k| matches!(k, Value::String(s) if s == name))
    };
    if !(has("technical_approval") && has("phase")) {
        return Err(malformed(format!(
            "{commit}'s own {} field changes {} do not include both 'technical_approval' and \
             'phase' -- a technical-approval commit must always record the approval and \
             transition phase in the same commit (mirrors OPUS-R101-001's identical \
             requirement for generation-record commits)",
            py_repr_str(work_item_id),
            t::repr_values(&py_sorted(&field_diff)?)
        )));
    }
    Ok(())
}

/// `_generation_record_interval_first_parent_members(repo_root, older, newer)`
/// (workflow_state.py:15791): the strict `older..newer` first-parent interval, newest first.
pub fn generation_record_interval_first_parent_members(
    git: &dyn GitRunner,
    repo_root: &Path,
    older: &str,
    newer: &str,
) -> R<Vec<String>> {
    if !is_ancestor(git, repo_root, older, newer)? {
        return Err(Error::workflow(
            "ReviewedImplementationHeadNotAncestorError",
            format!("{older} is not an ancestor of {newer}"),
        ));
    }
    let chain = t::first_parent_commits_ordered(git, repo_root, newer)?;
    let Some(index) = chain.iter().position(|c| c == older) else {
        return Err(Error::workflow(
            "NonFirstParentProvenanceIntervalError",
            format!(
                "{older} is reachable from {newer} but not via {newer}'s first-parent chain -- \
                 the interval crosses a merge or a non-first-parent path"
            ),
        ));
    };
    Ok(chain[..index].to_vec())
}

/// `_head_sha_or_none(repo_root)` (workflow_state.py:20624): `HEAD`'s sha, `None` for no
/// repository root or any failure.
pub fn head_sha_or_none(git: &dyn GitRunner, repo_root: Option<&Path>) -> Option<String> {
    t::head_sha(git, repo_root?).ok()
}

// ---------------------------------------------------------------------------
// The writer-surface precondition (held back from 5a).
// ---------------------------------------------------------------------------

/// `_working_tree_diverges_from_commit(repo_root, commit, surface_census)`
/// (workflow_state.py:13440): does any census path differ from `commit`'s blob in the working
/// tree, or is there an untracked file on a declared writer surface?
pub fn working_tree_diverges_from_commit(
    git: &dyn GitRunner,
    repo_root: &Path,
    surface_census: &Value,
) -> R<bool> {
    let entries = py_iter(surface_census)?;
    for entry in &entries {
        let rel = py_subscript(entry, "path")?;
        let Value::String(rel) = rel else {
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                    py_type_name(rel)
                ),
            ));
        };
        let full = py_join(repo_root, Path::new(rel));
        if !py_is_file(&full) || py_is_symlink(&full) {
            return Ok(true);
        }
        let hashed = hash_object(git, repo_root, rel)?;
        if !py_eq(&Value::String(hashed), py_subscript(entry, "blob")?) {
            return Ok(true);
        }
    }
    let mut known: BTreeSet<&str> = BTreeSet::new();
    for entry in &entries {
        if let Value::String(p) = py_subscript(entry, "path")? {
            known.insert(p);
        }
    }
    for prefix in STATE_WRITER_SURFACE_PREFIXES {
        let out = run_text(
            git,
            &["git", "ls-files", "--others", "-z", "--", prefix],
            repo_root,
            GitEnv::Inherit,
        )?;
        for path in out.split('\0') {
            if path.is_empty() {
                continue;
            }
            if *prefix == "scripts/" && path.ends_with("_test.py") {
                continue;
            }
            if path.ends_with(".pyc") || path.contains("/__pycache__/") {
                continue;
            }
            if !known.contains(path) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{FakeGit, GitOutput};

    fn identity(git: &FakeGit, common: &str) {
        git.push(Ok(GitOutput::ok(b"/repo\n")))
            .push(Ok(GitOutput::ok(format!("{common}\n").as_bytes())));
    }

    #[test]
    fn encode_arg_names_the_type() {
        let e = encode_arg(&Value::Bool(true)).unwrap_err();
        assert_eq!(e.class_name(), "AttributeError");
        assert_eq!(e.message(), "'bool' object has no attribute 'encode'");
    }

    #[test]
    fn rollback_predecessor_follows_the_constant() {
        assert_eq!(rollback_predecessor("2.2"), Some("2.1"));
        assert_eq!(rollback_predecessor("2.1"), Some("1"));
        assert_eq!(rollback_predecessor("9"), None);
    }

    #[test]
    fn lifecycle_lock_is_held_only_for_primitive_nine_and_the_exact_path() {
        // workflow_state.py:7897-7899: `("9", str(lifecycle_lock_path(...))) in _held_primitives`.
        let git = FakeGit::new();
        let path = {
            identity(&git, "/c/.git");
            let p = lifecycle_lock_path(&git, Path::new("/repo"), "wf5b-held").unwrap();
            path_text(&p)
        };
        identity(&git, "/c/.git");
        assert!(!lifecycle_lock_held(&git, Path::new("/repo"), "wf5b-held").unwrap());
        note_primitive_acquired("5", &path);
        identity(&git, "/c/.git");
        assert!(!lifecycle_lock_held(&git, Path::new("/repo"), "wf5b-held").unwrap());
        note_primitive_acquired("9", &path);
        identity(&git, "/c/.git");
        assert!(lifecycle_lock_held(&git, Path::new("/repo"), "wf5b-held").unwrap());
        identity(&git, "/c/.git");
        assert_eq!(
            assert_lifecycle_lock_held(&git, Path::new("/repo"), "wf5b-held").ok(),
            Some(())
        );
        note_primitive_released("5", &path);
        note_primitive_released("9", &path);
        identity(&git, "/c/.git");
        let e = assert_lifecycle_lock_held(&git, Path::new("/repo"), "wf5b-held").unwrap_err();
        assert_eq!(e.class_name(), "LifecycleLockNotHeldError");
        assert!(e.message().starts_with("'wf5b-held': this operation requires the repository-global lifecycle lock (primitive 9) -- call "));
    }
}
