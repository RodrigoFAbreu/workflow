//! The git-history half of `workflow_gate_policy.py` (port slice GP-2): the cached reads of the
//! state and policy blobs along the first-parent history, the content-and-chain provenance of
//! the adopted policy and the floor, the gate-lowering event, the working-tree policy file, the
//! virtual floor and the effective policy (`docs/GIT_INVOCATION.md`, "Gate policy (GP-2)").
//!
//! Every git call goes through the seam as `_git` makes it: `git <args>` with `cwd=repo_root`
//! (a `Path`), the inherited environment, bytes out, an optional `input` and an optional
//! `check`; nothing is hardened, because the Python adds nothing.
//!
//! **Caches.** Python keeps three module-level dicts (`_BLOB_CACHE`, `_GP_CACHE`,
//! `_HISTORY_CACHE`) until `clear_caches()`. Here they are one explicit [`GpCache`] the caller
//! owns and passes in a [`Gp`] context; [`GpCache::clear`] is `clear_caches`. Every hit and miss
//! follows the Python, `_load_gp` dropping the raw blob once parsed included, so the git calls
//! are the same sequence (`tests/gate_policy_history_calls.rs` compares them with the live
//! Python). The entries are content-addressed (a blob id, a `HEAD` commit id), so a hit and a
//! miss give the same answer; the working-tree file is never cached, here or in the Python.
//!
//! Every value read from a state blob, the state argument and `now` are decoded JSON values, and a
//! wrong type raises CPython 3.14's own exception at the Python's point (D-011). A `head` or
//! `commit` argument is a [`Value`] too: the Python formats it with `str()` into the argv.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::gate_policy as gp;
use crate::gate_policy_constants as c;
use crate::git::{subprocess_run, Captured, CwdRepr, GitEnv, GitError, GitRunner, SubprocessCall};
use crate::pyfmt::ops::{py_get, py_in, py_iter, py_subscript};
use crate::pyfmt::os::{py_exists, py_is_file, py_is_symlink, py_join, read_bytes};
use crate::pyfmt::{
    decode_utf8_strict, py_eq, py_repr_str, py_repr_value, py_split_ws, py_str_value, py_strip,
    py_truthy, splitlines,
};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn builtin(class: &'static str, message: impl Into<String>) -> Error {
    Error::builtin(class, message)
}

fn gate_policy_error(message: impl Into<String>) -> Error {
    Error::workflow("GatePolicyError", message)
}

/// `_load_gp`'s default `chunk`: blobs per `git cat-file --batch` process.
pub const LOAD_GP_CHUNK: usize = 256;

// ---------------------------------------------------------------------------------------------
// the caches and the context
// ---------------------------------------------------------------------------------------------

type Key = (OsString, String);

#[derive(Debug)]
struct HistoryEntry {
    history: Rc<History>,
    provenance: Option<Value>,
}

/// The three module caches of `workflow_gate_policy` (`_BLOB_CACHE`, `_GP_CACHE`,
/// `_HISTORY_CACHE`), keyed as the Python keys them: `(str(repo_root), blob id)` and
/// `(str(repo_root), HEAD commit id)`. Its lifetime is the owner's; [`GpCache::clear`] is
/// `clear_caches()`.
#[derive(Debug, Default)]
pub struct GpCache {
    blobs: RefCell<HashMap<Key, Vec<u8>>>,
    gp: RefCell<HashMap<Key, (Value, Value)>>,
    histories: RefCell<HashMap<Key, HistoryEntry>>,
}

impl GpCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// `clear_caches()` (line 425): drops every entry of the three caches.
    pub fn clear(&self) {
        self.blobs.borrow_mut().clear();
        self.gp.borrow_mut().clear();
        self.histories.borrow_mut().clear();
    }

    /// The number of entries of each cache `(blobs, gp, histories)`, for tests.
    pub fn sizes(&self) -> (usize, usize, usize) {
        (
            self.blobs.borrow().len(),
            self.gp.borrow().len(),
            self.histories.borrow().len(),
        )
    }

    /// Whether `(repo_root, sha)` is in the raw blob cache, for tests and the parity shim.
    pub fn has_blob(&self, repo_root: &Path, sha: &str) -> bool {
        self.blobs.borrow().contains_key(&key(repo_root, sha))
    }

    /// The cached raw blob of `(repo_root, sha)`.
    pub fn blob(&self, repo_root: &Path, sha: &str) -> Option<Vec<u8>> {
        self.blobs.borrow().get(&key(repo_root, sha)).cloned()
    }

    /// The raw blob cache entries of `repo_root`, by id.
    pub fn blobs_of(&self, repo_root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let root = repo_root.as_os_str();
        self.blobs
            .borrow()
            .iter()
            .filter(|((r, _), _)| r == root)
            .map(|((_, sha), b)| (sha.clone(), b.clone()))
            .collect()
    }

    /// The parsed `(adoption, floor)` cache entries of `repo_root`, by id.
    pub fn gp_entries_of(
        &self,
        repo_root: &Path,
    ) -> std::collections::BTreeMap<String, (Value, Value)> {
        let root = repo_root.as_os_str();
        self.gp
            .borrow()
            .iter()
            .filter(|((r, _), _)| r == root)
            .map(|((_, sha), v)| (sha.clone(), v.clone()))
            .collect()
    }

    /// The cached `(adoption, floor)` of `(repo_root, sha)`.
    pub fn gp_of(&self, repo_root: &Path, sha: &str) -> Option<(Value, Value)> {
        self.gp.borrow().get(&key(repo_root, sha)).cloned()
    }
}

/// `str(repo_root)`. Two spellings of one repository are two keys, as in the Python; the
/// entries are content-addressed, so that only costs a second read.
fn key(repo_root: &Path, id: &str) -> Key {
    (repo_root.as_os_str().to_owned(), id.to_owned())
}

/// What every function of this module runs against: the git seam and the caches.
#[derive(Clone, Copy)]
pub struct Gp<'a> {
    pub git: &'a dyn GitRunner,
    pub cache: &'a GpCache,
}

impl<'a> Gp<'a> {
    pub fn new(git: &'a dyn GitRunner, cache: &'a GpCache) -> Self {
        Gp { git, cache }
    }
}

// ---------------------------------------------------------------------------------------------
// the git reads
// ---------------------------------------------------------------------------------------------

/// A finished `_git` call: `CompletedProcess` with bytes output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitResult {
    pub returncode: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// `_git(repo_root, *args, input=None, check=True)` (line 432): `subprocess.run(["git", *args],
/// cwd=repo_root, input=input, capture_output=True, check=check)`. No `input` leaves stdin
/// inherited, as `subprocess` does.
pub(crate) fn git(
    cx: Gp<'_>,
    repo_root: &Path,
    args: &[&str],
    input: Option<&[u8]>,
    check: bool,
) -> R<GitResult> {
    let mut argv = vec!["git".to_owned()];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    let done = subprocess_run(
        cx.git,
        &SubprocessCall {
            argv,
            cwd: Some((repo_root.to_path_buf(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: input.map(<[u8]>::to_vec),
            text: false,
            check,
            timeout: None,
        },
    )?;
    let (Captured::Bytes(stdout), Captured::Bytes(stderr)) = (done.stdout, done.stderr) else {
        unreachable!("bytes mode")
    };
    Ok(GitResult {
        returncode: done.returncode,
        stdout,
        stderr,
    })
}

/// `_git_text(repo_root, *args)` (line 436): the checked call's stdout,
/// `.decode("utf-8", "replace").strip()`.
pub(crate) fn git_text(cx: Gp<'_>, repo_root: &Path, args: &[&str]) -> R<String> {
    let out = git(cx, repo_root, args, None, true)?.stdout;
    Ok(py_strip(&String::from_utf8_lossy(&out)).to_owned())
}

/// `bytes.decode()` (strict UTF-8).
fn decode(bytes: &[u8]) -> R<String> {
    decode_utf8_strict(bytes).map_err(|e| Error::Git(GitError::Decode(e, bytes.to_vec())))
}

/// `head_commit(repo_root, rev="HEAD")` (line 440): the commit `rev` names (`rev^{commit}`,
/// `str(rev)` formatted as the f-string does), or `None`.
pub fn head_commit(cx: Gp<'_>, repo_root: &Path, rev: &Value) -> R<Option<String>> {
    let spec = format!("{}^{{commit}}", py_str_value(rev));
    let result = git(
        cx,
        repo_root,
        &["rev-parse", "--verify", "--quiet", &spec],
        None,
        false,
    )?;
    if result.returncode == 0 {
        Ok(Some(py_strip(&decode(&result.stdout)?).to_owned()))
    } else {
        Ok(None)
    }
}

/// `head_commit(repo_root)`: the default `rev="HEAD"`.
pub fn head_commit_of_head(cx: Gp<'_>, repo_root: &Path) -> R<Option<String>> {
    head_commit(cx, repo_root, &Value::String("HEAD".to_owned()))
}

/// `_blob_shas(repo_root, commits, path)` (line 445): the blob id of `path` at each commit
/// (`None` when absent or not a blob), one `git cat-file --batch-check` process. The map keeps
/// the commits' order (`zip` stops at the shorter side).
pub(crate) fn blob_shas(
    cx: Gp<'_>,
    repo_root: &Path,
    commits: &[String],
    path: &str,
) -> R<Vec<(String, Option<String>)>> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let lines: String = commits.iter().map(|c| format!("{c}:{path}\n")).collect();
    let out = git(
        cx,
        repo_root,
        &["cat-file", "--batch-check"],
        Some(lines.as_bytes()),
        true,
    )?
    .stdout;
    let text = decode(&out)?;
    let mut result: Vec<(String, Option<String>)> = Vec::new();
    for (commit, line) in commits.iter().zip(splitlines(&text, false)) {
        let parts = py_split_ws(line);
        let sha = (parts.len() == 3 && parts[1] == "blob").then(|| parts[0].to_owned());
        // `result[commit] = ...`: a repeated commit keeps its first position, takes the last value.
        match result.iter_mut().find(|(c, _)| c == commit) {
            Some(slot) => slot.1 = sha,
            None => result.push((commit.clone(), sha)),
        }
    }
    Ok(result)
}

/// The sorted distinct ids of `shas` that are not `None` and not in `cache`.
fn wanted<'s>(
    shas: impl IntoIterator<Item = Option<&'s str>>,
    repo_root: &Path,
    cache: &HashMap<Key, impl Sized>,
) -> Vec<String> {
    let set: BTreeSet<String> = shas
        .into_iter()
        .flatten()
        .filter(|sha| !cache.contains_key(&key(repo_root, sha)))
        .map(str::to_owned)
        .collect();
    set.into_iter().collect()
}

/// `bytes.split()` with no argument: runs of ASCII whitespace separate.
fn split_bytes_ws(b: &[u8]) -> Vec<&[u8]> {
    b.split(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
        .filter(|p| !p.is_empty())
        .collect()
}

/// `int(b"...")` of a `cat-file --batch` size field (git writes plain decimal digits; anything
/// else is the `ValueError` `int()` raises).
fn int_of_bytes(b: &[u8]) -> R<usize> {
    let digits = split_bytes_ws(b);
    match digits.as_slice() {
        // A size past `usize` slices to the end, as Python's arbitrary-precision int does.
        [d] if !d.is_empty() && d.iter().all(u8::is_ascii_digit) => Ok(std::str::from_utf8(d)
            .ok()
            .and_then(|t| t.parse::<usize>().ok())
            .unwrap_or(usize::MAX)),
        _ => Err(builtin(
            "ValueError",
            format!(
                "invalid literal for int() with base 10: {}",
                crate::pyfmt::py_repr_bytes(b)
            ),
        )),
    }
}

/// `_prefetch_blobs(repo_root, shas)` (line 458): loads every uncached blob in one
/// `git cat-file --batch` process. A header that is not `<id> blob <size>` is
/// `GatePolicyError: git cat-file could not read blob <sha>`.
pub(crate) fn prefetch_blobs<'s>(
    cx: Gp<'_>,
    repo_root: &Path,
    shas: impl IntoIterator<Item = Option<&'s str>>,
) -> R<()> {
    let wanted = wanted(shas, repo_root, &cx.cache.blobs.borrow());
    if wanted.is_empty() {
        return Ok(());
    }
    let input: String = wanted.iter().map(|s| format!("{s}\n")).collect();
    let out = git(
        cx,
        repo_root,
        &["cat-file", "--batch"],
        Some(input.as_bytes()),
        true,
    )?
    .stdout;
    let mut position = 0usize;
    for sha in &wanted {
        let newline = out
            .get(position..)
            .and_then(|rest| rest.iter().position(|b| *b == b'\n'))
            .map(|i| position + i)
            .ok_or_else(|| builtin("ValueError", "subsection not found"))?;
        let header = split_bytes_ws(&out[position..newline]);
        if header.len() != 3 || header[1] != b"blob" {
            return Err(gate_policy_error(format!(
                "git cat-file could not read blob {sha}"
            )));
        }
        let size = int_of_bytes(header[2])?;
        let start = (newline + 1).min(out.len());
        let end = (newline + 1).saturating_add(size).min(out.len());
        cx.cache
            .blobs
            .borrow_mut()
            .insert(key(repo_root, sha), out[start..end].to_vec());
        // `newline + 1 + size + 1` saturates where Python's int grows: either way the next
        // header search starts past the end and finds nothing.
        position = newline.saturating_add(2).saturating_add(size);
    }
    Ok(())
}

/// `_blob(repo_root, sha)` (line 477): the cached blob, else `git cat-file blob <sha>`
/// (checked).
pub(crate) fn blob(cx: Gp<'_>, repo_root: &Path, sha: &str) -> R<Vec<u8>> {
    if let Some(b) = cx.cache.blob(repo_root, sha) {
        return Ok(b);
    }
    let out = git(cx, repo_root, &["cat-file", "blob", sha], None, true)?.stdout;
    cx.cache
        .blobs
        .borrow_mut()
        .insert(key(repo_root, sha), out.clone());
    Ok(out)
}

/// `_load_gp(repo_root, shas, chunk=256)` (line 496): parses `(adoption, floor)` of every
/// uncached state blob, `chunk` blobs per `git cat-file --batch` process, dropping each raw
/// blob once parsed (popped before the parse, so a parse failure leaves neither entry).
pub(crate) fn load_gp<'s>(
    cx: Gp<'_>,
    repo_root: &Path,
    shas: impl IntoIterator<Item = Option<&'s str>>,
    chunk: usize,
) -> R<()> {
    let wanted = wanted(shas, repo_root, &cx.cache.gp.borrow());
    for part in wanted.chunks(chunk.max(1)) {
        prefetch_blobs(cx, repo_root, part.iter().map(|s| Some(s.as_str())))?;
        for sha in part {
            let k = key(repo_root, sha);
            let raw = cx.cache.blobs.borrow_mut().remove(&k).ok_or_else(|| {
                builtin(
                    "KeyError",
                    format!(
                        "({}, {})",
                        py_repr_str(&repo_root.to_string_lossy()),
                        py_repr_str(sha)
                    ),
                )
            })?;
            let parsed = gp::parse_gp(&raw)?;
            cx.cache.gp.borrow_mut().insert(k, parsed);
        }
    }
    Ok(())
}

/// `_gp_fields(repo_root, blob_sha)` (line 508): `(adoption, floor)` of the state blob;
/// `(None, None)` for no blob.
pub(crate) fn gp_fields(cx: Gp<'_>, repo_root: &Path, blob_sha: Option<&str>) -> R<(Value, Value)> {
    let Some(sha) = blob_sha else {
        return Ok((Value::Null, Value::Null));
    };
    load_gp(cx, repo_root, [Some(sha)], LOAD_GP_CHUNK)?;
    cx.cache.gp_of(repo_root, sha).ok_or_else(|| {
        builtin(
            "KeyError",
            format!(
                "({}, {})",
                py_repr_str(&repo_root.to_string_lossy()),
                py_repr_str(sha)
            ),
        )
    })
}

// ---------------------------------------------------------------------------------------------
// the history
// ---------------------------------------------------------------------------------------------

/// `_History` (line 517): the first-parent history of one `HEAD`, newest first, with each
/// commit's parents and its state and policy blob ids. Built once per `HEAD` and cached.
#[derive(Debug)]
pub struct History {
    pub repo_root: PathBuf,
    pub head: String,
    pub commits: Vec<String>,
    pub parents: HashMap<String, Vec<String>>,
    state_blobs: HashMap<String, Option<String>>,
    policy_blobs: HashMap<String, Option<String>>,
    extra: RefCell<HashMap<String, (Value, Value)>>,
}

impl History {
    /// `_History.__init__(repo_root, head)`: `rev-list --first-parent --parents <head>`, the
    /// state and policy blob ids (two `--batch-check` processes), the state blobs parsed and the
    /// policy blobs prefetched.
    /// Callers pass full hex object ids; the values come only from `head_commit` or `rev-list`
    /// (the parity shim passes a case's ids). Crate-private: the revision goes into the git argv as
    /// the Python passes it, with no `--` and no validation.
    pub(crate) fn build(cx: Gp<'_>, repo_root: &Path, head: &str) -> R<History> {
        let out = git_text(
            cx,
            repo_root,
            &["rev-list", "--first-parent", "--parents", head],
        )?;
        let mut commits = Vec::new();
        let mut parents: HashMap<String, Vec<String>> = HashMap::new();
        for line in splitlines(&out, false) {
            let mut words = py_split_ws(line).into_iter();
            // `commit, *parents = line.split()`: an empty line cannot be unpacked.
            let Some(commit) = words.next() else {
                return Err(builtin(
                    "ValueError",
                    "not enough values to unpack (expected at least 1, got 0)",
                ));
            };
            commits.push(commit.to_owned());
            parents.insert(commit.to_owned(), words.map(str::to_owned).collect());
        }
        let state_blobs = blob_shas(cx, repo_root, &commits, c::STATE_PATH)?;
        let policy_blobs = blob_shas(cx, repo_root, &commits, c::POLICY_PATH)?;
        load_gp(
            cx,
            repo_root,
            state_blobs.iter().map(|(_, b)| b.as_deref()),
            LOAD_GP_CHUNK,
        )?;
        prefetch_blobs(
            cx,
            repo_root,
            policy_blobs.iter().map(|(_, b)| b.as_deref()),
        )?;
        Ok(History {
            repo_root: repo_root.to_path_buf(),
            head: head.to_owned(),
            commits,
            parents,
            state_blobs: state_blobs.into_iter().collect(),
            policy_blobs: policy_blobs.into_iter().collect(),
            extra: RefCell::new(HashMap::new()),
        })
    }

    /// `_History.gp(commit)`: `(adoption, floor)` at a first-parent commit, or at any other
    /// commit read on demand (and kept).
    pub(crate) fn gp(&self, cx: Gp<'_>, commit: &str) -> R<(Value, Value)> {
        if let Some(blob) = self.state_blobs.get(commit) {
            return gp_fields(cx, &self.repo_root, blob.as_deref());
        }
        if let Some(v) = self.extra.borrow().get(commit) {
            return Ok(v.clone());
        }
        let shas = blob_shas(cx, &self.repo_root, &[commit.to_owned()], c::STATE_PATH)?;
        let blob = shas
            .into_iter()
            .find(|(c, _)| c == commit)
            .ok_or_else(|| builtin("KeyError", py_repr_str(commit)))?
            .1;
        let fields = gp_fields(cx, &self.repo_root, blob.as_deref())?;
        self.extra
            .borrow_mut()
            .insert(commit.to_owned(), fields.clone());
        Ok(fields)
    }

    /// The parents of `commit`: the history's, else `rev-list --parents -n1 <commit>`.
    fn parents_of(&self, cx: Gp<'_>, commit: &str) -> R<Vec<String>> {
        match self.parents.get(commit) {
            Some(p) => Ok(p.clone()),
            None => {
                let out = git_text(
                    cx,
                    &self.repo_root,
                    &["rev-list", "--parents", "-n1", commit],
                )?;
                Ok(py_split_ws(&out)
                    .into_iter()
                    .skip(1)
                    .map(str::to_owned)
                    .collect())
            }
        }
    }

    /// `_History.first_parent_gp(commit)`: the first parent's `(adoption, floor)`, `(None,
    /// None)` for a root commit.
    /// Callers pass full hex object ids; the values come only from `head_commit` or `rev-list`
    /// (the parity shim passes a case's ids). Crate-private: the revision goes into the git argv as
    /// the Python passes it, with no `--` and no validation.
    pub(crate) fn first_parent_gp(&self, cx: Gp<'_>, commit: &str) -> R<(Value, Value)> {
        let parents = self.parents_of(cx, commit)?;
        match parents.first() {
            Some(p) => self.gp(cx, p),
            None => Ok((Value::Null, Value::Null)),
        }
    }

    /// `_History.other_parents(commit)`: `self.parents[commit][1:]`.
    pub(crate) fn other_parents(&self, commit: &str) -> R<Vec<String>> {
        self.parents
            .get(commit)
            .map(|p| p.iter().skip(1).cloned().collect())
            .ok_or_else(|| builtin("KeyError", py_repr_str(commit)))
    }

    /// `_History._state_blobs`.
    pub fn state_blobs(&self) -> &HashMap<String, Option<String>> {
        &self.state_blobs
    }

    /// `_History._policy_blobs`.
    pub fn policy_blobs(&self) -> &HashMap<String, Option<String>> {
        &self.policy_blobs
    }

    /// `_History.policy_blob(commit)`.
    pub fn policy_blob(&self, commit: &str) -> Option<String> {
        self.policy_blobs.get(commit).cloned().flatten()
    }
}

/// `_history(repo_root, head=None)` (line 561): the cached history of the commit `head or
/// "HEAD"` names, or `None` when it names none.
pub fn history(cx: Gp<'_>, repo_root: &Path, head: &Value) -> R<Option<Rc<History>>> {
    let rev = if py_truthy(head) {
        head.clone()
    } else {
        Value::String("HEAD".to_owned())
    };
    let Some(head) = head_commit(cx, repo_root, &rev)? else {
        return Ok(None);
    };
    let k = key(repo_root, &head);
    if let Some(entry) = cx.cache.histories.borrow().get(&k) {
        return Ok(Some(entry.history.clone()));
    }
    let built = Rc::new(History::build(cx, repo_root, &head)?);
    cx.cache.histories.borrow_mut().insert(
        k,
        HistoryEntry {
            history: built.clone(),
            provenance: None,
        },
    );
    Ok(Some(built))
}

/// `_history(repo_root)`.
fn history_of_head(cx: Gp<'_>, repo_root: &Path) -> R<Option<Rc<History>>> {
    history(cx, repo_root, &Value::Null)
}

/// `_adoption_digests_held(history, commit)` (line 571): every adoption digest a non-first
/// parent of `commit` holds, as its `sha256` or in its `history` (only `str` values).
pub(crate) fn adoption_digests_held(cx: Gp<'_>, h: &History, commit: &str) -> R<HashSet<String>> {
    let mut held = HashSet::new();
    for parent in h.other_parents(commit)? {
        let (adoption, _) = h.gp(cx, &parent)?;
        if let Value::Object(a) = &adoption {
            if let Some(Value::String(s)) = a.get("sha256") {
                held.insert(s.clone());
            }
            if let Some(Value::Array(items)) = a.get("history") {
                held.extend(items.iter().filter_map(|v| v.as_str().map(str::to_owned)));
            }
        }
    }
    Ok(held)
}

/// `_introduces_adoption(history, commit, adoption)` (line 585): the adoption's `sha256` is a
/// `str` held by no other parent.
pub(crate) fn introduces_adoption(
    cx: Gp<'_>,
    h: &History,
    commit: &str,
    adoption: &Value,
) -> R<bool> {
    let Value::Object(a) = adoption else {
        return Ok(false);
    };
    let Some(Value::String(sha)) = a.get("sha256") else {
        return Ok(false);
    };
    Ok(!adoption_digests_held(cx, h, commit)?.contains(sha))
}

// ---------------------------------------------------------------------------------------------
// provenance: the content and chain checks
// ---------------------------------------------------------------------------------------------

/// `str.partition(":")`.
fn partition_colon(line: &str) -> (&str, bool, &str) {
    match line.split_once(':') {
        Some((a, b)) => (a, true, b),
        None => (line, false, ""),
    }
}

/// `_commit_trailer(repo_root, commit, key)` (line 624): the value of the first `key` trailer
/// `git interpret-trailers --parse` finds in the commit's message, or `None`.
/// Callers pass full hex object ids; the values come only from `head_commit` or `rev-list`
/// (the parity shim passes a case's ids). Crate-private: the revision goes into the git argv as
/// the Python passes it, with no `--` and no validation.
pub(crate) fn commit_trailer(
    cx: Gp<'_>,
    repo_root: &Path,
    commit: &str,
    key: &str,
) -> R<Option<String>> {
    let body = git(
        cx,
        repo_root,
        &["log", "-1", "--format=%B", commit],
        None,
        true,
    )?
    .stdout;
    let parsed = decode(
        &git(
            cx,
            repo_root,
            &["interpret-trailers", "--parse"],
            Some(&body),
            true,
        )?
        .stdout,
    )?;
    for line in splitlines(&parsed, false) {
        let (name, sep, value) = partition_colon(line);
        if sep && py_strip(name) == key {
            return Ok(Some(py_strip(value).to_owned()));
        }
    }
    Ok(None)
}

/// `s[:n]` of a `str`, by code point.
fn prefix(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `_check_adoption_change(history, commit)` (line 634): why the adoption change `commit` made is
/// not valid, or `None`.
pub(crate) fn check_adoption_change(cx: Gp<'_>, h: &History, commit: &str) -> R<Option<String>> {
    let (adoption, _) = h.gp(cx, commit)?;
    let (parent_adoption, _) = h.first_parent_gp(cx, commit)?;
    if adoption.is_null() {
        return Ok(Some("the adoption record was removed".to_owned()));
    }
    let problems = gp::adoption_record_errors(&adoption)?;
    if !problems.is_empty() {
        return Ok(Some(problems.join("; ")));
    }
    let mut chain: Vec<Value> = Vec::new();
    if let Value::Object(p) = &parent_adoption {
        let empty = Value::Array(Vec::new());
        chain = py_iter(p.get("history").unwrap_or(&empty))?;
        chain.push(p.get("sha256").cloned().unwrap_or(Value::Null));
    }
    let own = gp::py_prefix(py_subscript(&adoption, "history")?, chain.len())?;
    let own = py_iter(&own)?;
    if !py_eq(&Value::Array(own), &Value::Array(chain.clone())) {
        return Ok(Some(format!(
            "the adoption history does not begin with its parent's chain ({} earlier digest(s) \
             expected)",
            chain.len()
        )));
    }
    let trailer = commit_trailer(cx, &h.repo_root, commit, c::ADOPTION_TRAILER)?;
    if let Some(t) = trailer {
        let sha = py_subscript(&adoption, "sha256")?;
        if !py_eq(&Value::String(t.clone()), sha) {
            return Ok(Some(format!(
                "the {} trailer {} does not equal the adoption's sha256 {}",
                c::ADOPTION_TRAILER,
                prefix(&t, 12),
                py_str_value(&gp::py_prefix(sha, 12)?)
            )));
        }
    }
    Ok(None)
}

/// `_merge_bases(history, commit, other)` (line 659): `git merge-base --all <first parent>
/// <other>`; `[]` unless git answers 0 or 1.
/// Callers pass full hex object ids; the values come only from `head_commit` or `rev-list`
/// (the parity shim passes a case's ids). Crate-private: the revision goes into the git argv as
/// the Python passes it, with no `--` and no validation.
pub(crate) fn merge_bases(cx: Gp<'_>, h: &History, commit: &str, other: &str) -> R<Vec<String>> {
    let first = match h.parents.get(commit) {
        Some(p) => p
            .first()
            .cloned()
            .ok_or_else(|| builtin("IndexError", "list index out of range"))?,
        None => {
            let out = git_text(cx, &h.repo_root, &["rev-list", "--parents", "-n1", commit])?;
            py_split_ws(&out)
                .get(1)
                .map(|s| (*s).to_owned())
                .ok_or_else(|| builtin("IndexError", "list index out of range"))?
        }
    };
    let result = git(
        cx,
        &h.repo_root,
        &["merge-base", "--all", &first, other],
        None,
        false,
    )?;
    if result.returncode == 0 || result.returncode == 1 {
        Ok(py_split_ws(&decode(&result.stdout)?)
            .into_iter()
            .map(str::to_owned)
            .collect())
    } else {
        Ok(Vec::new())
    }
}

/// `x.get(k)` of a dict, `None` when absent.
fn get_or_null<'v>(m: &'v Map<String, Value>, k: &str) -> &'v Value {
    m.get(k).unwrap_or(&Value::Null)
}

/// `_check_floor_change(history, commit)` (line 666): why the floor change `commit` made is not
/// valid, or `None`.
pub(crate) fn check_floor_change(cx: Gp<'_>, h: &History, commit: &str) -> R<Option<String>> {
    let (adoption, floor) = h.gp(cx, commit)?;
    let (parent_adoption, parent_floor) = h.first_parent_gp(cx, commit)?;
    if floor.is_null() {
        return Ok(Some("the floor record was removed".to_owned()));
    }
    let problems = gp::floor_record_errors(&floor)?;
    if !problems.is_empty() {
        return Ok(Some(problems.join("; ")));
    }
    let merged = py_subscript(&floor, "policy")?.clone();
    let parents = h.parents_of(cx, commit)?;
    let adoption_changed = !py_eq(&adoption, &parent_adoption);
    let others: Vec<String> = parents.iter().skip(1).cloned().collect();
    for other in &others {
        let bases = merge_bases(cx, h, commit, other)?;
        if bases.len() > 1 {
            let shown: Vec<String> = bases.iter().map(|b| prefix(b, 12)).collect();
            return Ok(Some(format!(
                "the merge has more than one merge base ({}) with {}; a criss-cross floor cannot \
                 be bound deterministically",
                shown.join(", "),
                prefix(other, 12)
            )));
        }
    }
    let mut incoming: Option<String> = None;
    if let (true, Value::Object(a)) = (adoption_changed, &adoption) {
        let sha = get_or_null(a, "sha256");
        let empty = Value::Array(Vec::new());
        let mut holders = Vec::new();
        for p in &others {
            let (pa, _) = h.gp(cx, p)?;
            if let Value::Object(pm) = &pa {
                if py_eq(get_or_null(pm, "sha256"), sha)
                    || py_in(sha, pm.get("history").unwrap_or(&empty))?
                {
                    holders.push(p.clone());
                }
            }
        }
        incoming = holders.into_iter().next();
    }
    let bound = if let Some(incoming) = incoming {
        // An update merge that brought in another parent's adoption: three-way against the
        // merge base (`LPR-R13-001`).
        let bases = merge_bases(cx, h, commit, &incoming)?;
        let (base_adoption, base_floor) = match bases.first() {
            Some(b) => h.gp(cx, b)?,
            None => (Value::Null, Value::Null),
        };
        let base = gp::effective_floor_of(&base_adoption, &base_floor)?;
        let first = gp::effective_floor_of(&parent_adoption, &parent_floor)?;
        let (inc_adoption, inc_floor) = h.gp(cx, &incoming)?;
        let inc = gp::effective_floor_of(&inc_adoption, &inc_floor)?;
        let mut bound = Map::new();
        for (section, key, kind) in gp::fields() {
            let f = py_subscript(py_subscript(&first, section)?, key)?;
            let b = py_subscript(py_subscript(&base, section)?, key)?;
            let i = py_subscript(py_subscript(&inc, section)?, key)?;
            let value = if py_eq(f, b) {
                i.clone()
            } else {
                gp::field_stricter(kind, f, i)?
            };
            bound
                .entry(section.to_owned())
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .expect("a section is a dict")
                .insert(key.to_owned(), value);
        }
        Value::Object(bound)
    } else if adoption_changed
        && adoption.is_object()
        && check_adoption_change(cx, h, commit)?.is_none()
    {
        // The reset: the commit introduces and validly records an adoption.
        gp::base_resolved(&adoption)?
    } else {
        gp::effective_floor_of(&parent_adoption, &parent_floor)?
    };
    let loosened = gp::loosened_fields(&bound, &merged)?;
    if !loosened.is_empty() {
        return Ok(Some(format!(
            "the floor is looser than its bound in {}",
            loosened.join(", ")
        )));
    }
    Ok(None)
}

/// `_range_for_floor(history)` (line 722): first-parent commits from `HEAD` back to and
/// including the newest adoption-introducing commit, or to the root.
pub(crate) fn range_for_floor(cx: Gp<'_>, h: &History) -> R<Vec<String>> {
    let mut result = Vec::new();
    for commit in &h.commits {
        result.push(commit.clone());
        let (adoption, _) = h.gp(cx, commit)?;
        let (parent_adoption, _) = h.first_parent_gp(cx, commit)?;
        if !py_eq(&adoption, &parent_adoption) && introduces_adoption(cx, h, commit, &adoption)? {
            break;
        }
    }
    Ok(result)
}

/// `adoption_merge_cause(repo_root, head=None)` (line 735): `{commit, sha256, parents}` of an
/// adoption that reached this line through a merge commit that does not introduce it, else
/// `None`.
pub fn adoption_merge_cause(cx: Gp<'_>, repo_root: &Path, head: &Value) -> R<Value> {
    let Some(h) = history(cx, repo_root, head)? else {
        return Ok(Value::Null);
    };
    for commit in &h.commits {
        let (adoption, _) = h.gp(cx, commit)?;
        let (parent_adoption, _) = h.first_parent_gp(cx, commit)?;
        if py_eq(&adoption, &parent_adoption) {
            continue;
        }
        let parents = h
            .parents
            .get(commit)
            .cloned()
            .ok_or_else(|| builtin("KeyError", py_repr_str(commit)))?;
        let sha = match &adoption {
            Value::Object(a) => match a.get("sha256") {
                Some(Value::String(s)) => s.clone(),
                _ => return Ok(Value::Null),
            },
            _ => return Ok(Value::Null),
        };
        if parents.len() > 1 && !introduces_adoption(cx, &h, commit, &adoption)? {
            let mut m = Map::new();
            m.insert("commit".into(), Value::String(commit.clone()));
            m.insert("sha256".into(), Value::String(sha));
            m.insert(
                "parents".into(),
                Value::Array(parents.into_iter().map(Value::String).collect()),
            );
            return Ok(Value::Object(m));
        }
        return Ok(Value::Null);
    }
    Ok(Value::Null)
}

fn failure(field: &str, commit: &str, reason: String) -> Value {
    let mut m = Map::new();
    m.insert("field".into(), Value::String(field.to_owned()));
    m.insert("commit".into(), Value::String(commit.to_owned()));
    m.insert("reason".into(), Value::String(reason));
    Value::Object(m)
}

fn strings(v: Vec<String>) -> Value {
    Value::Array(v.into_iter().map(Value::String).collect())
}

/// `verify_gate_policy_provenance(repo_root, head=None)` (line 769): `{ok, failures, range}`
/// of the adopted policy and the floor at `HEAD`, by content and by the chain of their changes.
/// Cached per `HEAD`.
pub fn verify_gate_policy_provenance(cx: Gp<'_>, repo_root: &Path, head: &Value) -> R<Value> {
    let Some(h) = history(cx, repo_root, head)? else {
        let mut m = Map::new();
        m.insert("ok".into(), Value::Bool(true));
        m.insert("failures".into(), Value::Array(Vec::new()));
        m.insert("range".into(), Value::Array(Vec::new()));
        return Ok(Value::Object(m));
    };
    let k = key(repo_root, &h.head);
    let cached = cx
        .cache
        .histories
        .borrow()
        .get(&k)
        .and_then(|e| e.provenance.clone());
    if let Some(p) = cached {
        return Ok(p);
    }
    let mut failures = Vec::new();
    // The adoption: the newest first-parent change, a removal included.
    for commit in &h.commits {
        let (adoption, _) = h.gp(cx, commit)?;
        let (parent_adoption, _) = h.first_parent_gp(cx, commit)?;
        if !py_eq(&adoption, &parent_adoption) {
            if let Some(reason) = check_adoption_change(cx, &h, commit)? {
                failures.push(failure(c::ADOPTION_KEY, commit, reason));
            }
            break;
        }
    }
    // The floor: every first-parent change since the newest introducing commit.
    let bounded = range_for_floor(cx, &h)?;
    for commit in &bounded {
        let (_, floor) = h.gp(cx, commit)?;
        let (_, parent_floor) = h.first_parent_gp(cx, commit)?;
        if !py_eq(&floor, &parent_floor) {
            if let Some(reason) = check_floor_change(cx, &h, commit)? {
                failures.push(failure(c::FLOOR_KEY, commit, reason));
            }
        }
    }
    let mut m = Map::new();
    m.insert("ok".into(), Value::Bool(failures.is_empty()));
    m.insert("failures".into(), Value::Array(failures));
    m.insert("range".into(), strings(bounded));
    let result = Value::Object(m);
    // `_HISTORY_CACHE[(str(repo_root), history.head)]["provenance"] = result`: the entry exists
    // unless `clear_caches` ran in between, which nothing here does.
    if let Some(entry) = cx.cache.histories.borrow_mut().get_mut(&k) {
        entry.provenance = Some(result.clone());
    }
    Ok(result)
}

/// `assert_gate_policy_fields_unchanged_or_tightened(repo_root, commit)` (line 806): the two
/// content rules applied to one commit; `GatePolicyFieldsChangedError` naming each failure, or
/// `GatePolicyError` when `commit` names no commit.
pub fn assert_gate_policy_fields_unchanged_or_tightened(
    cx: Gp<'_>,
    repo_root: &Path,
    commit: &Value,
) -> R<()> {
    let Some(sha) = head_commit(cx, repo_root, commit)? else {
        return Err(gate_policy_error(format!(
            "{} names no commit",
            py_repr_value(commit)
        )));
    };
    let h = history(cx, repo_root, &Value::String(sha.clone()))?
        .ok_or_else(|| builtin("AttributeError", "'NoneType' object has no attribute 'gp'"))?;
    let (adoption, floor) = h.gp(cx, &sha)?;
    let (parent_adoption, parent_floor) = h.first_parent_gp(cx, &sha)?;
    let mut failures: Vec<(String, String, String)> = Vec::new();
    if !py_eq(&adoption, &parent_adoption) {
        if let Some(reason) = check_adoption_change(cx, &h, &sha)? {
            failures.push((c::ADOPTION_KEY.to_owned(), sha.clone(), reason));
        }
    }
    if !py_eq(&floor, &parent_floor) {
        if let Some(reason) = check_floor_change(cx, &h, &sha)? {
            failures.push((c::FLOOR_KEY.to_owned(), sha.clone(), reason));
        }
    }
    if !failures.is_empty() {
        return Err(WorkflowError::gate_policy_fields_changed(&failures).into());
    }
    Ok(())
}

/// `gate_lowering_event(repo_root, state=None, head=None)` (line 843): `{sha256, adopted_at,
/// lowered, commit, label_lowered, label_agrees}` of the adoption now in effect when it lowers a
/// field, recomputed from history; `None` otherwise. `state` is not read.
pub fn gate_lowering_event(cx: Gp<'_>, repo_root: &Path, head: &Value) -> R<Value> {
    let Some(h) = history(cx, repo_root, head)? else {
        return Ok(Value::Null);
    };
    for commit in &h.commits {
        let (adoption, _) = h.gp(cx, commit)?;
        let (parent_adoption, parent_floor) = h.first_parent_gp(cx, commit)?;
        if py_eq(&adoption, &parent_adoption) {
            continue;
        }
        if gp::adopted_resolved(&adoption)?.is_none() {
            return Ok(Value::Null);
        }
        let policy = py_subscript(&adoption, "policy")?;
        let lowered = gp::adoption_lowering(&parent_adoption, &parent_floor, policy)?;
        if lowered.is_empty() {
            return Ok(Value::Null);
        }
        let a = adoption.as_object().expect("an adopted record is a dict");
        let label = match a.get("lowered") {
            Some(Value::Array(items)) => Some(items.clone()),
            _ => None,
        };
        let sha = py_subscript(&adoption, "sha256")?.clone();
        let lowered_v = strings(lowered);
        let agrees = match &label {
            Some(l) => py_eq(&Value::Array(l.clone()), &lowered_v),
            None => false,
        };
        let mut m = Map::new();
        m.insert("sha256".into(), sha);
        m.insert("adopted_at".into(), get_or_null(a, "adopted_at").clone());
        m.insert("lowered".into(), lowered_v);
        m.insert("commit".into(), Value::String(commit.clone()));
        m.insert(
            "label_lowered".into(),
            label.map_or(Value::Null, Value::Array),
        );
        m.insert("label_agrees".into(), Value::Bool(agrees));
        return Ok(Value::Object(m));
    }
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------------------------
// the file, the floor and the effective policy
// ---------------------------------------------------------------------------------------------

fn file_report_absent() -> Value {
    let mut m = Map::new();
    m.insert("present".into(), Value::Bool(false));
    m.insert("valid".into(), Value::Bool(false));
    m.insert("errors".into(), Value::Array(Vec::new()));
    m.insert("sha256".into(), Value::Null);
    m.insert("policy".into(), Value::Null);
    m.insert("resolved".into(), Value::Null);
    Value::Object(m)
}

fn file_report_error(error: String) -> Value {
    let mut m = Map::new();
    m.insert("present".into(), Value::Bool(true));
    m.insert("valid".into(), Value::Bool(false));
    m.insert("errors".into(), strings(vec![error]));
    m.insert("sha256".into(), Value::Null);
    m.insert("policy".into(), Value::Null);
    m.insert("resolved".into(), Value::Null);
    Value::Object(m)
}

/// `Path(repo_root) / POLICY_PATH`.
fn policy_path(repo_root: &Path) -> PathBuf {
    py_join(repo_root, Path::new(c::POLICY_PATH))
}

/// `read_policy_file(repo_root)` (line 879): the working-tree `GATE_POLICY.json` as `{present,
/// valid, errors, sha256, policy, resolved}`; a missing file is not present, a symlink or a
/// non-file is not a regular file, a failed read is unreadable. Never cached.
pub fn read_policy_file(repo_root: &Path) -> R<Value> {
    let path = policy_path(repo_root);
    if !py_is_symlink(&path) && !py_exists(&path) {
        return Ok(file_report_absent());
    }
    if py_is_symlink(&path) || !py_is_file(&path) {
        return Ok(file_report_error(format!(
            "{} is not a regular file",
            c::POLICY_PATH
        )));
    }
    match read_bytes(&path) {
        Ok(raw) => Ok(gp::parse_policy_bytes(&raw)?),
        Err(fail) => Ok(file_report_error(format!(
            "{} is unreadable: {}",
            c::POLICY_PATH,
            fail.text(&path)
        ))),
    }
}

/// `working_file_differs_from_head(repo_root)` (line 898): the working-tree `GATE_POLICY.json`
/// is not byte-identical to `HEAD`'s (absent on exactly one side, or different bytes).
pub fn working_file_differs_from_head(cx: Gp<'_>, repo_root: &Path) -> R<bool> {
    let path = policy_path(repo_root);
    let working = py_is_symlink(&path) || py_exists(&path);
    let mut committed: Option<String> = None;
    if head_commit_of_head(cx, repo_root)?.is_some() {
        let spec = format!("HEAD:{}", c::POLICY_PATH);
        let shown = git(
            cx,
            repo_root,
            &["rev-parse", "--verify", "--quiet", &spec],
            None,
            false,
        )?;
        committed = if shown.returncode == 0 {
            Some(py_strip(&decode(&shown.stdout)?).to_owned())
        } else {
            None
        };
    }
    let committed = match committed {
        Some(sha) if working => sha,
        other => return Ok(working != other.is_some()),
    };
    if py_is_symlink(&path) || !py_is_file(&path) {
        return Ok(true);
    }
    let hashed = git(
        cx,
        repo_root,
        &["hash-object", "--", c::POLICY_PATH],
        None,
        true,
    )?
    .stdout;
    Ok(py_strip(&decode(&hashed)?) != committed)
}

/// `observed_file_versions(repo_root, history, *, include_working=True)` (line 931): every
/// valid version of `GATE_POLICY.json` the Workflow can see, deduplicated by digest, as
/// `{sha256, resolved}`.
pub fn observed_file_versions(
    cx: Gp<'_>,
    repo_root: &Path,
    h: Option<&History>,
    include_working: bool,
) -> R<Vec<Value>> {
    let mut versions: Vec<(String, Value)> = Vec::new();
    let working = read_policy_file(repo_root)?;
    let entry = |report: &Value| -> (String, Value) {
        let sha = report["sha256"].as_str().unwrap_or_default().to_owned();
        let mut m = Map::new();
        m.insert("sha256".into(), report["sha256"].clone());
        m.insert("resolved".into(), report["resolved"].clone());
        (sha, Value::Object(m))
    };
    if include_working && working["valid"] == Value::Bool(true) {
        versions.push(entry(&working));
    }
    if let Some(h) = h {
        let mut blob_ids: Vec<String> = Vec::new();
        let skipped = if include_working {
            None
        } else {
            h.policy_blob(&h.head)
        };
        for commit in range_for_floor(cx, h)? {
            if let Some(sha) = h.policy_blob(&commit) {
                if Some(&sha) != skipped.as_ref() && !blob_ids.contains(&sha) {
                    blob_ids.push(sha);
                }
            }
        }
        for sha in &blob_ids {
            let parsed = gp::parse_policy_bytes(&blob(cx, repo_root, sha)?)?;
            if parsed["valid"] == Value::Bool(true) {
                let (digest, v) = entry(&parsed);
                if !versions.iter().any(|(d, _)| *d == digest) {
                    versions.push((digest, v));
                }
            }
        }
    }
    Ok(versions.into_iter().map(|(_, v)| v).collect())
}

/// `_committed_gp(history)` (line 961): `(adoption, floor)` at `HEAD`, `(None, None)` without a
/// history.
pub fn committed_gp(cx: Gp<'_>, h: Option<&History>) -> R<(Value, Value)> {
    match h {
        Some(h) => h.gp(cx, &h.head),
        None => Ok((Value::Null, Value::Null)),
    }
}

/// `(state or {}).get(key)`.
fn state_or_empty_get(state: &Value, key: &str) -> R<Value> {
    if !py_truthy(state) {
        return Ok(Value::Null);
    }
    Ok(py_get(state, key)?.cloned().unwrap_or(Value::Null))
}

#[cfg(test)]
thread_local! {
    /// What `virtual_floor` answers instead, as the Python tests patch `_virtual_floor`: a real
    /// one is never looser than `HEAD`'s floor.
    pub(crate) static VIRTUAL_FLOOR: std::cell::RefCell<Option<Value>> =
        const { std::cell::RefCell::new(None) };
}

/// `_virtual_floor(repo_root, state, history, base, *, include_working=True)` (line 965): the
/// field-wise stricter of the committed floor (else `base`), a valid working-tree floor and every
/// observed file version, with the sorted observed digests; `(None, [])` when it is no stricter
/// than `base` and no floor exists.
pub fn virtual_floor(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    h: Option<&History>,
    base: &Value,
    include_working: bool,
) -> R<(Option<Value>, Vec<String>)> {
    #[cfg(test)]
    if let Some(floor) = VIRTUAL_FLOOR.with(|v| v.borrow().clone()) {
        return Ok((Some(floor), Vec::new()));
    }
    let (_, committed) = committed_gp(cx, h)?;
    let floor = gp::floor_resolved(&committed);
    let mut candidates: Vec<Value> = Vec::new();
    let working = state_or_empty_get(state, c::FLOOR_KEY)?;
    if gp::floor_resolved(&working).is_some() && gp::floor_record_errors(&working)?.is_empty() {
        candidates.push(py_subscript(&working, "policy")?.clone());
    }
    let observed = observed_file_versions(cx, repo_root, h, include_working)?;
    let mut result = floor.clone().unwrap_or_else(|| base.clone());
    for candidate in &candidates {
        result = gp::stricter(&result, candidate)?;
    }
    for version in &observed {
        result = gp::stricter(&result, &version["resolved"])?;
    }
    if floor.is_none() && py_eq(&result, base) && candidates.is_empty() {
        return Ok((None, Vec::new()));
    }
    let mut digests: Vec<String> = observed
        .iter()
        .map(|v| v["sha256"].as_str().unwrap_or_default().to_owned())
        .collect();
    digests.sort();
    Ok((Some(result), digests))
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

/// `effective_policy(repo_root, state=None, *, ignore_file=False)` (line 989): `{policy, source,
/// digest, base, file, floor, ignored_fields, provenance, gate_lowering, adoption_merge}`;
/// `policy` is the resolved form. Never raises on a bad file.
pub fn effective_policy(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    ignore_file: bool,
) -> R<Value> {
    let h = history_of_head(cx, repo_root)?;
    let mut file_info = read_policy_file(repo_root)?;
    if ignore_file {
        file_info = file_report_absent();
    }
    let provenance = verify_gate_policy_provenance(cx, repo_root, &Value::Null)?;
    let ok = provenance["ok"] == Value::Bool(true);
    let lowering = if ok {
        gate_lowering_event(cx, repo_root, &Value::Null)?
    } else {
        Value::Null
    };
    let (adoption, committed_floor) = committed_gp(cx, h.as_deref())?;
    let base = if ok {
        gp::base_resolved(&adoption)?
    } else {
        gp::default_resolved()
    };
    let base_source = if ok && gp::adopted_resolved(&adoption)?.is_some() {
        "adopted"
    } else {
        "default"
    };
    let file = obj(["present", "valid", "errors", "sha256"]
        .into_iter()
        .map(|k| (k, file_info[k].clone()))
        .collect());
    let adoption_merge = adoption_merge_cause(cx, repo_root, &Value::Null)?;
    let mut report = Map::new();
    report.insert("file".into(), file);
    report.insert("provenance".into(), provenance);
    report.insert("gate_lowering".into(), lowering);
    report.insert("ignored_fields".into(), Value::Array(Vec::new()));
    report.insert("adoption_merge".into(), adoption_merge);
    if !ok {
        // `report.update({policy, source, digest, base, floor})`: the keys in that order.
        let resolved = gp::all_human_resolved();
        let digest = Value::String(gp::policy_digest(&resolved)?);
        report.insert("policy".into(), resolved);
        report.insert("source".into(), Value::String("provenance_failed".into()));
        report.insert("digest".into(), digest);
        report.insert(
            "base".into(),
            obj(vec![
                ("source", Value::String("default".into())),
                ("sha256", Value::Null),
            ]),
        );
        report.insert(
            "floor".into(),
            obj(vec![
                ("present", Value::Bool(false)),
                ("digest", Value::Null),
                ("pending", Value::Bool(false)),
            ]),
        );
        return Ok(Value::Object(report));
    }
    let (floor, observed) = virtual_floor(cx, repo_root, state, h.as_deref(), &base, !ignore_file)?;
    let mut effective = match &floor {
        Some(f) => gp::stricter(&base, f)?,
        None => base.clone(),
    };
    let floor_stricter = match &floor {
        Some(f) => !gp::tightened_fields(&base, f)?.is_empty(),
        None => false,
    };
    let mut ignored: Vec<String> = Vec::new();
    let present = file_info["present"] == Value::Bool(true);
    let valid = file_info["valid"] == Value::Bool(true);
    let source: String = if present && !valid {
        "invalid".into()
    } else if valid {
        let resolved = &file_info["resolved"];
        effective = gp::stricter(&effective, resolved)?;
        ignored = gp::loosened_fields(&effective, resolved)?;
        if py_eq(resolved, &base) && !floor_stricter {
            base_source.into()
        } else if !ignored.is_empty() {
            "file_loosening_ignored".into()
        } else {
            "file_tightened".into()
        }
    } else if floor_stricter {
        "floor".into()
    } else {
        base_source.into()
    };
    let committed_floor_resolved = gp::floor_resolved(&committed_floor);
    // `report.update({policy, source, digest, base, floor, ignored_fields})`: new keys in that
    // order, `ignored_fields` keeping its place.
    let digest = Value::String(gp::policy_digest(&effective)?);
    report.insert("policy".into(), effective);
    report.insert("source".into(), Value::String(source));
    report.insert("digest".into(), digest);
    let base_sha = if base_source == "adopted" {
        py_subscript(&adoption, "sha256")?.clone()
    } else {
        Value::Null
    };
    report.insert(
        "base".into(),
        obj(vec![
            ("source", Value::String(base_source.into())),
            ("sha256", base_sha),
        ]),
    );
    let pending = match (&floor, &committed_floor_resolved) {
        (None, _) => false,
        (Some(f), Some(cf)) => !py_eq(f, cf),
        (Some(_), None) => true,
    };
    let floor_digest = match &floor {
        Some(f) => Value::String(gp::policy_digest(f)?),
        None => Value::Null,
    };
    report.insert(
        "floor".into(),
        obj(vec![
            ("present", Value::Bool(floor.is_some())),
            ("digest", floor_digest),
            ("pending", Value::Bool(pending)),
            ("observed", strings(observed)),
        ]),
    );
    report.insert("ignored_fields".into(), strings(ignored));
    Ok(Value::Object(report))
}

/// `record_gate_policy_floor(repo_root, state, now)` (line 1053): the state with the floor set
/// to the stricter of its current value and every file version the Workflow can see; `None`
/// stands for the Python's `state` itself (the same object, which
/// `workflow_state.commit_gate_policy_floor` tests with `is`).
pub fn record_gate_policy_floor(
    cx: Gp<'_>,
    repo_root: &Path,
    state: &Value,
    now: &Value,
) -> R<Option<Value>> {
    let h = history_of_head(cx, repo_root)?;
    if verify_gate_policy_provenance(cx, repo_root, &Value::Null)?["ok"] != Value::Bool(true) {
        return Ok(None);
    }
    let (adoption, committed) = committed_gp(cx, h.as_deref())?;
    let base = gp::base_resolved(&adoption)?;
    let (floor, observed) = virtual_floor(cx, repo_root, state, h.as_deref(), &base, true)?;
    let Some(floor) = floor else {
        return Ok(None);
    };
    let current = py_get(state, c::FLOOR_KEY)?.cloned().unwrap_or(Value::Null);
    if gp::floor_resolved(&current).is_some_and(|f| py_eq(&f, &floor)) {
        return Ok(None);
    }
    let mut new_state = state.clone();
    let record = if gp::floor_resolved(&committed).is_some_and(|f| py_eq(&f, &floor)) {
        // A working-tree edit removed or loosened the committed floor: the committed one stands.
        committed
    } else {
        // `{"policy", "digest", "recorded_at", "observed"}`, in the Python's order: the record is
        // written into the state file as it is built.
        let digest = Value::String(gp::policy_digest(&floor)?);
        obj(vec![
            ("policy", floor),
            ("digest", digest),
            ("recorded_at", now.clone()),
            ("observed", strings(observed)),
        ])
    };
    new_state
        .as_object_mut()
        .expect("state.get succeeded, so it is a dict")
        .insert(c::FLOOR_KEY.to_owned(), record);
    Ok(Some(new_state))
}

/// `verify_check(repo_root, state=None)` (line 1106): `verify`'s advisory `gate_policy` check,
/// `(status, detail)`.
pub fn verify_check(cx: Gp<'_>, repo_root: &Path, state: &Value) -> R<(String, String)> {
    let effective = effective_policy(cx, repo_root, state, false)?;
    let mut fails: Vec<String> = Vec::new();
    let mut warns: Vec<String> = Vec::new();
    let provenance = &effective["provenance"];
    for f in provenance["failures"].as_array().into_iter().flatten() {
        fails.push(format!(
            "the {} fails provenance at {}: {}; every gate is human until a new \
             /adopt-gate-policy commit restores a normal state",
            py_str_value(&f["field"]),
            prefix(f["commit"].as_str().unwrap_or_default(), 12),
            py_str_value(&f["reason"])
        ));
    }
    let file_info = &effective["file"];
    let present = file_info["present"] == Value::Bool(true);
    if present && file_info["valid"] != Value::Bool(true) {
        let errors: Vec<String> = file_info["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .map(py_str_value)
            .collect();
        fails.push(format!(
            "{} is invalid ({}); the adopted policy and the recorded floor stay in effect",
            c::POLICY_PATH,
            errors.join("; ")
        ));
    }
    let source = effective["source"].as_str().unwrap_or_default().to_owned();
    match source.as_str() {
        "file_tightened" => warns.push(format!(
            "{} ({}) is not adopted and tightens the policy; it takes effect now and stays in \
             effect once observed",
            c::POLICY_PATH,
            prefix(file_info["sha256"].as_str().unwrap_or_default(), 12)
        )),
        "file_loosening_ignored" => {
            let ignored: Vec<String> = effective["ignored_fields"]
                .as_array()
                .into_iter()
                .flatten()
                .map(py_str_value)
                .collect();
            warns.push(format!(
                "{} loosens {}; the loosening is ignored (only /adopt-gate-policy loosens)",
                c::POLICY_PATH,
                ignored.join(", ")
            ));
        }
        "floor" => warns.push(format!(
            "the recorded floor holds a setting {} no longer carries; it stays in effect (only \
             /adopt-gate-policy lowers it)",
            c::POLICY_PATH
        )),
        _ => {}
    }
    if py_truthy(&effective["floor"]["pending"]) {
        warns.push(
            "a stricter setting is observed but not yet recorded in a committed floor (a \
             /satisfy-gate run records it, or adopt it)"
                .to_owned(),
        );
    }
    let lowering = &effective["gate_lowering"];
    if !lowering.is_null() {
        let lowered: Vec<String> = lowering["lowered"]
            .as_array()
            .into_iter()
            .flatten()
            .map(py_str_value)
            .collect();
        warns.push(format!(
            "gate-lowering event: the adoption {} (commit {}) lowers {}",
            py_str_value(&gp::py_prefix(&lowering["sha256"], 12)?),
            prefix(lowering["commit"].as_str().unwrap_or_default(), 12),
            lowered.join(", ")
        ));
        if lowering["label_agrees"] != Value::Bool(true) {
            warns.push(format!(
                "the adoption's recorded lowered label {} disagrees with the recomputed lowering \
                 {}",
                py_repr_value(&lowering["label_lowered"]),
                py_repr_value(&lowering["lowered"])
            ));
        }
    }
    let cause = &effective["adoption_merge"];
    if !cause.is_null() && provenance["ok"] == Value::Bool(true) {
        let h = history_of_head(cx, repo_root)?;
        let (adoption, _) = committed_gp(cx, h.as_deref())?;
        if !gp::tightened_fields(&gp::base_resolved(&adoption)?, &effective["policy"])?.is_empty() {
            warns.push(gp::adoption_merge_notice(cause)?);
        }
    }
    let unreferenced = crate::gate_policy_evidence::unreferenced_runs(state)?;
    if !unreferenced.is_empty() {
        let shown: Vec<String> = unreferenced.iter().take(5).cloned().collect();
        warns.push(format!(
            "{} review verdict(s) were recorded without a run_ref, so the producing run cannot \
             be traced ({}{})",
            unreferenced.len(),
            shown.join(", "),
            if unreferenced.len() > 5 { ", ..." } else { "" }
        ));
    }
    if !fails.is_empty() {
        fails.extend(warns);
        return Ok(("fail".into(), fails.join("; ")));
    }
    if !warns.is_empty() {
        return Ok(("warn".into(), warns.join("; ")));
    }
    if source == "adopted" {
        return Ok((
            "pass".into(),
            format!(
                "the adopted policy {} is in effect",
                py_str_value(&gp::py_prefix(&effective["base"]["sha256"], 12)?)
            ),
        ));
    }
    Ok((
        "pass".into(),
        if present {
            "the file equals the default policy".into()
        } else {
            "no gate policy file; the default applies".into()
        },
    ))
}

/// An error of this module as the `WorkflowError` the seams return: a git-seam error keeps its
/// class and text (`CalledProcessError`, `FileNotFoundError`, ...).
pub fn into_workflow_error(e: Error) -> WorkflowError {
    match e {
        Error::Workflow(w) => w,
        Error::Git(g) => WorkflowError::stdlib(g.class_name(), g.to_string()),
        Error::Carried(inner, _) => into_workflow_error(*inner),
    }
}
