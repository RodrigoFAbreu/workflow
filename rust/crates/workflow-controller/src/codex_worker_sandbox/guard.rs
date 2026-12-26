//! The guard of a worker's `.git`: a digest of it before and after a run, and the refusal of a change
//! that is not a commit's.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::FileType;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{is_not_found, oserror, path_text, py_join, read_bytes, str_units};

use crate::review::{refuse, Result, ReviewError};
use crate::runtime::{raw_text, scandir};
use crate::value::Value;

/// The folders of `.git` that a commit writes: only what they are is recorded.
const EXCLUDED_ROOTS: [&str; 3] = ["objects", "refs", "logs"];
/// The files that a commit or an automatic gc writes, besides `*.lock`: they are not recorded.
const EXCLUDED_FILES: [&str; 6] = [
    "index",
    "HEAD",
    "ORIG_HEAD",
    "COMMIT_EDITMSG",
    "packed-refs",
    "info/refs",
];
/// The folder in which the Workflow keeps its checkpoints. With the setting `workflow_metadata` it counts
/// as one that a commit writes.
const METADATA_ROOT: &str = "ai-workflow";
const METADATA_SETTING: &str = "workflow_metadata";
/// The files that name an object store outside the repository.
const ALTERNATES: [&str; 2] = ["objects/info/alternates", "objects/info/http-alternates"];

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn refused(message: String, entry: impl Into<String>) -> ReviewError {
    let evidence = vec![("check", string("guard")), ("entry", string(entry))];
    refuse(message, evidence)
}

fn kind_of(kind: FileType) -> &'static str {
    if kind.is_symlink() {
        "symlink"
    } else if kind.is_dir() {
        "dir"
    } else if kind.is_file() {
        "file"
    } else {
        "special"
    }
}

/// Whether a commit may add, change or remove this file or folder.
fn is_excluded(rel: &OsStr, kind: &str, workflow_metadata: bool) -> bool {
    let rel = rel.as_bytes();
    let first = rel.split(|byte| *byte == b'/').next().unwrap_or_default();
    let is_first = |root: &str| first == root.as_bytes();
    if EXCLUDED_ROOTS.into_iter().any(is_first) || (workflow_metadata && is_first(METADATA_ROOT)) {
        return true;
    }
    let mut files = EXCLUDED_FILES.iter();
    kind == "file" && (files.any(|file| file.as_bytes() == rel) || rel.ends_with(b".lock"))
}

/// The digest of the worktree's `.git`, as a job's record keeps it: what `.git` itself is, the kind and
/// mode of each entry and the content of each file but what a commit writes, what the folders are that a
/// commit writes, every link and special file, and whether there is a file of alternates. No link is
/// followed.
///
/// With `workflow_metadata`, for the implementer only, the Workflow's own folder may change too.
pub fn guard_digest(worktree: &Path, workflow_metadata: bool) -> Result<Value> {
    let git = py_join(worktree, Path::new(".git"));
    // What an entry is; `None` when it is gone.
    let kind = |path: &Path, entry: &str| match std::fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(kind_of(info.file_type()))),
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(unreadable(path, at(path)(error), entry)),
    };
    let top = kind(&git, ".git")?.unwrap_or("missing");
    let (mut entries, mut roots, mut special) = (Vec::new(), Vec::new(), Vec::new());
    let mut alternates = false;
    if top == "dir" {
        let metadata = workflow_metadata.then_some(METADATA_ROOT);
        for root in EXCLUDED_ROOTS.into_iter().chain(metadata) {
            if let Some(kind) = kind(&git.join(root), root)? {
                roots.push((root.to_owned(), string(kind)));
            }
        }
        let is_there = |file: &&str| std::fs::symlink_metadata(git.join(file)).is_ok();
        alternates = ALTERNATES.iter().any(is_there);
        walk(&git, workflow_metadata, &mut entries, &mut special)?;
    }
    special.sort_by_cached_key(|name: &OsString| str_units(name.as_bytes()));
    let special = special.iter().map(|name| string(shown(name)));
    let mut digest = vec![
        ("git".to_owned(), string(top)),
        ("entries".to_owned(), Value::Dict(entries)),
        ("roots".to_owned(), Value::Dict(roots)),
        ("special".to_owned(), Value::List(special.collect())),
        ("alternates".to_owned(), Value::Bool(alternates)),
    ];
    if workflow_metadata {
        digest.push((METADATA_SETTING.to_owned(), Value::Bool(true)));
    }
    Ok(Value::Dict(digest))
}

fn shown(name: &OsStr) -> String {
    raw_text(Path::new(name))
}

fn at(path: &Path) -> impl Fn(io::Error) -> WorkflowError + '_ {
    move |error| oserror(&error, Some(path), None)
}

fn unreadable(path: &Path, error: WorkflowError, entry: impl Into<String>) -> ReviewError {
    let message = format!("cannot read {}: {}", path_text(path), error.message());
    refused(message, entry)
}

/// Records every entry of `.git`. An entry that cannot be read refuses, under the name of its folder.
fn walk(
    git: &Path,
    workflow_metadata: bool,
    entries: &mut Vec<(String, Value)>,
    special: &mut Vec<OsString>,
) -> Result<()> {
    let mut folders = vec![OsString::new()];
    while let Some(folder) = folders.pop() {
        let directory = py_join(git, Path::new(&folder));
        let entry = if folder.is_empty() {
            ".git".to_owned()
        } else {
            shown(&folder)
        };
        let failed = |error| unreadable(&directory, error, entry.as_str());
        let mut children = scandir(&directory).map_err(failed)?;
        children.sort_by_cached_key(|(name, _)| str_units(name.as_bytes()));
        for (name, _) in children {
            let path = directory.join(&name);
            let mut rel = folder.clone();
            if !rel.is_empty() {
                rel.push("/");
            }
            rel.push(name);
            let info = std::fs::symlink_metadata(&path).map_err(at(&path));
            let info = info.map_err(failed)?;
            let kind = kind_of(info.file_type());
            if matches!(kind, "symlink" | "special") {
                special.push(rel);
                continue;
            }
            if !is_excluded(&rel, kind, workflow_metadata) {
                let mut record = format!("{kind} {:o}", info.mode() & 0o7777);
                if kind == "file" {
                    let data = read_bytes(&path).map_err(|error| failed(error.exception(&path)))?;
                    record.push_str(&format!(" {}", sha256_hex(&data)));
                }
                entries.push((shown(&rel), string(record)));
            }
            if kind == "dir" {
                folders.push(rel);
            }
        }
    }
    Ok(())
}

fn has_metadata(digest: &Value) -> bool {
    digest.get(METADATA_SETTING).is_some_and(Value::truthy)
}

/// The digest of the worktree taken with the setting of `reference`, a recorded one.
pub fn guard_digest_like(worktree: &Path, reference: &Value) -> Result<Value> {
    guard_digest(worktree, has_metadata(reference))
}

/// The items of a table of a digest, each with its text.
fn table<'a>(digest: &'a Value, key: &str) -> Vec<(&'a str, &'a str)> {
    let Some(Value::Dict(items)) = digest.get(key) else {
        return Vec::new();
    };
    let items = items.iter();
    items
        .map(|(name, value)| (name.as_str(), text(value)))
        .collect()
}

fn text(value: &Value) -> &str {
    match value {
        Value::Str(text) => text,
        _ => "",
    }
}

/// Python's order of a recorded name, in which `\udcXX` stands for a byte that is not UTF-8.
pub(crate) fn order(name: &str) -> Vec<u32> {
    let mut units = Vec::new();
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        let byte = rest.strip_prefix("\\udc").and_then(|rest| rest.get(..2));
        let byte = byte.and_then(|digits| u32::from_str_radix(digits, 16).ok());
        let (unit, length) = match byte.filter(|byte| *byte >= 0x80) {
            Some(byte) => (0xdc00 + byte, 6),
            None => (first.into(), first.len_utf8()),
        };
        units.push(unit);
        rest = &rest[length..];
    }
    units
}

/// Refuses two digests of which one was not of a folder, holds a link, a special file or alternates, or
/// that differ. A link that was there before the run is refused too. So are two digests that were not
/// taken with the same setting, so that no caller weakens the comparison by taking one of them again.
pub fn check_guard(before: &Value, after: &Value) -> Result<()> {
    if has_metadata(before) != has_metadata(after) {
        let message = "the two guard digests were taken with different workflow_metadata settings";
        return Err(refused(message.to_owned(), ".git"));
    }
    let both = [("before", before), ("after", after)];
    for (label, digest) in both {
        let kind = digest.get("git").map_or("missing", text);
        if kind != "dir" {
            let message =
                format!("the worktree's .git is {kind} ({label} the run), not a directory");
            return Err(refused(message, ".git"));
        }
    }
    for (label, digest) in both {
        for (root, kind) in table(digest, "roots") {
            if kind != "dir" {
                let message = format!(".git/{root} is {kind} ({label} the run), not a directory");
                return Err(refused(message, root));
            }
        }
    }
    let (mut roots, roots_after) = (table(before, "roots"), table(after, "roots"));
    roots.sort_unstable();
    for root in roots {
        // The Workflow's own folder may go as a whole.
        if root.0 != METADATA_ROOT && !roots_after.contains(&root) {
            let message = format!(".git/{} changed during the run", root.0);
            return Err(refused(message, root.0));
        }
    }
    for (label, digest) in both {
        if let Some(Value::List(special)) = digest.get("special") {
            if let Some(entry) = special.first().map(text) {
                let message =
                    format!(".git/{entry} is a symlink or a special file ({label} the run)");
                return Err(refused(message, entry));
            }
        }
        if digest.get("alternates").is_some_and(Value::truthy) {
            let file = ALTERNATES[0];
            let message = format!(".git/{file} (or http-alternates) exists ({label} the run)");
            return Err(refused(message, file));
        }
    }
    let (entries, entries_after) = (table(before, "entries"), table(after, "entries"));
    let was: HashMap<&str, &str> = entries.iter().copied().collect();
    let is: HashMap<&str, &str> = entries_after.iter().copied().collect();
    let names = entries.iter().chain(&entries_after).map(|(name, _)| *name);
    let differing = names.filter(|name| was.get(name) != is.get(name));
    let Some(entry) = differing.min_by_key(|name| order(name)) else {
        return Ok(());
    };
    let what = match (was.contains_key(entry), is.contains_key(entry)) {
        (false, _) => "added",
        (_, false) => "removed",
        _ => "changed",
    };
    let message = format!(".git/{entry} was {what} during the run");
    Err(refused(message, entry))
}
