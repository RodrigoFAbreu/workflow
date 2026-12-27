//! The candidate that a tester is handed: every tracked path at the head, read from the tree of the
//! real repository before the run, and the flows and the setup of its checklist.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::posixpath::{dirname, join, normpath};
use workflow_core::pyfmt::{py_repr_str, py_strip};
use workflow_platform::process::Interrupts;

use super::checklist::{read_flows, Flow, ReadFile, SECTION_TITLE};
use super::git::git;
use super::host_commands::host_setup;
use super::results::sha256_bytes;
use super::{string, unavailable, Refusal, RefusalKind, Result, UNAVAILABLE_ENFORCEMENT};
use crate::runtime::evidence;

/// The checklist's file, relative to the root of the repository.
pub const CHECKLIST_PATH: &str = "docs/ACTIVE_MILESTONE.md";
const LINK_MODE: &str = "120000";

/// One tracked path. The size and the sha256 are those of the blob; for a symlink that is the text of
/// its target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManifestEntry {
    /// As Git states it.
    pub mode: String,
    pub size: u64,
    pub digest: String,
    pub blob: String,
    /// Of a symlink.
    pub target: Option<OsString>,
}

pub type Manifest = BTreeMap<OsString, ManifestEntry>;

/// What the tester is handed.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub repo_root: PathBuf,
    pub head: String,
    pub branch: String,
    pub manifest: Manifest,
    pub root_gitignore: String,
    pub checklist_blob: String,
}

impl Candidate {
    /// The text of a tracked file at the head. `None` for a path that is not tracked, a symlink and a
    /// file that is not UTF-8.
    pub fn read_text(&self, rel: &OsStr, interrupts: &Interrupts) -> Result<Option<String>> {
        let entry = self.manifest.get(rel);
        let Some(entry) = entry.filter(|entry| entry.target.is_none()) else {
            return Ok(None);
        };
        let args = ["cat-file", "blob", &entry.blob].map(OsStr::new);
        let data = git(&self.repo_root, &args, None, interrupts)?;
        Ok(String::from_utf8(data).ok())
    }
}

/// What `git cat-file --batch` printed for each request. The answer for an object that is missing has
/// no size: Python's `IndexError`.
fn read_batch(raw: &[u8], count: usize) -> Result<Vec<&[u8]>, WorkflowError> {
    let mut found = Vec::new();
    let mut rest = raw;
    for _ in 0..count {
        let end = rest.iter().position(|byte| *byte == b'\n');
        let end =
            end.ok_or_else(|| WorkflowError::builtin("ValueError", "subsection not found"))?;
        let (header, data) = (String::from_utf8_lossy(&rest[..end]), &rest[end + 1..]);
        let size = header.split_ascii_whitespace().nth(2);
        let size =
            size.ok_or_else(|| WorkflowError::builtin("IndexError", "list index out of range"))?;
        let size: usize = size.parse().map_err(|_| {
            let message = format!(
                "invalid literal for int() with base 10: b{}",
                py_repr_str(size)
            );
            WorkflowError::builtin("ValueError", message)
        })?;
        found.push(&data[..size.min(data.len())]);
        rest = data.get(size + 1..).unwrap_or_default();
    }
    Ok(found)
}

/// The contents of `blobs`, in their order.
fn read_blobs<T>(
    repo_root: &Path,
    blobs: &[&str],
    interrupts: &Interrupts,
    read: impl Fn(&[&[u8]]) -> T,
) -> Result<T> {
    let requests: String = blobs.iter().map(|blob| format!("{blob}\n")).collect();
    let args = ["cat-file", "--batch"].map(OsStr::new);
    let raw = git(repo_root, &args, Some(requests.into_bytes()), interrupts)?;
    Ok(read(&read_batch(&raw, blobs.len())?))
}

/// Reads the candidate from the tree of `head`. A submodule is refused, and so is a checklist that is
/// not tracked.
pub fn capture_candidate(
    repo_root: &Path,
    head: &str,
    branch: Option<&str>,
    interrupts: &Interrupts,
) -> Result<Candidate> {
    let refuse = |message: String| unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]);
    let args = ["ls-tree", "-r", "-z", "--full-tree", head].map(OsStr::new);
    let listing = git(repo_root, &args, None, interrupts)?;
    let mut rows: Vec<(String, String, OsString)> = Vec::new();
    for record in listing.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let tab = record.iter().position(|byte| *byte == b'\t');
        let (meta, name) = record.split_at(tab.unwrap_or(record.len()));
        let name = name.strip_prefix(b"\t").unwrap_or_default();
        let meta = String::from_utf8_lossy(meta);
        let [mode, kind, blob] = meta.split_ascii_whitespace().collect::<Vec<_>>()[..] else {
            let message = "not enough values to unpack (expected 3)";
            return Err(WorkflowError::builtin("ValueError", message).into());
        };
        if kind != "blob" {
            let name = py_repr_str(&String::from_utf8_lossy(name));
            let message = format!(
                "the tree holds {kind} entry {name}, which the sandbox does not support (a submodule)"
            );
            return Err(refuse(message).into());
        }
        rows.push((mode.into(), blob.into(), OsString::from_vec(name.to_vec())));
    }
    let mut manifest = Manifest::new();
    if !rows.is_empty() {
        let blobs: Vec<&str> = rows.iter().map(|(_, blob, _)| blob.as_str()).collect();
        manifest = read_blobs(repo_root, &blobs, interrupts, |contents| {
            let entries = rows.iter().zip(contents).map(|((mode, blob, name), data)| {
                let target = (mode == LINK_MODE).then(|| OsStr::from_bytes(data).to_owned());
                let entry = ManifestEntry {
                    mode: mode.clone(),
                    size: data.len() as u64,
                    digest: sha256_bytes(data),
                    blob: blob.clone(),
                    target,
                };
                (name.clone(), entry)
            });
            entries.collect()
        })?;
    }
    let checklist = manifest.get(OsStr::new(CHECKLIST_PATH));
    let checklist_blob = checklist
        .ok_or_else(|| refuse(format!("{CHECKLIST_PATH} is not tracked at {head}")))?
        .blob
        .clone();
    let object = format!("{head}:{CHECKLIST_PATH}");
    let named = git(
        repo_root,
        &["rev-parse", &object].map(OsStr::new),
        None,
        interrupts,
    )?;
    let named = String::from_utf8_lossy(&named);
    let named = py_strip(&named);
    if named != checklist_blob {
        let message = format!("the manifest's checklist blob {checklist_blob} is not {named}");
        return Err(refuse(message).into());
    }
    let root_gitignore = match manifest.get(OsStr::new(".gitignore")) {
        None => String::new(),
        Some(entry) => read_blobs(repo_root, &[&entry.blob], interrupts, |contents| {
            String::from_utf8_lossy(contents[0]).into_owned()
        })?,
    };
    let branch = branch.filter(|branch| !branch.is_empty());
    Ok(Candidate {
        repo_root: repo_root.to_owned(),
        head: head.to_owned(),
        branch: branch.unwrap_or("functional-test").to_owned(),
        manifest,
        root_gitignore,
        checklist_blob,
    })
}

/// Hands the checklist's text to `read`, with the reader of a link in it: a tracked file, whose path
/// does not leave the root of the repository.
fn with_checklist<T>(
    candidate: &Candidate,
    interrupts: &Interrupts,
    read: impl FnOnce(&str, Option<ReadFile>) -> Result<T>,
) -> Result<T> {
    let text = candidate.read_text(OsStr::new(CHECKLIST_PATH), interrupts)?;
    let text = text.ok_or_else(|| Refusal {
        kind: RefusalKind::ChecklistUnrecognised,
        message: format!("{CHECKLIST_PATH} cannot be read at {}", candidate.head),
        evidence: evidence(vec![
            ("section", string(SECTION_TITLE)),
            ("reason", string("unreadable")),
        ]),
    })?;
    let linked = |link: &str| {
        let path = link.split('#').next().unwrap_or_default();
        let path = join(&dirname(CHECKLIST_PATH.as_bytes()), &[path.as_bytes()]);
        let path = normpath(&path);
        if path.starts_with(b"/") || path == b".." || path.starts_with(b"../") {
            return Ok(None);
        }
        candidate.read_text(OsStr::from_bytes(&path), interrupts)
    };
    read(&text, Some(&linked))
}

/// The flows of the candidate's checklist.
pub fn candidate_flows(candidate: &Candidate, interrupts: &Interrupts) -> Result<Vec<Flow>> {
    with_checklist(candidate, interrupts, read_flows)
}

/// The setup that the candidate's checklist declares, as [`host_setup`] reads it.
pub fn candidate_setup(
    candidate: &Candidate,
    interrupts: &Interrupts,
) -> Result<Option<Vec<String>>> {
    with_checklist(candidate, interrupts, host_setup)
}
