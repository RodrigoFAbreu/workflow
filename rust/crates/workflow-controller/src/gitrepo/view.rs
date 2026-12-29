//! A clone that a worker could write, read without the settings that it holds.
//!
//! A [`View`] is a Git directory of the Controller's own beside the clone. It has settings of its own and
//! links to the objects, the index and the `info` folder of the clone, which are data; or only to the objects,
//! with an index of its own ([`View::with_own_index`]). So a filter, a hook
//! or a remote that the clone's settings define is none here, whatever its name is.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::{symlink, DirBuilderExt};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput};
use workflow_core::pyfmt::os::oserror;

use super::{
    config_probe, is_object_id, nul_fields, refused, single_line, string, text, unseen, Res, Runner,
};

/// The settings that `git clone` makes from what the file system can do. They have a say in what counts as
/// a change.
const OF_THE_FILE_SYSTEM: &str = r"^core\.(filemode|ignorecase|precomposeunicode|symlinks)$";

/// What a [`View`] takes over from the settings and the refs of the clone.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Basis {
    /// The commit of `HEAD`; `None` when there is none.
    head: Option<String>,
    /// The lines of the section `core`.
    core: Vec<String>,
}

impl Basis {
    /// For a look at the objects and at an index of the caller's.
    pub fn of_commit(commit: &str) -> Self {
        Basis {
            head: Some(commit.to_owned()),
            core: Vec::new(),
        }
    }

    /// The commit of `HEAD`; `None` when there is none.
    pub fn head(&self) -> Option<&str> {
        self.head.as_deref()
    }

    /// Reads it from the clone. Neither command starts a program or opens an object. `config` are `-c`
    /// options ahead of the second one.
    pub fn read(clone: &Path, config: &[&str], runner: Option<&Runner>) -> Res<Self> {
        let args = [
            "--includes",
            "--type=bool",
            "-z",
            "--get-regexp",
            OF_THE_FILE_SYSTEM,
        ];
        let found = config_probe(clone, &args, runner)?.unwrap_or_default();
        // `KEY<newline>VALUE`, where the value is `true` or `false`.
        let core = nul_fields(&found).into_iter().filter_map(|entry| {
            let (key, value) = entry.split_once('\n')?;
            Some(format!("{} = {value}", key.strip_prefix("core.")?))
        });
        let core = core.collect();
        let args = [config, &["rev-parse", "-q", "--verify", "HEAD"]].concat();
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        let (status, head) = unseen::read(clone, &args, runner, 1)?;
        let head = (status == 0).then(|| single_line(&text(&head), "git rev-parse HEAD"));
        let head = head.transpose()?;
        if let Some(head) = head.as_deref().filter(|head| !is_object_id(head)) {
            let message = format!("HEAD of the clone is {head}, not a full commit id");
            return Err(refused(message, &[("commit", string(head))]));
        }
        Ok(Basis { head, core })
    }

    fn settings(&self) -> String {
        let is_sha256 = self.head.as_ref().is_some_and(|head| head.len() == 64);
        let (version, format) = match is_sha256 {
            true => (1, "[extensions]\n\tobjectFormat = sha256\n"),
            false => (0, ""),
        };
        let core = self.core.iter().map(|line| format!("\t{line}\n"));
        let core: String = core.collect();
        format!("[core]\n\trepositoryFormatVersion = {version}\n\tbare = false\n\tuntrackedCache = false\n{core}{format}")
    }
}

/// The folder, removed at the end.
pub struct View(PathBuf);

impl View {
    /// Makes it at `folder`, which lies where no worker writes. One that an earlier Controller left there is
    /// removed.
    pub fn new(folder: &Path, clone: &Path, basis: &Basis) -> Result<Self, WorkflowError> {
        View::with(folder, clone, basis, &["objects", "index", "info"])
    }

    /// The same without the index and the `info` folder of the clone. The first `git read-tree` makes an
    /// index.
    pub fn with_own_index(
        folder: &Path,
        clone: &Path,
        basis: &Basis,
    ) -> Result<Self, WorkflowError> {
        View::with(folder, clone, basis, &["objects"])
    }

    fn with(
        folder: &Path,
        clone: &Path,
        basis: &Basis,
        linked: &[&str],
    ) -> Result<Self, WorkflowError> {
        let made = View::make(folder, clone, basis, linked);
        made.map_err(|error| oserror(&error, Some(folder), None))
    }

    fn make(folder: &Path, clone: &Path, basis: &Basis, linked: &[&str]) -> io::Result<Self> {
        let folder = std::path::absolute(folder)?;
        remove(&folder)?;
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        let view = View(folder);
        let (folder, git) = (&view.0, std::path::absolute(clone)?.join(".git"));
        fs::create_dir(folder.join("refs"))?;
        for data in linked {
            symlink(git.join(data), folder.join(data))?;
        }
        let head = match &basis.head {
            Some(head) => format!("{head}\n"),
            None => "ref: refs/heads/none\n".to_owned(),
        };
        fs::write(folder.join("HEAD"), head)?;
        fs::write(folder.join("config"), basis.settings())?;
        Ok(view)
    }

    /// Runs `git -C <clone> ...` on this folder.
    pub fn run(&self, runner: &Runner, argv: &[OsString]) -> Result<GitOutput, GitError> {
        let mut of_view = argv.to_vec();
        let mut git_dir = OsString::from("--git-dir=");
        git_dir.push(&self.0);
        of_view.splice(
            AFTER_FOLDER..AFTER_FOLDER,
            [git_dir, "--work-tree=.".into()],
        );
        run_in_clone(runner, &of_view)
    }

    pub fn remove(&self) -> io::Result<()> {
        remove(&self.0)
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

pub(super) fn remove(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// How many arguments `git -C <folder>` are.
const AFTER_FOLDER: usize = 3;

/// Runs `git -C <clone> ...`. A `git status` compares a repository in the index by its commit, and starts
/// no Git in it: that one would read the settings there.
pub fn run_in_clone(runner: &Runner, argv: &[OsString]) -> Result<GitOutput, GitError> {
    let mut argv = argv.to_vec();
    if let Some(at) = command_at(&argv).filter(|at| argv[*at] == "status") {
        argv.insert(at + 1, "--ignore-submodules=dirty".into());
    }
    runner(&argv)
}

/// Where the command of `git -C <folder> [-c SETTING | --OPTION]... COMMAND` is.
fn command_at(argv: &[OsString]) -> Option<usize> {
    let mut at = AFTER_FOLDER;
    loop {
        match argv.get(at)?.as_encoded_bytes() {
            b"-c" => at += 2,
            option if option.starts_with(b"-") => at += 1,
            _ => return Some(at),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_command_gets_the_option() {
        let asked = |line: &str| {
            let argv: Vec<OsString> = line.split(' ').map(OsString::from).collect();
            let runner = |argv: &[OsString]| {
                let argv: Vec<_> = argv.iter().map(|arg| arg.to_string_lossy()).collect();
                let stdout = argv.join(" ").into_bytes();
                Ok(GitOutput {
                    status: 0,
                    stdout,
                    stderr: Vec::new(),
                })
            };
            String::from_utf8(run_in_clone(&runner, &argv).unwrap().stdout).unwrap()
        };
        assert_eq!(
            asked("git -C status --git-dir=x -c a=status status -z"),
            "git -C status --git-dir=x -c a=status status --ignore-submodules=dirty -z"
        );
        for other in ["git -C d -c a=b check-ignore -- status", "git -C d", "git"] {
            assert_eq!(asked(other), other);
        }
    }
}
