//! The repository that a command works on, and the look-up of a program outside it.
//!
//! A program of the host does not come from the target: from none of its worktrees, and also not
//! through a link that leads into one. The `PATH` that a child gets has the folders of
//! [`search_path`]. Where the Controller itself starts a program by its name, the file counts too
//! ([`path_for`]).

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_realpath;
use workflow_core::pyfmt::shutil;
use workflow_platform::process::{leads_into, trusted_path};

/// More than any file of Git that names one folder.
const LONGEST: u64 = 64 * 1024;

/// The folders of the target, once it is known.
static TARGET: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// Sets the target of a command: the repository that holds `path`, or `path` itself where there is
/// none.
pub(crate) fn set_target(path: &Path) {
    let place = py_realpath(path).unwrap_or_else(|_| path.to_owned());
    set(folders_or_itself(&place));
}

/// [`set_target`] for a command that names no repository: the one that holds the working directory, if
/// there is one.
pub(crate) fn set_target_of_working_directory() {
    if let Ok(place) = std::env::current_dir() {
        set(repository_folders(&place));
    }
}

fn set(folders: Vec<PathBuf>) {
    *TARGET.write().unwrap_or_else(PoisonError::into_inner) = folders;
}

pub(crate) fn target() -> Vec<PathBuf> {
    TARGET
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The folders of the repository `root`, and those of the target.
pub(crate) fn folders_with_target(root: &Path) -> Vec<PathBuf> {
    let mut folders = folders_or_itself(&py_realpath(root).unwrap_or_else(|_| root.to_owned()));
    folders.extend(target());
    folders
}

fn folders_or_itself(place: &Path) -> Vec<PathBuf> {
    let folders = repository_folders(place);
    if folders.is_empty() {
        vec![place.to_owned()]
    } else {
        folders
    }
}

/// The checkouts of every repository that holds `place`: each folder at or above it with a `.git`, and
/// the main checkout and the linked worktrees of that one. Git is not asked, because it is looked up by
/// this rule. What cannot be read names no folder.
fn repository_folders(place: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for top in place.ancestors() {
        let dot_git = top.join(".git");
        let Ok(info) = dot_git.symlink_metadata() else {
            continue;
        };
        folders.push(top.to_owned());
        let own = if info.is_file() {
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

/// `PATH` for a program of the host: only absolute folders outside the target.
pub(crate) fn trusted(path: Option<&OsStr>) -> Option<OsString> {
    trusted_path(path, &target())
}

/// This process's own `PATH` as [`trusted`].
pub(crate) fn search_path() -> Option<OsString> {
    trusted(std::env::var_os("PATH").as_deref())
}

/// `path` without the folders whose file `name` leads into the target.
pub(crate) fn path_for(name: &OsStr, path: Option<OsString>) -> Option<OsString> {
    let (path, target) = (path?, target());
    let is_outside = |folder: &&[u8]| {
        let file = Path::new(OsStr::from_bytes(folder)).join(name);
        file.symlink_metadata().is_err() || !leads_into(&file, &target)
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

/// `shutil.which(name)` for a program that the Controller itself starts.
pub fn which(name: &str) -> Result<Option<OsString>, WorkflowError> {
    shutil::which(path_for(name.as_ref(), search_path()), name)
}

/// Whether the target is no repository, and every Git of `PATH` lies in it: `/` and `/usr` hold those
/// of the host, and a deleted working directory cannot be compared with any. No Git may be asked about
/// such a target, and none has to be: the answer is that there is no repository.
pub(crate) fn holds_every_git() -> bool {
    let (target, name) = (target(), "git");
    let is_found = |found| matches!(found, Ok(Some(_)));
    !target.is_empty()
        && target.iter().all(|at| repository_folders(at).is_empty())
        && !is_found(which(name))
        && is_found(shutil::which(std::env::var_os("PATH"), name))
}

/// What to start for the program `name` with the `PATH` of the child: the name itself, or the file when
/// the child's `PATH` would find one of the target first.
pub(crate) fn program_for(name: &OsStr, path: Option<&OsString>) -> OsString {
    let own = path_for(name, path.cloned());
    let (Some(text), false) = (name.to_str(), own.as_ref() == path) else {
        return name.to_owned();
    };
    if text.contains('/') {
        return name.to_owned();
    }
    let found = shutil::which(own, text).ok().flatten();
    found.unwrap_or_else(|| Path::new("/nonexistent").join(name).into())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::release_txn::run_command;

    struct Scene(PathBuf);

    impl Drop for Scene {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Scene {
        fn new() -> Scene {
            let folder = workflow_core::temp::make_dir_in(Path::new("/tmp"), "wct-").unwrap();
            Scene(folder.canonicalize().unwrap())
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::create_dir_all(self.at(name).parent().unwrap()).unwrap();
            std::fs::write(self.at(name), text).unwrap();
        }

        /// `main` with the linked worktrees `one` and `two`, as Git writes them.
        fn worktrees(&self) {
            for name in ["one", "two"] {
                let own = self.at(&format!("main/.git/worktrees/{name}"));
                self.write(
                    &format!("{name}/.git"),
                    &format!("gitdir: {}\n", own.display()),
                );
                let back = self.at(&format!("{name}/.git"));
                self.write(
                    &format!("main/.git/worktrees/{name}/gitdir"),
                    &format!("{}\n", back.display()),
                );
                self.write(&format!("main/.git/worktrees/{name}/commondir"), "../..\n");
            }
        }

        fn found(&self, place: &str) -> Vec<String> {
            let folders = repository_folders(&self.at(place));
            let own = |folder: &PathBuf| folder.strip_prefix(&self.0).ok().map(Path::to_owned);
            let mut names: Vec<_> = folders.iter().filter_map(own).collect();
            names.sort();
            names.dedup();
            names
                .iter()
                .map(|name| name.display().to_string())
                .collect()
        }
    }

    #[test]
    fn every_checkout_of_the_repository_is_the_target() {
        let scene = Scene::new();
        scene.worktrees();
        std::fs::create_dir_all(scene.at("one/sub")).unwrap();
        for place in ["main", "one", "two", "one/sub"] {
            assert_eq!(scene.found(place), ["main", "one", "two"], "{place}");
        }
    }

    #[test]
    fn each_repository_above_the_place_counts() {
        let scene = Scene::new();
        std::fs::create_dir_all(scene.at("main/.git")).unwrap();
        std::fs::create_dir_all(scene.at("main/sub/.git")).unwrap();
        std::fs::create_dir_all(scene.at("main/sub/deep")).unwrap();
        assert_eq!(scene.found("main/sub/deep"), ["main", "main/sub"]);
        scene.write("main/file/.git", "no such line\n");
        assert_eq!(scene.found("main/file"), ["main", "main/file"]);
        assert_eq!(scene.found(""), [""; 0]);
    }

    #[test]
    fn what_cannot_be_read_names_no_folder() {
        let scene = Scene::new();
        scene.worktrees();
        for text in ["", "\n", "gitdir", "\0/x", "\u{fffd}"] {
            scene.write("main/.git/worktrees/one/gitdir", text);
            let found = scene.found("main");
            assert!(found.contains(&"main".to_owned()) && found.contains(&"two".to_owned()));
        }
        std::fs::remove_file(scene.at("main/.git/worktrees/one/gitdir")).unwrap();
        let fifo = std::process::Command::new("mkfifo")
            .arg(scene.at("main/.git/worktrees/one/gitdir"))
            .status();
        assert!(fifo.unwrap().success());
        assert_eq!(scene.found("main"), ["main", "two"]);
        scene.write("two/.git", "gitdir: /nonexistent/worktrees/two\n");
        assert_eq!(scene.found("two"), ["two"]);
    }

    /// No other test of this program sets a target.
    #[test]
    fn a_program_of_the_host_is_not_looked_up_in_the_target() {
        let scene = Scene::new();
        scene.worktrees();
        std::fs::create_dir_all(scene.at("main/sub/bin")).unwrap();
        std::fs::create_dir_all(scene.at("one/bin")).unwrap();
        std::fs::create_dir_all(scene.at("repository")).unwrap();
        std::fs::create_dir_all(scene.at("links")).unwrap();
        symlink(scene.at("main/sub/bin"), scene.at("link")).unwrap();
        // Written by a program, so that no other test's child has the file open. A script and no copied
        // program: security software takes a shell with another name in a temporary folder for an attack.
        let tool = |name: &str| {
            let script = r#"printf '#!/bin/sh\n' > "$0" && chmod 755 "$0""#;
            let mut write = std::process::Command::new("/bin/sh");
            let done = write.args(["-c", script]).arg(scene.at(name)).status();
            assert!(done.unwrap().success());
        };
        tool("one/bin/tool");
        tool("repository/tool");
        symlink(scene.at("one/bin/tool"), scene.at("links/tool")).unwrap();
        symlink(scene.at("gone"), scene.at("links/gone")).unwrap();
        let path = |names: &[&str]| -> OsString {
            let names: Vec<_> = names
                .iter()
                .map(|name| scene.at(name).into_os_string())
                .collect();
            names.join(OsStr::new(":"))
        };
        let mut all = path(&[
            "main/sub/bin",
            "one/bin",
            "link",
            "main",
            "links",
            "repository",
        ]);
        all.push(":sub/bin:.::/usr/bin");
        let mut outside = path(&["links", "repository"]);
        outside.push(":/usr/bin");

        set_target(&scene.at("main/sub"));
        let found = trusted(Some(&all));
        let missing = trusted(None);
        // The folder stays for a child. The look-up of a name does without it when its file leads in.
        let of_a_link = path_for(OsStr::new("tool"), Some(outside.clone()));
        let of_another = path_for(OsStr::new("other"), Some(outside.clone()));
        let started = program_for(OsStr::new("tool"), Some(&outside));
        let only_links = path(&["links"]);
        let not_found = program_for(OsStr::new("tool"), Some(&only_links));
        let as_it_is = program_for(OsStr::new("true"), Some(&outside));
        // A command of the policy has the whole `PATH`.
        let env = vec![("PATH".to_owned(), only_links.to_str().unwrap().to_owned())];
        let of_the_user = run_command(&["tool".to_owned()], &env.into_iter().collect(), &scene.0);
        set(Vec::new());
        assert_eq!(of_the_user.unwrap().status, 0);
        assert_eq!(found, Some(outside.clone()));
        assert_eq!(missing, None);
        let mut without_links = path(&["repository"]);
        without_links.push(":/usr/bin");
        assert_eq!(of_a_link, Some(without_links));
        assert_eq!(of_another, Some(outside.clone()));
        assert_eq!(started, scene.at("repository/tool"));
        assert_eq!(not_found, "/nonexistent/tool");
        assert_eq!(as_it_is, "true");
        assert_eq!(program_for(OsStr::new("tool"), Some(&outside)), "tool");

        let mut absolute = path(&[
            "main/sub/bin",
            "one/bin",
            "link",
            "main",
            "links",
            "repository",
        ]);
        absolute.push(":/usr/bin");
        assert_eq!(trusted(Some(&all)), Some(absolute));
    }
}
