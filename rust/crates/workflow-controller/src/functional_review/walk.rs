//! Walks a clone that the tester may have changed, without trusting it: no link is followed, nothing
//! but regular files is opened, and no Git runs on the clone's own configuration.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{oserror, py_join, py_normalize, str_units};
use workflow_core::pyfmt::{py_repr_code_points, py_repr_str};
use workflow_platform::process::Interrupts;

use super::candidate::{Candidate, ManifestEntry};
use super::git::git_status;
use super::programs::error_output;
use super::results::sha256_file;
use super::{unavailable, Result, UNAVAILABLE_ENFORCEMENT};
use crate::runtime::raw_text;

/// How many differences a walk reports.
pub const MAX_DIFFERENCES: usize = 50;
/// The files that steer Git. One that is not tracked is a difference wherever it is.
const STEERING_NAMES: [&[u8]; 2] = [b".gitignore", b".gitattributes"];

/// What the walk sees at a path. Folders are walked and not listed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Seen {
    File {
        executable: bool,
        size: u64,
        digest: String,
    },
    Link(OsString),
    /// A socket, a FIFO, a device, or a file that cannot be read.
    Special,
    /// A folder that cannot be listed, with the reason.
    Unreadable(String),
    NotADirectory,
}

impl Seen {
    fn is_file(&self) -> bool {
        matches!(self, Seen::File { .. })
    }

    /// How the refs name what they hold: the digest of a file, else `repr` of Python's tuple.
    fn described(&self) -> String {
        match self {
            Seen::File { digest, .. } => digest.clone(),
            Seen::Link(target) => {
                let target = py_repr_code_points(&str_units(target.as_bytes()));
                format!("('link', {target})")
            }
            Seen::Special => "('special',)".to_owned(),
            Seen::Unreadable(problem) => format!("('unreadable', {})", py_repr_str(problem)),
            Seen::NotADirectory => "('not-a-directory',)".to_owned(),
        }
    }
}

pub type Tree = BTreeMap<OsString, Seen>;
/// The refs of a clone, each with the digest of its file.
pub type Refs = BTreeMap<OsString, String>;
/// The writable locations, each with the external folder that its link names.
pub type Links = BTreeMap<String, PathBuf>;

/// `sorted(names)`: by code point, with a byte that is not UTF-8 as its lone surrogate.
fn sorted<'a>(names: impl IntoIterator<Item = &'a OsString>) -> Vec<&'a OsString> {
    let mut names: Vec<&OsString> = names.into_iter().collect();
    names.sort_by_cached_key(|name| str_units(name.as_bytes()));
    names
}

/// Every entry below `root`. `skip_top` names an entry of the root that is left out.
fn scan(root: &Path, skip_top: Option<&str>) -> Result<Tree, WorkflowError> {
    let mut found = Tree::new();
    let mut folders = vec![(py_normalize(root), OsString::new())];
    while let Some((folder, rel)) = folders.pop() {
        let listing = fs::read_dir(&folder).and_then(Iterator::collect::<std::io::Result<Vec<_>>>);
        let listing = match listing {
            Ok(listing) => listing,
            Err(error) if error.raw_os_error().is_none() => {
                return Err(WorkflowError::builtin("ValueError", "embedded null byte"));
            }
            Err(error) => {
                let problem = oserror(&error, Some(&folder), None).message().to_owned();
                let name = if rel.is_empty() { ".".into() } else { rel };
                found.insert(name, Seen::Unreadable(problem));
                continue;
            }
        };
        // In the order of the names: the first one that cannot be read ends the scan.
        let mut listing: Vec<OsString> = listing.iter().map(|entry| entry.file_name()).collect();
        listing.sort_by_cached_key(|name| str_units(name.as_bytes()));
        for name in listing {
            if rel.is_empty() && skip_top.is_some_and(|skipped| name == skipped) {
                continue;
            }
            let path = folder.join(&name);
            let mut child = rel.clone();
            if !child.is_empty() {
                child.push("/");
            }
            child.push(&name);
            let status = || fs::symlink_metadata(&path).map_err(|e| oserror(&e, Some(&path), None));
            let info = status()?;
            if info.is_dir() {
                folders.push((path, child));
                continue;
            }
            let seen = if info.is_symlink() {
                let target = fs::read_link(&path).map_err(|e| oserror(&e, Some(&path), None))?;
                Seen::Link(target.into_os_string())
            } else if !info.is_file() {
                Seen::Special
            } else if let Ok(digest) = sha256_file(&path) {
                Seen::File {
                    executable: info.permissions().mode() & 0o111 != 0,
                    size: status()?.len(),
                    digest,
                }
            } else {
                Seen::Special
            };
            found.insert(child, seen);
        }
    }
    Ok(found)
}

/// What the walk must see at a tracked path.
fn expected(entry: &ManifestEntry) -> Seen {
    match &entry.target {
        Some(target) => Seen::Link(target.clone()),
        None => Seen::File {
            executable: entry.mode == "100755",
            size: entry.size,
            digest: entry.digest.clone(),
        },
    }
}

/// Which of `paths` the `.gitignore` files of the clone ignore. Git runs on `git_dir`, a bare
/// repository of the Controller's, with a private index: the clone's own configuration, index and
/// exclude file have no say.
fn ignored(
    clone: &Path,
    git_dir: &Path,
    paths: &[&OsString],
    interrupts: &Interrupts,
) -> Result<BTreeSet<OsString>> {
    if paths.is_empty() {
        return Ok(BTreeSet::new());
    }
    let option = |name: &str, path: &Path| {
        let mut option = OsString::from(name);
        option.push(py_normalize(path));
        option
    };
    let (git_dir_option, work_tree) =
        (option("--git-dir=", git_dir), option("--work-tree=", clone));
    let args = [
        &git_dir_option,
        &work_tree,
        OsStr::new("-c"),
        OsStr::new("core.excludesFile=/dev/null"),
        OsStr::new("check-ignore"),
        OsStr::new("--no-index"),
        OsStr::new("-z"),
        OsStr::new("--stdin"),
    ];
    let mut names = Vec::new();
    for path in paths {
        names.extend_from_slice(path.as_bytes());
        names.push(0);
    }
    let index = py_join(git_dir, Path::new("private-index")).into_os_string();
    let index = ("GIT_INDEX_FILE", index);
    let done = git_status(git_dir, &args, index, names, interrupts)?;
    if !matches!(done.returncode, 0 | 1) {
        let message = format!(
            "git check-ignore failed on the Controller's own git dir: {}",
            error_output(&done)
        );
        return Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
    }
    let names = done.stdout.split(|byte| *byte == 0);
    let names = names.filter(|name| !name.is_empty());
    Ok(names
        .map(|name| OsString::from_vec(name.to_vec()))
        .collect())
}

/// How the work tree of the clone differs from the candidate, without its `.git`: a tracked path that
/// is missing or not the same, a special file, an untracked file that steers Git, any symlink that is
/// not one of `links`, and any other untracked file that the candidate does not ignore.
pub fn walk_differences(
    clone: &Path,
    candidate: &Candidate,
    git_dir: &Path,
    links: &Links,
    interrupts: &Interrupts,
) -> Result<Vec<String>> {
    let mut seen = scan(clone, Some(".git"))?;
    let mut differences = Vec::new();
    for (name, target) in links {
        seen.remove(OsStr::new(name));
        let found = fs::read_link(py_join(clone, Path::new(name)));
        if !found.is_ok_and(|found| found.as_os_str() == py_normalize(target).as_os_str()) {
            differences.push(format!("link changed: {name}"));
        }
    }
    let shown = |name: &OsStr| raw_text(Path::new(name));
    for path in sorted(candidate.manifest.keys()) {
        match seen.remove(path) {
            None => differences.push(format!("missing: {}", shown(path))),
            Some(found) if found != expected(&candidate.manifest[path]) => {
                differences.push(format!("differs: {}", shown(path)));
            }
            Some(_) => {}
        }
    }
    let mut extras = Vec::new();
    let mut links_found = Vec::new();
    for path in sorted(seen.keys()) {
        let name = path.as_bytes().rsplit(|byte| *byte == b'/').next();
        let name = name.unwrap_or_default();
        match &seen[path] {
            Seen::Special => differences.push(format!("special file: {}", shown(path))),
            Seen::Unreadable(_) => differences.push(format!("unreadable: {}", shown(path))),
            _ if STEERING_NAMES.contains(&name) => {
                let name = String::from_utf8_lossy(name);
                differences.push(format!("unlisted {name}: {}", shown(path)));
            }
            Seen::Link(_) => links_found.push(path),
            _ => extras.push(path),
        }
    }
    let ignored = ignored(clone, git_dir, &extras, interrupts)?;
    extras.retain(|path| !ignored.contains(*path));
    let extra = sorted(links_found.into_iter().chain(extras));
    differences.extend(
        extra
            .iter()
            .map(|path| format!("extra file: {}", shown(path))),
    );
    differences.truncate(MAX_DIFFERENCES);
    Ok(differences)
}

/// Everything in the clone's Git folder.
pub fn git_dir_state(git_dir: &Path) -> Result<Tree, WorkflowError> {
    let only = |seen: Seen| Ok(Tree::from([(".".into(), seen)]));
    let git_dir = py_normalize(git_dir);
    match fs::symlink_metadata(&git_dir) {
        Ok(info) if info.is_dir() => scan(&git_dir, None),
        Ok(_) => only(Seen::NotADirectory),
        Err(error) if error.raw_os_error().is_none() => {
            let message = "lstat: embedded null character in path";
            Err(WorkflowError::builtin("ValueError", message))
        }
        Err(error) => {
            let problem = oserror(&error, Some(&git_dir), None);
            only(Seen::Unreadable(problem.message().to_owned()))
        }
    }
}

/// The clone's `HEAD`, `packed-refs` and every file under `refs/`, read as plain files.
pub fn refs_of(git_dir: &Path) -> Result<Refs, WorkflowError> {
    let mut found = Refs::new();
    for name in ["HEAD", "packed-refs"] {
        if let Ok(digest) = sha256_file(&py_join(git_dir, Path::new(name))) {
            found.insert(name.into(), digest);
        }
    }
    for (path, seen) in scan(&py_join(git_dir, Path::new("refs")), None)? {
        let mut name = OsString::from("refs/");
        name.push(path);
        found.insert(name, seen.described());
    }
    Ok(found)
}

/// The path of a loose object. As in Python, a line feed after it still counts.
fn is_loose_object(path: &[u8]) -> bool {
    let path = path.strip_suffix(b"\n").unwrap_or(path);
    let hex = |digits: &[u8]| {
        digits
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    path.strip_prefix(b"objects/").is_some_and(|rest| {
        rest.len() > 2
            && hex(&rest[..2])
            && rest[2] == b'/'
            && (38..=62).contains(&rest[3..].len())
            && hex(&rest[3..])
    })
}

/// Whether a tester that only runs Git commands that read can have made this change.
fn is_allowed(path: &[u8], before: Option<&Seen>, after: Option<&Seen>) -> bool {
    if path == b"index" || path == b"FETCH_HEAD" || path.starts_with(b"logs/") {
        return after.is_none_or(Seen::is_file);
    }
    before.is_none() && after.is_some_and(Seen::is_file) && is_loose_object(path)
}

/// The paths of the Git folder that changed and may not, each with how.
fn git_dir_changes<'a>(before: &'a Tree, after: &'a Tree) -> Vec<(&'a OsString, &'static str)> {
    let names: BTreeSet<&OsString> = before.keys().chain(after.keys()).collect();
    let mut changes = Vec::new();
    for path in sorted(names) {
        let (old, new) = (before.get(path), after.get(path));
        if old != new && !is_allowed(path.as_bytes(), old, new) {
            let how = match (old, new) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "changed",
            };
            changes.push((path, how));
        }
    }
    changes.truncate(MAX_DIFFERENCES);
    changes
}

fn git_dir_change((path, how): (&OsString, &str)) -> String {
    format!(".git/{}: {how}", raw_text(Path::new(path)))
}

/// The changes in the clone's Git folder but those of the index, `FETCH_HEAD`, the logs and new loose
/// objects: any other shows that the tester tried to steer Git.
pub fn git_dir_differences(before: &Tree, after: &Tree) -> Vec<String> {
    let changes = git_dir_changes(before, after).into_iter();
    changes.map(git_dir_change).collect()
}

/// Whether the clone still is the candidate after a run; empty when it is. `refs` and `git_state` are
/// what [`refs_of`] and [`git_dir_state`] gave before it.
pub fn bound_differences(
    clone: &Path,
    candidate: &Candidate,
    check_dir: &Path,
    links: &Links,
    (refs, git_state): (&Refs, &Tree),
    interrupts: &Interrupts,
) -> Result<Vec<String>> {
    let git_dir = py_join(clone, Path::new(".git"));
    let refs_now = refs_of(&git_dir)?;
    let names: BTreeSet<&OsString> = refs.keys().chain(refs_now.keys()).collect();
    let moved: Vec<&OsString> = sorted(names)
        .into_iter()
        .filter(|name| refs.get(*name) != refs_now.get(*name))
        .collect();
    let changed = |name: &&OsString| format!("clone ref {} changed", raw_text(Path::new(name)));
    let mut problems: Vec<String> = moved.iter().map(changed).collect();
    // Python takes a ref's name up to its first space, and a path up to a colon after that name.
    let told: Vec<&[u8]> = moved
        .iter()
        .map(|name| name.as_bytes().split(|b| *b == b' ').next())
        .map(Option::unwrap_or_default)
        .collect();
    let now = git_dir_state(&git_dir)?;
    for change in git_dir_changes(git_state, &now) {
        let line = [change.0.as_bytes(), b": "].concat();
        let is_told = |name: &&[u8]| {
            line.strip_prefix(*name)
                .is_some_and(|rest| rest.starts_with(b":"))
        };
        if !told.iter().any(is_told) {
            problems.push(git_dir_change(change));
        }
    }
    problems.extend(walk_differences(
        clone, candidate, check_dir, links, interrupts,
    )?);
    problems.truncate(MAX_DIFFERENCES);
    Ok(problems)
}
