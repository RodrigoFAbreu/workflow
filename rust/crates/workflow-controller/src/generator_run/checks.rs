//! The checks around a run of the generator. They read, and start nothing but Git.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    oserror_text, path_text, py_join, py_realpath, scandir_names, str_units, O_NOFOLLOW,
};
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_code_points, py_repr_str};
use workflow_platform::process::Interrupts;

use super::{
    git_step, text, Cause, GeneratorError, GeneratorRefused, Landed, Result, Stage, GENERATOR,
};
use crate::errors::ControllerError;
use crate::gitrepo;
use crate::protocol::INSTALLATION_RECORD;
use crate::runtime::{raw_text, Raised};
use crate::value::{loads, Value};

/// `O_NONBLOCK` of Linux: opening a FIFO must not wait for a writer.
const O_NONBLOCK: i32 = 0o4000;

const SCRIPTS: &str = "scripts/";
const MANAGER: &str = ".workflow-manager/";
/// Proposals that the generator does not copy.
const PROPOSALS: &[u8] = b".ai-review/source/";

/// The first 20 in order, for the message and the evidence.
fn head(mut items: Vec<OsString>) -> (String, Value) {
    items.sort_by_cached_key(|item| str_units(item.as_bytes()));
    items.truncate(20);
    let shown: Vec<String> = items.iter().map(|item| raw_text(Path::new(item))).collect();
    (
        shown.join(", "),
        Value::List(shown.into_iter().map(text).collect()),
    )
}

/// Whether a path is one of the two folders that a landing may not change, or below one.
fn is_on_surface(path: &str) -> bool {
    [SCRIPTS, MANAGER]
        .iter()
        .any(|folder| path.starts_with(folder) || path == folder.trim_end_matches('/'))
}

/// Refuses commits that change `scripts/` or `.workflow-manager/`: the installation record is a committed
/// file, so the record alone would trust what a worker landed with it.
pub fn check_landing(root: &Path, landed: Landed, interrupts: &Interrupts) -> Result<()> {
    let base = landed.base;
    let Some(tip) = landed.head else {
        let detail = "the head after the landing cannot be read".to_owned();
        let range = vec![("base", text(base)), ("head", Value::None)];
        return Err(GeneratorRefused::new(Cause::LandingTouched, detail, range).into());
    };
    if tip == base {
        return Ok(());
    }
    let range = || vec![("base", text(base)), ("head", text(tip))];
    let refused = |detail: String| GeneratorRefused::new(Cause::LandingTouched, detail, range());
    let unreadable = |error: ControllerError| {
        refused(format!(
            "the landing's range cannot be read ({})",
            error.message
        ))
    };
    let is_descendant = || gitrepo::strict_descendant(root, base, tip, None);
    if !git_step(interrupts, is_descendant, unreadable)? {
        let detail = format!("the landed head {tip} is not a descendant of the carry base {base}");
        return Err(refused(detail).into());
    }
    let changes = || gitrepo::diff_name_status(root, base, Some(tip), None);
    let changes = git_step(interrupts, changes, unreadable)?;
    let touched = changes.iter().filter(|(_, path)| is_on_surface(path));
    let touched: Vec<OsString> = touched
        .map(|(status, path)| format!("{status} {path}").into())
        .collect();
    if touched.is_empty() {
        return Ok(());
    }
    let (names, paths) = head(touched);
    let detail = format!("the landing changed the execution surface: {names}");
    let mut evidence = vec![("paths", paths)];
    evidence.extend(range());
    Err(GeneratorRefused::new(Cause::LandingTouched, detail, evidence).into())
}

/// Why a file was not read.
enum Unread {
    /// `FileNotFoundError`
    Missing,
    /// Any other `OSError`, with its text.
    Other(String),
}

/// The bytes of the regular file `rel` below `root`. No link is followed, also none on the way.
fn read_regular(root: &Path, rel: &str) -> std::result::Result<Vec<u8>, Unread> {
    let unread = |error: io::Error, path: Option<&Path>| match error.kind() {
        io::ErrorKind::NotFound => Unread::Missing,
        _ => Unread::Other(oserror_text(&error, path, None)),
    };
    let mut path = root.to_owned();
    let (folders, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    for folder in folders.split('/') {
        path = py_join(&path, Path::new(folder));
        let info = fs::symlink_metadata(&path).map_err(|error| unread(error, Some(&path)))?;
        if info.is_symlink() {
            return Err(Unread::Other(format!("{} is a link", path_text(&path))));
        }
        if !info.is_dir() {
            return Err(Unread::Other(format!(
                "{} is not a directory",
                path_text(&path)
            )));
        }
    }
    path = py_join(&path, Path::new(name));
    let flags = O_NOFOLLOW | O_NONBLOCK;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(&path);
    let mut file = file.map_err(|error| unread(error, Some(&path)))?;
    if !file
        .metadata()
        .map_err(|error| unread(error, None))?
        .is_file()
    {
        return Err(Unread::Other(format!("{rel} is not a regular file")));
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|error| unread(error, None))?;
    Ok(data)
}

/// The digests of the files of `scripts/` that the installation record has.
pub(super) fn managed_scripts(root: &Path) -> Result<BTreeMap<String, String>> {
    let refused = |cause, detail: String| Err(GeneratorRefused::new(cause, detail, vec![]).into());
    let unreadable = |problem: String| {
        refused(
            Cause::Unreadable,
            format!("the installation record cannot be read ({problem})"),
        )
    };
    let raw = match read_regular(root, INSTALLATION_RECORD) {
        Ok(raw) => raw,
        Err(Unread::Missing) => {
            let detail = format!(
                "{INSTALLATION_RECORD} is absent, so no file of scripts/ is the installed release's"
            );
            return refused(Cause::GeneratorNotManaged, detail);
        }
        Err(Unread::Other(problem)) => return unreadable(problem),
    };
    let record = match decode_utf8_strict(&raw).map(|raw: String| loads(&raw)) {
        Ok(Ok(record)) => record,
        Ok(Err(error)) => return unreadable(error.message().to_owned()),
        Err(error) => return unreadable(error.to_string()),
    };
    let Some(Value::Dict(managed)) = record.get("managed") else {
        let detail = "the installation record has no managed map".to_owned();
        return refused(Cause::GeneratorNotManaged, detail);
    };
    let mut found = BTreeMap::new();
    for (key, entry) in managed {
        let Some(name) = key.strip_prefix(SCRIPTS) else {
            continue;
        };
        if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
            let key = py_repr_str(key);
            let detail = format!(
                "the installation record names {key}, which is not one file directly under scripts/"
            );
            return refused(Cause::Unreadable, detail);
        }
        match entry.get("sha256") {
            Some(Value::Str(digest)) if digest.chars().count() == 64 => {
                found.insert(key.clone(), digest.clone());
            }
            _ => {
                let detail = format!("the installation record has no sha256 for {key}");
                return refused(Cause::Unreadable, detail);
            }
        }
    }
    if !found.contains_key(GENERATOR) {
        let detail = format!("{GENERATOR} is not a file the installation record manages");
        return refused(Cause::GeneratorNotManaged, detail);
    }
    Ok(found)
}

/// Refuses a `scripts/` that is not what the installation record says: every managed file is a regular file
/// with the recorded digest, and there is nothing else but `__pycache__` and names that start with a dot.
pub fn check_tree(root: &Path) -> Result<()> {
    let managed = managed_scripts(root)?;
    let mut bad = Vec::new();
    for (key, digest) in &managed {
        let problem = match read_regular(root, key) {
            Ok(data) if sha256_hex(&data) == *digest => continue,
            Ok(_) => "digest differs".to_owned(),
            Err(Unread::Missing) => "missing".to_owned(),
            Err(Unread::Other(problem)) => problem,
        };
        bad.push(format!("{key} ({problem})").into());
    }
    if !bad.is_empty() {
        let (names, paths) = head(bad);
        let detail = format!("not the installed release's bytes: {names}");
        return Err(
            GeneratorRefused::new(Cause::ScriptModified, detail, vec![("paths", paths)]).into(),
        );
    }
    let unlisted = |problem: &str| {
        let detail = format!("scripts/ cannot be listed ({problem})");
        GeneratorRefused::new(Cause::Unreadable, detail, vec![])
    };
    let folder = py_join(root, Path::new("scripts"));
    let info = fs::symlink_metadata(&folder);
    let info = info.map_err(|error| unlisted(&oserror_text(&error, Some(&folder), None)))?;
    if info.is_symlink() {
        // The files were read through a real folder, so it was replaced since.
        return Err(unlisted("scripts is a link").into());
    }
    let names = scandir_names(&folder).map_err(|error| unlisted(error.message()))?;
    let is_managed = |name: &OsStr| {
        let key = name.to_str().map(|name| format!("{SCRIPTS}{name}"));
        key.is_some_and(|key| managed.contains_key(&key))
    };
    let is_foreign = |name: &OsString| {
        name != "__pycache__" && !name.as_bytes().starts_with(b".") && !is_managed(name)
    };
    let foreign: Vec<OsString> = names.into_iter().filter(is_foreign).collect();
    if foreign.is_empty() {
        return Ok(());
    }
    let (names, paths) = head(foreign);
    let detail = format!("scripts/ holds entries the installed release does not: {names}");
    Err(GeneratorRefused::new(Cause::ForeignEntry, detail, vec![("paths", paths)]).into())
}

/// Why the generator must not copy `rel`. A path that is missing or no regular file is not copied, so it is
/// no problem.
fn unsafe_reason(
    root: &Path,
    real_root: &Path,
    rel: &OsStr,
) -> std::result::Result<Option<&'static str>, WorkflowError> {
    let bytes = rel.as_bytes();
    if bytes.starts_with(b"/") {
        return Ok(Some("absolute"));
    }
    let mut parts = bytes.split(|byte| *byte == b'/');
    if bytes.contains(&0) || parts.clone().any(|part| part == b"..") {
        return Ok(Some("traversal"));
    }
    let mut path = root.to_owned();
    let mut is_file = false;
    let mut is_folder = true;
    for part in parts.by_ref().filter(|part| !matches!(*part, b"" | b".")) {
        if !is_folder {
            return Ok(None);
        }
        path.push(OsStr::from_bytes(part));
        let info = match fs::symlink_metadata(&path) {
            Ok(info) => info,
            Err(error) => {
                let missing = [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory];
                return Ok((!missing.contains(&error.kind())).then_some("unreadable"));
            }
        };
        if info.is_symlink() {
            return Ok(Some("link"));
        }
        (is_file, is_folder) = (info.is_file(), info.is_dir());
    }
    let escapes = is_file && !py_realpath(&path)?.starts_with(real_root);
    Ok(escapes.then_some("escapes"))
}

fn refuse_copy(source: &str, path: &OsStr, reason: &str) -> GeneratorRefused {
    let repr = py_repr_code_points(&str_units(path.as_bytes()));
    let detail =
        format!("{source} names {repr}, which the generator would copy unsafely ({reason})");
    let evidence = vec![
        ("source", text(source)),
        ("path", text(raw_text(Path::new(path)))),
        ("reason", text(reason)),
    ];
    GeneratorRefused::new(Cause::CopySourceUnsafe, detail, evidence)
}

/// The lists of context files that the generator may read. For a plan it makes a missing list from the one
/// of the live bundle, so it can read both.
fn context_lists(stage: Stage, work_item_id: &str) -> Vec<String> {
    let folders: &[&str] = match stage {
        Stage::Plan => &["plan-inputs", "current"],
        Stage::PostFix | Stage::Implementation => &["current"],
    };
    let list = |folder| format!(".ai-review/{work_item_id}/{folder}/CONTEXT_FILES.txt");
    folders.iter().map(list).collect()
}

/// Refuses a path that the generator would copy and that is not a file of the repository itself: the changed
/// and the untracked files, then the lines of the context lists.
pub fn check_copy_sources(
    root: &Path,
    stage: Stage,
    base_commit: &str,
    work_item_id: &str,
    interrupts: &Interrupts,
) -> Result<()> {
    let raised = |error: WorkflowError| GeneratorError::from(Raised::Exception(error));
    let real_root = py_realpath(root).map_err(raised)?;
    let check = |source: &str, path: &OsStr| -> Result<()> {
        if path.as_bytes().starts_with(PROPOSALS) {
            return Ok(());
        }
        let reason = unsafe_reason(root, &real_root, path).map_err(raised)?;
        reason.map_or(Ok(()), |reason| {
            Err(refuse_copy(source, path, reason).into())
        })
    };
    let unreadable = |error: ControllerError| {
        let detail = format!("the changed paths cannot be read ({})", error.message);
        let evidence = vec![("source", text("diff")), ("reason", text("unreadable"))];
        GeneratorRefused::new(Cause::CopySourceUnsafe, detail, evidence)
    };
    let changed = || gitrepo::diff_name_status(root, base_commit, None, None);
    let changed = git_step(interrupts, changed, unreadable)?;
    let untracked = || gitrepo::untracked_files(root, None, true);
    let untracked = git_step(interrupts, untracked, unreadable)?;
    let kept = changed
        .into_iter()
        .filter(|(status, _)| !status.starts_with('D'));
    for path in kept.map(|(_, path)| path).chain(untracked) {
        check("the changed-file list", OsStr::new(&path))?;
    }
    for list in context_lists(stage, work_item_id) {
        let data = match read_regular(root, &list) {
            Ok(data) => data,
            Err(Unread::Missing) => continue,
            // Python decides by the text of the error, which also has the path.
            Err(Unread::Other(problem)) => {
                let reason = if problem.contains("link") {
                    "link"
                } else {
                    "unreadable"
                };
                return Err(refuse_copy(&list, OsStr::new(&list), reason).into());
            }
        };
        let lines = data
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty());
        for line in lines {
            check(&list, OsStr::from_bytes(line))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landing_whose_head_cannot_be_read_is_refused() {
        let root = Path::new("/nowhere");
        let base = "a".repeat(40);
        let check = |head| {
            let landed = Landed { base: &base, head };
            check_landing(root, landed, &Interrupts::never())
        };
        assert!(check(Some(&base)).is_ok());
        let Err(super::super::GeneratorError::Refused(refused)) = check(None) else {
            panic!("no refusal");
        };
        assert_eq!(refused.cause, Cause::LandingTouched);
        assert_eq!(refused.detail, "the head after the landing cannot be read");
    }

    /// The parts of a path are looked at before, so only a change in between can move the file.
    #[test]
    fn a_file_whose_real_place_is_elsewhere_escapes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let reason =
            |real_root: &Path| unsafe_reason(root, real_root, OsStr::new("src/lib.rs")).unwrap();
        assert_eq!(reason(&py_realpath(root).unwrap()), None);
        assert_eq!(reason(Path::new("/elsewhere")), Some("escapes"));
    }
}
