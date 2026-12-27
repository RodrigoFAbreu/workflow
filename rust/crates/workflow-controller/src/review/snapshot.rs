//! What shows that the real repository changed during a review.

use std::collections::BTreeSet;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use workflow_core::fingerprint_worktree::encode_link_target;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    py_is_dir, py_is_file, py_is_symlink, py_join, py_path_sort_key, py_realpath, py_rglob_star,
};
use workflow_core::pyfmt::py_strip;
use workflow_core::wferr;
use workflow_platform::process::Interrupts;

use super::{Result, ReviewError};
use crate::functional_review::{FileState, Snapshot};
use crate::gitrepo::{self, status_path, GitRepoError};
use crate::runtime::{git_exception, raw_text, Raised};

/// The sha256 of a file, links followed; `None` when it cannot be read.
pub fn sha256_file(path: &Path) -> Option<String> {
    let mut digest = Sha256::new();
    io::copy(&mut std::fs::File::open(path).ok()?, &mut digest).ok()?;
    Some(
        digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// One digest over the names and contents of all files below `root`; `None` when it is no folder. A
/// name that is not UTF-8 is Python's `UnicodeEncodeError`.
fn tree_digest(root: &Path) -> Result<Option<String>> {
    if !py_is_dir(root) {
        return Ok(None);
    }
    let mut files = py_rglob_star(root);
    files.retain(|file| py_is_file(&py_join(root, file)));
    files.sort_by_cached_key(|file| py_path_sort_key(file));
    let mut entries = Vec::new();
    for file in &files {
        if !entries.is_empty() {
            entries.push(b'\n');
        }
        entries.extend_from_slice(file.as_os_str().as_bytes());
        entries.push(0);
        let digest = sha256_file(&py_join(root, file));
        entries.extend_from_slice(digest.as_deref().unwrap_or("None").as_bytes());
    }
    Ok(Some(sha256_hex(
        &encode_link_target(&entries).map_err(raised)?,
    )))
}

pub(crate) fn raised(error: wferr::Error) -> Raised {
    match error {
        wferr::Error::Git(error) => git_exception(&error).into(),
        wferr::Error::Workflow(error) => error.into(),
        wferr::Error::Carried(inner, _) => raised(*inner),
    }
}

/// Whether a status entry is about one of the folders alone: the folder itself, what is below it, or
/// an untracked folder around it.
fn is_only_about(entry: &str, folders: &[String]) -> bool {
    let path = status_path(entry);
    !path.is_empty()
        && folders.iter().any(|folder| {
            let below = format!("{folder}/");
            path.trim_end_matches('/') == folder
                || path.starts_with(&below)
                || (path.ends_with('/') && below.starts_with(path))
        })
}

/// The state of the repository at `root` without the paths of `exclude`: `HEAD`, the status, the refs,
/// the configuration, and size and content of every file that Git does not ignore, because a second
/// change to a changed file does not show in the status. With it the feedback folder and the identity
/// of the state. Nothing is written to `.git`. A `None` for the file is one that is listed but gone.
pub fn snapshot_repository(
    root: &Path,
    feedback_dir: Option<&Path>,
    state_identity: Option<&str>,
    exclude: &[PathBuf],
    interrupts: &Interrupts,
) -> Result<Snapshot> {
    let check = || interrupts.check().map_err(|_| ReviewError::Interrupted);
    let git = |args: &[&str]| -> Result<String> {
        check()?;
        let quiet = ["--no-optional-locks", "-c", "core.fsmonitor=false"];
        let done = gitrepo::git(root, &[&quiet, args].concat(), None, gitrepo::Mode::Read);
        done.map_err(|error| match (check(), error) {
            // The Ctrl-C reached Git too.
            (Err(interrupted), _) => interrupted,
            (_, GitRepoError::Refused(error)) => error.into(),
            (_, GitRepoError::Raised(error)) => raised(error).into(),
        })
    };
    let exclude: Vec<String> = exclude.iter().map(|path| raw_text(path)).collect();
    let is_excluded = |file: &str| {
        exclude.iter().any(|folder| {
            let rest = file.strip_prefix(folder.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };

    let head = py_strip(&git(&["rev-parse", "HEAD"])?).to_owned();
    let status = git(&["status", "--porcelain=v1", "-z"])?;
    let entries = status.split('\0');
    let entries: Vec<&str> = entries
        .filter(|entry| !is_only_about(entry, &exclude))
        .collect();
    let refs = git(&["for-each-ref", "--format=%(refname) %(objectname)"])?;
    let listing = git(&[
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ])?;
    let files: BTreeSet<&str> = listing
        .split('\0')
        .filter(|file| !file.is_empty())
        .collect();
    let mut states = std::collections::BTreeMap::new();
    for file in files.into_iter().filter(|file| !is_excluded(file)) {
        check()?;
        let path = py_join(root, Path::new(file));
        let state = std::fs::symlink_metadata(&path).ok().map(|info| {
            let regular = py_is_file(&path) && !py_is_symlink(&path);
            FileState {
                size: info.len(),
                digest: regular.then(|| sha256_file(&path)).flatten(),
            }
        });
        states.insert(file.to_owned(), state);
    }
    let common = git(&["rev-parse", "--git-common-dir"])?;
    let common = py_realpath(&py_join(root, Path::new(py_strip(&common))))?;
    Ok(Snapshot {
        head,
        status: entries.join("\0"),
        refs,
        config: sha256_file(&common.join("config")),
        feedback: feedback_dir.map(tree_digest).transpose()?.flatten(),
        state_identity: state_identity.map(str::to_owned),
        files: states,
    })
}

/// The names of the facts that differ, then the files as `file:PATH`. Any difference voids the verdict.
pub fn compare_snapshots(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    before.differences(after)
}
