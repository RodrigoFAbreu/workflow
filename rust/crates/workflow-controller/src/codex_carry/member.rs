//! Reading the files of the set, with the checks that each must pass.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    is_not_found, oserror, oserror_text, py_join, py_parent, py_realpath, str_units, O_NOFOLLOW,
};
use workflow_platform::process::Interrupts;

use super::{refused, refused_with, string, CarrySet, CarryStop, Cause, Result, Steps, IN_DIRS};
use crate::codex_review_role::{
    has_private_key, is_credential_name, MAX_INPUT_BYTES, MAX_INPUT_FILE_BYTES, MAX_INPUT_PATHS,
};
use crate::codex_sandbox::contains;
use crate::gitrepo::{self, Runner};
use crate::runtime::{path_repr, raw_text, scandir};
use crate::value::Value;

/// So that a FIFO without a writer is opened, and then refused, instead of waited for.
const O_NONBLOCK: i32 = 0o4000;

/// The refusal of one path. `detail` names the check.
pub(super) fn member_refused(
    detail: &str,
    rel: &OsStr,
    message: impl std::fmt::Display,
    more: Option<(&str, Value)>,
) -> CarryStop {
    let path = Path::new(rel);
    let message = format!("the carried path {} is refused: {message}", path_repr(path));
    let mut evidence = vec![("detail", string(detail)), ("path", string(raw_text(path)))];
    evidence.extend(more);
    refused(Cause::MemberRefused, message, evidence)
}

fn size(bytes: usize) -> Value {
    Value::Int(bytes.to_string())
}

/// Whether the name has the text that shows a byte which is not UTF-8, `\udc80` to `\udcff`. The digests
/// are recorded under the shown name, so such a file could be taken for the one with that byte (D-006).
pub(super) fn reads_as_a_byte(rel: &OsStr) -> bool {
    let shows = |text: &[u8]| {
        text.starts_with(b"\\udc")
            && matches!(text[4], b'8'..=b'9' | b'a'..=b'f')
            && matches!(text[5], b'0'..=b'9' | b'a'..=b'f')
    };
    rel.as_bytes().windows(6).any(shows)
}

fn check_name(rel: &OsStr) -> Result<()> {
    let refused = |detail, message| Err(member_refused(detail, rel, message, None));
    let name = rel.as_bytes();
    let has = |wanted: &[u8]| name.split(|byte| *byte == b'/').any(|part| part == wanted);
    if has(b"") || has(b"..") {
        return refused("escape", "an absolute path or one with a '..' component");
    }
    if has(b".git") || has(b".gitmodules") {
        return refused("git", "a Git metadata path");
    }
    if is_credential_name(name) {
        return refused("name", "named like a credential");
    }
    if reads_as_a_byte(rel) {
        return refused("name", "named like the text of a byte that is not UTF-8");
    }
    Ok(())
}

/// Refuses a path whose folder, with every link resolved, is not in `root`, or is in the runtime root. The
/// last component is not looked at: it is opened without following a link.
fn check_contained(root: &Path, rel: &OsStr, runtime_root: Option<&Path>) -> Result<()> {
    let real_root = py_realpath(root)?;
    let parent = py_parent(&py_join(root, Path::new(rel)));
    refuse_nul_path(&parent, Some("lstat"))?;
    let parent = py_realpath(&parent)?;
    let refused = |message| Err(member_refused("escape", rel, message, None));
    if !contains(&real_root, &parent) {
        return refused("its parent directory resolves outside the repository");
    }
    if let Some(runtime_root) = runtime_root {
        if contains(&py_realpath(runtime_root)?, &parent) {
            return refused("it resolves into the Controller's runtime root");
        }
    }
    Ok(())
}

/// The content and the mode of a file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    pub data: Vec<u8>,
    pub mode: u32,
}

/// Reads the regular file `<root>/<rel>` without following a link; `None` when there is none. Refused are
/// a folder outside `root`, a link, a special file, a file over the size limit and one with a private
/// key. The caller has checked the name, or it is one that needs no check.
pub fn read_member(root: &Path, rel: impl AsRef<OsStr>) -> Result<Option<Member>> {
    read_in(root, rel.as_ref(), None)
}

fn read_in(root: &Path, rel: &OsStr, runtime_root: Option<&Path>) -> Result<Option<Member>> {
    check_contained(root, rel, runtime_root)?;
    let path = py_join(root, Path::new(rel));
    refuse_nul_path(&path, Some("open"))?;
    let refused = |detail, message: String| member_refused(detail, rel, message, None);
    let mut options = std::fs::OpenOptions::new();
    options.read(true).custom_flags(O_NOFOLLOW | O_NONBLOCK);
    let file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if is_not_found(&error) => return Ok(None),
        Err(error) => {
            let error = oserror_text(&error, Some(&path), None);
            let message = format!("it cannot be opened without following a link ({error})");
            return Err(refused("kind", message));
        }
    };
    let failed = |error| oserror(&error, None, None);
    let info = file.metadata().map_err(failed)?;
    if !info.is_file() {
        return Err(refused("kind", "not a regular file".to_owned()));
    }
    if info.len() > MAX_INPUT_FILE_BYTES as u64 {
        let message = format!("{} bytes, over {MAX_INPUT_FILE_BYTES}", info.len());
        let more = Some(("size", Value::Int(info.len().to_string())));
        return Err(member_refused("bound", rel, message, more));
    }
    let mut data = Vec::new();
    let mut limited = file.take(MAX_INPUT_FILE_BYTES as u64 + 1);
    limited.read_to_end(&mut data).map_err(failed)?;
    if data.len() > MAX_INPUT_FILE_BYTES {
        return Err(refused("bound", "over the per-file bound".to_owned()));
    }
    if has_private_key(&data) {
        let message = "it holds a private-key armour line".to_owned();
        return Err(refused("armour", message));
    }
    let mode = info.mode() & 0o7777;
    Ok(Some(Member { data, mode }))
}

/// The digest of a member, `None` when it is absent.
pub(super) fn digest(root: &Path, rel: impl AsRef<OsStr>) -> Result<Value> {
    let member = read_member(root, rel)?;
    Ok(member.map_or(Value::None, |member| string(sha256_hex(&member.data))))
}

/// Collects the regular files at or below `rel`, a folder's entries in Python's order.
fn walk(
    root: &Path,
    rel: &OsStr,
    found: &mut Vec<OsString>,
    runtime_root: Option<&Path>,
) -> Result<()> {
    check_name(rel)?;
    check_contained(root, rel, runtime_root)?;
    let path = py_join(root, Path::new(rel));
    refuse_nul_path(&path, Some("lstat"))?;
    let kind = match std::fs::symlink_metadata(&path) {
        Ok(info) => info.file_type(),
        Err(error) if is_not_found(&error) => return Ok(()),
        Err(error) => {
            let message = format!(
                "it cannot be read ({})",
                oserror_text(&error, Some(&path), None)
            );
            return Err(member_refused("kind", rel, message, None));
        }
    };
    if kind.is_file() {
        found.push(rel.to_owned());
    } else if kind.is_dir() {
        for (name, _) in entries(&path)? {
            let mut below = rel.to_owned();
            below.push("/");
            below.push(name);
            walk(root, &below, found, runtime_root)?;
        }
    } else {
        let message = "neither a regular file nor a directory";
        return Err(member_refused("kind", rel, message, None));
    }
    Ok(())
}

/// The entries of a folder, sorted by name.
pub(super) fn entries(folder: &Path) -> Result<Vec<(OsString, std::fs::FileType)>, WorkflowError> {
    let mut entries = scandir(folder)?;
    entries.sort_by_cached_key(|(name, _)| str_units(name.as_bytes()));
    Ok(entries)
}

/// The submodules among the paths, as the index of the repository has them.
fn gitlinks(
    root: &Path,
    paths: &[String],
    runner: Option<&Runner>,
    steps: Steps,
) -> Result<Vec<String>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let literals: Vec<String> = paths
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect();
    let mut args = vec!["ls-files", "--stage", "-z", "--"];
    args.extend(literals.iter().map(String::as_str));
    let out = steps.run(|| gitrepo::git(root, &args, runner, gitrepo::Mode::Quiet))?;
    let links = out.split('\0').filter(|item| item.starts_with("160000 "));
    let path = |item: &str| {
        item.split_once('\t')
            .map_or("", |(_, path)| path)
            .to_owned()
    };
    Ok(links.map(path).collect())
}

/// A file that goes into the clone, with its path in the repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Carried {
    pub rel: OsString,
    pub member: Member,
    pub digest: String,
}

/// Every file that goes into the clone.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CarriedIn {
    pub files: Vec<Carried>,
}

impl CarriedIn {
    pub(super) fn get(&self, rel: &str) -> Option<&Carried> {
        self.files.iter().find(|file| file.rel == *rel)
    }

    /// Each path with its digest, as the block records them.
    pub fn digests(&self) -> Value {
        let mut digests = Value::Dict(Vec::with_capacity(self.files.len()));
        for file in &self.files {
            let path = raw_text(Path::new(&file.rel));
            super::block::put(&mut digests, &path, string(file.digest.as_str()));
        }
        digests
    }
}

/// Reads every file that goes in: the named ones and those in the folders of the item root. Nothing is
/// written.
pub fn collect_in(
    root: &Path,
    set: &CarrySet,
    runner: Option<&Runner>,
    runtime_root: Option<&Path>,
    interrupts: &Interrupts,
) -> Result<CarriedIn> {
    for rel in &set.named {
        check_name(rel.as_ref())?;
    }
    let links = gitlinks(root, &set.named, runner, Steps(interrupts)).map_err(|stop| {
        stop.or_refused(|error| {
            let message = format!("the managed index could not be read: {}", error.message);
            let mut evidence = vec![("detail".to_owned(), string("gitlink"))];
            evidence.extend(error.evidence);
            refused_with(Cause::MemberRefused, message, evidence)
        })
    })?;
    if let Some(link) = links.first() {
        let message = "a gitlink (a submodule)";
        return Err(member_refused("gitlink", link.as_ref(), message, None));
    }
    let mut paths = Vec::new();
    for rel in &set.named {
        walk(root, rel.as_ref(), &mut paths, runtime_root)?;
    }
    for folder in IN_DIRS {
        let folder = format!("{}/{folder}", set.item_root);
        walk(root, folder.as_ref(), &mut paths, runtime_root)?;
    }
    if paths.len() > MAX_INPUT_PATHS {
        let message = format!("{} paths, over {MAX_INPUT_PATHS}", paths.len());
        let more = Some(("count", size(paths.len())));
        let item_root = set.item_root.as_ref();
        return Err(member_refused("bound", item_root, message, more));
    }
    let mut files: Vec<Carried> = Vec::with_capacity(paths.len());
    let mut total = 0;
    for rel in paths {
        check_name(&rel)?;
        let Some(member) = read_in(root, &rel, runtime_root)? else {
            let message = "it vanished while it was read";
            return Err(member_refused("kind", &rel, message, None));
        };
        total += member.data.len();
        if total > MAX_INPUT_BYTES {
            let message = format!("the carried files total over {MAX_INPUT_BYTES} bytes");
            let more = Some(("total", size(total)));
            return Err(member_refused("bound", &rel, message, more));
        }
        let digest = sha256_hex(&member.data);
        let file = Carried {
            rel,
            member,
            digest,
        };
        // A named file can lie in one of the folders.
        match files.iter_mut().find(|earlier| earlier.rel == file.rel) {
            Some(earlier) => *earlier = file,
            None => files.push(file),
        }
    }
    Ok(CarriedIn { files })
}

/// The digest of each member of the set in the managed repository, `None` for an absent one.
pub fn managed_digests(root: &Path, set: &CarrySet) -> Result<Vec<(String, Value)>> {
    let mut found: Vec<(String, Value)> = Vec::new();
    for rel in set.members() {
        let digest = digest(root, rel)?;
        if !found.iter().any(|(earlier, _)| earlier == rel) {
            found.push((rel.to_owned(), digest));
        }
    }
    Ok(found)
}
