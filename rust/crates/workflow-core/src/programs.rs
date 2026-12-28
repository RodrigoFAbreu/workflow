//! Where a program of the host is looked up: not in the repository that a command works on, and not
//! through a link that leads into it.
//!
//! The `PATH` that a child gets has the folders that remain. Where a program is started by its name,
//! the file counts too ([`path_for`]). The next one on `PATH` is taken; when none is left, the program
//! is missing. A path with a `/` that the caller names stays as it is.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};

use crate::errors::WorkflowError;
use crate::git::SpawnError;
use crate::git_environment;
use crate::pyfmt::os::py_realpath;
use crate::pyfmt::shutil::{self, samefile};

/// The `PATH` that finds nothing. An empty one means the current directory.
const NOWHERE: &str = "/nonexistent";

/// More than any file of Git that names one folder.
const LONGEST: u64 = 64 * 1024;

/// The entries of a `PATH` that are absolute and do not lead into one of the `roots`. A missing
/// `PATH` stays missing; when no entry is left, the result finds no program.
pub fn trusted_path(path: Option<&OsStr>, roots: &[PathBuf]) -> Option<OsString> {
    let path = path?;
    let trusted = |entry: &&[u8]| {
        entry.starts_with(b"/") && !leads_into(Path::new(OsStr::from_bytes(entry)), roots)
    };
    let kept: Vec<&[u8]> = path
        .as_bytes()
        .split(|byte| *byte == b':')
        .filter(trusted)
        .collect();
    Some(if kept.is_empty() {
        NOWHERE.into()
    } else {
        OsString::from_vec(kept.join(&b':'))
    })
}

/// Whether `path`, once links and `..` are resolved, is one of the `roots` or below it. Compared as
/// files, not as names: some file systems ignore case. What cannot be resolved counts as inside.
pub fn leads_into(path: &Path, roots: &[PathBuf]) -> bool {
    if roots.is_empty() {
        return false;
    }
    let Ok(place) = py_realpath(path) else {
        return true;
    };
    roots.iter().any(|root| {
        // A relative root in a deleted working directory: nothing can be compared with it.
        py_realpath(root).map_or(true, |root| {
            let mut folders = place.ancestors();
            folders.any(|folder| folder == root || samefile(folder, &root))
        })
    })
}

/// The checkouts of every repository that holds `place`: each folder at or above it with a `.git`, and
/// the main checkout and the linked worktrees of that one. Git is not asked, because it is looked up by
/// this rule. What cannot be read names no folder. The home folder is not one of them, also when it has
/// a `.git`: a person's own programs lie below it.
pub fn repository_folders(place: &Path) -> Vec<PathBuf> {
    let mut folders = checkouts(place);
    folders.retain(|folder| !is_home_folder(folder));
    folders
}

/// Whether `folder` is the one that `HOME` names, compared as files. A `HOME` that is not an absolute
/// path names none.
pub fn is_home_folder(folder: &Path) -> bool {
    std::env::var_os("HOME").is_some_and(|home| is_same_absolute(folder, Path::new(&home)))
}

fn is_same_absolute(folder: &Path, home: &Path) -> bool {
    home.is_absolute() && (folder == home || samefile(folder, home))
}

fn checkouts(place: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for top in place.ancestors() {
        let dot_git = top.join(".git");
        if dot_git.symlink_metadata().is_err() {
            continue;
        };
        folders.push(top.to_owned());
        // Git follows a link here.
        let own = if dot_git.is_file() {
            named_in(&dot_git, "gitdir: ")
        } else {
            Some(dot_git)
        };
        let Some(own) = own.and_then(|own| own.canonicalize().ok()) else {
            continue;
        };
        let common = named_in(&own.join("commondir"), "").unwrap_or(own);
        let common = common.canonicalize().unwrap_or(common);
        if common.file_name() == Some(OsStr::new(".git")) {
            folders.extend(common.parent().map(Path::to_owned));
        }
        let linked = std::fs::read_dir(common.join("worktrees"));
        for entry in linked.into_iter().flatten().flatten() {
            let checkout = named_in(&entry.path().join("gitdir"), "");
            folders.extend(checkout.and_then(|file| file.parent().map(Path::to_owned)));
        }
    }
    folders
}

/// The path in a small file of Git, after `prefix`. A relative one starts at the file's folder.
fn named_in(file: &Path, prefix: &str) -> Option<PathBuf> {
    // A FIFO would hold up the command.
    if !file.metadata().is_ok_and(|info| info.is_file()) {
        return None;
    }
    let mut text = Vec::new();
    let opened = File::open(file).ok()?;
    opened.take(LONGEST).read_to_end(&mut text).ok()?;
    let name = text.strip_prefix(prefix.as_bytes())?.trim_ascii_end();
    (!name.is_empty() && !name.contains(&0)).then(|| file.with_file_name(OsStr::from_bytes(name)))
}

/// `path` without the folders whose file `name` leads into one of the `roots`.
pub fn path_for(name: &OsStr, path: Option<OsString>, roots: &[PathBuf]) -> Option<OsString> {
    let path = path?;
    let is_outside = |folder: &&[u8]| {
        let file = Path::new(OsStr::from_bytes(folder)).join(name);
        file.symlink_metadata().is_err() || !leads_into(&file, roots)
    };
    let kept: Vec<&[u8]> = path
        .as_bytes()
        .split(|byte| *byte == b':')
        .filter(is_outside)
        .collect();
    if kept.is_empty() {
        // No folder at all: an empty `PATH` would mean the working directory.
        return trusted_path(Some(OsStr::new("")), &[]);
    }
    Some(OsString::from_vec(kept.join(&b':')))
}

/// What to start for the program `name` with the `PATH` of the child: the name itself, or the file when
/// the child's `PATH` would first find one that leads into the `roots`.
pub fn program_for(name: &OsStr, path: Option<&OsString>, roots: &[PathBuf]) -> OsString {
    found_on(name, path, path_for(name, path.cloned(), roots))
}

/// [`program_for`] with what is left of `path` for `name`.
fn found_on(name: &OsStr, path: Option<&OsString>, own: Option<OsString>) -> OsString {
    let (Some(text), false) = (name.to_str(), own.as_ref() == path) else {
        return name.to_owned();
    };
    if text.contains('/') {
        return name.to_owned();
    }
    let found = shutil::which(own, text).ok().flatten();
    found.unwrap_or_else(|| Path::new("/nonexistent").join(name).into())
}

/// A look at a `PATH`: the folders of the repository, the `PATH`, and the program when its file counts.
type Look = (Vec<PathBuf>, OsString, Option<OsString>);

/// What the looks of this process found. A command starts Git many times with the same `PATH`, and a
/// look compares each folder of it with every worktree.
static FOUND: Mutex<BTreeMap<Look, Option<OsString>>> = Mutex::new(BTreeMap::new());

fn remembered(look: Look, find: impl FnOnce(&Look) -> Option<OsString>) -> Option<OsString> {
    let known = || FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = known().get(&look) {
        return found.clone();
    }
    let found = find(&look);
    known().insert(look, found.clone());
    found
}

/// Why a folder cannot be resolved ([`resolved`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unresolved {
    /// The folder is relative and the working directory of this process is deleted: an `OSError`
    /// that names no file.
    NoWorkingDirectory(SpawnError),
    /// The text of the `ValueError` for a NUL.
    Nul(&'static str),
}

/// `os.path.realpath(place)`, which comes first when a program is started in the folder `place`.
pub fn resolved(place: &Path) -> Result<PathBuf, Unresolved> {
    if place.is_relative() {
        std::env::current_dir().map_err(|error| {
            Unresolved::NoWorkingDirectory(SpawnError {
                errno: error.raw_os_error().unwrap_or(SpawnError::ENOENT),
                filename_repr: String::new(),
            })
        })?;
    }
    // With a working directory only a NUL is refused.
    py_realpath(place).map_err(|_| Unresolved::Nul("lstat: embedded null character in path"))
}

/// The programs of the host for a command that works on one repository.
#[derive(Debug, Clone)]
pub struct HostPrograms {
    /// The checkouts of the repository; none where there is no repository.
    folders: Vec<PathBuf>,
}

impl HostPrograms {
    /// For the repository that holds `place`. Its checkouts are read again on every call: that
    /// costs little next to a process, and a command can create one.
    pub fn of(place: &Path) -> Result<HostPrograms, Unresolved> {
        let folders = repository_folders(&resolved(place)?);
        Ok(HostPrograms { folders })
    }

    /// [`HostPrograms::of`] for what a shell script starts: a folder that cannot be resolved is in no
    /// repository.
    pub fn of_shell(place: &Path) -> HostPrograms {
        HostPrograms::of(place).unwrap_or(HostPrograms {
            folders: Vec::new(),
        })
    }

    /// The `PATH` of a child that would get `path`.
    pub fn path(&self, path: Option<&OsStr>) -> Option<OsString> {
        let look = (self.folders.clone(), path?.to_owned(), None);
        remembered(look, |(folders, path, _)| trusted_path(Some(path), folders))
    }

    /// Where the program `name` is looked up for a child that would get `path`.
    pub fn path_for(&self, name: &OsStr, path: Option<&OsStr>) -> Option<OsString> {
        let look = (
            self.folders.clone(),
            self.path(path)?,
            Some(name.to_owned()),
        );
        remembered(look, |(folders, path, _)| {
            path_for(name, Some(path.clone()), folders)
        })
    }

    /// The `PATH` of a shell script, and of all that it starts, that would get `path`: without the
    /// folders in which one of the programs `names` is a link into the repository. A link that leads
    /// nowhere is no program.
    pub fn path_of_script(&self, names: &[&str], path: Option<&OsStr>) -> Option<OsString> {
        let path = self.path(path)?;
        let leads_in =
            |file: PathBuf| file.is_symlink() && file.exists() && leads_into(&file, &self.folders);
        let stays = |folder: &&[u8]| {
            let folder = Path::new(OsStr::from_bytes(folder));
            !names.iter().any(|name| leads_in(folder.join(name)))
        };
        let folders = path.as_bytes().split(|byte| *byte == b':');
        let kept: Vec<&[u8]> = folders.filter(stays).collect();
        Some(if kept.is_empty() {
            NOWHERE.into()
        } else {
            OsString::from_vec(kept.join(&b':'))
        })
    }

    /// `shutil.which(name)`.
    pub fn which(
        &self,
        name: &str,
        path: Option<&OsStr>,
    ) -> Result<Option<OsString>, WorkflowError> {
        shutil::which(self.path_for(name.as_ref(), path), name)
    }
}

/// The command that starts the program `name` of the host in the folder `cwd`, or in the current one:
/// looked up outside the repository that holds the folder, with that `PATH` for the program and without
/// the variables that [`git_environment::dropped`] names. The caller sets the folder of the child. It is
/// for the parts of a shell script and for programs whose failure is no error ([`HostPrograms::of_shell`]).
pub fn host_command(name: &str, cwd: Option<&Path>) -> Command {
    let place = cwd.unwrap_or(Path::new("."));
    let mut command = host_program(name, place);
    for name in git_environment::dropped(place) {
        command.env_remove(name);
    }
    command
}

/// [`host_command`] with every other variable of this process.
pub(crate) fn host_program(name: &str, place: &Path) -> Command {
    let programs = HostPrograms::of_shell(place);
    let own = std::env::var_os("PATH");
    let path = programs.path(own.as_deref());
    let search = programs.path_for(name.as_ref(), own.as_deref());
    let mut command = Command::new(found_on(name.as_ref(), path.as_ref(), search));
    command.arg0(name);
    if let Some(path) = path.filter(|path| Some(path) != own.as_ref()) {
        command.env("PATH", path);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trusted(path: &str, root: Option<&str>) -> String {
        let roots: Vec<PathBuf> = root.map(Into::into).into_iter().collect();
        let kept = trusted_path(Some(OsStr::new(path)), &roots);
        kept.unwrap().into_string().unwrap()
    }

    #[test]
    fn a_missing_path_stays_missing() {
        assert_eq!(trusted_path(None, &[]), None);
        assert_eq!(trusted_path(None, &["/usr".into()]), None);
    }

    #[test]
    fn without_a_root_every_absolute_entry_stays() {
        assert_eq!(
            trusted(":bin:/usr/bin:./x:/:/usr/bin", None),
            "/usr/bin:/:/usr/bin"
        );
        assert_eq!(trusted("", None), NOWHERE);
        assert_eq!(trusted("bin:", None), NOWHERE);
    }

    #[test]
    fn only_an_absolute_home_is_the_home_folder() {
        let is_home = |folder: &str, home: &str| is_same_absolute(folder.as_ref(), home.as_ref());
        assert!(is_home("/none/me", "/none/me"));
        assert!(is_home("/", "/."));
        assert!(!is_home("/none/me/work", "/none/me"));
        assert!(!is_home("/none", "/none/me"));
        assert!(!is_home(".", "."));
        assert!(!is_home("", ""));
    }

    #[test]
    fn a_link_to_the_file_that_names_the_git_folder_is_followed() {
        let name = format!("wf-linked-git-file-{}", std::process::id());
        let base = std::env::temp_dir().canonicalize().unwrap().join(name);
        std::fs::create_dir_all(base.join("main/.git/worktrees/w")).unwrap();
        std::fs::create_dir(base.join("w")).unwrap();
        std::fs::write(base.join("main/.git/worktrees/w/commondir"), "../..\n").unwrap();
        std::fs::write(base.join("file"), "gitdir: ../main/.git/worktrees/w\n").unwrap();
        std::os::unix::fs::symlink("../file", base.join("w/.git")).unwrap();
        let folders = repository_folders(&base.join("w"));
        std::fs::remove_dir_all(&base).unwrap();
        assert!(folders.contains(&base.join("main")), "{folders:?}");
    }

    #[test]
    fn an_entry_that_leads_into_the_root_goes() {
        assert_eq!(
            trusted("/none/a:/none/ab:/none", Some("/none/a")),
            "/none/ab:/none"
        );
        assert_eq!(trusted("/x/../none/a/b", Some("/none/a")), NOWHERE);
        assert_eq!(trusted("/none/a", Some("/")), NOWHERE);
    }
}
