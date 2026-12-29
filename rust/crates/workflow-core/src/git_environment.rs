//! Which `GIT_*` variables of the caller reach Git and the programs that start it.
//!
//! The folder that a command works on decides which repository, index, objects and settings Git uses.
//! Of the caller's variables only those stay that say who commits, how the network and a login work,
//! which files of the person and the system hold the configuration, where the search for a repository
//! ends, how objects and locks are treated, and the settings that the environment itself holds
//! ([`is_kept`]). The Workflow also keeps an index that is not of another checkout ([`dropped`]).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::programs::host_program;
use crate::pyfmt::os::py_realpath;
use crate::pyfmt::shutil::samefile;

/// Three of them say which files hold the configuration, as `HOME` does too.
const KEPT: [&str; 18] = [
    "GIT_ASKPASS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_SSH_VARIANT",
    "GIT_PROXY_COMMAND",
    "GIT_TERMINAL_PROMPT",
    "GIT_ALLOW_PROTOCOL",
    "GIT_PROTOCOL_FROM_USER",
    "GIT_ATTR_NOSYSTEM",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OPTIONAL_LOCKS",
];
/// `GIT_LFS_*` are the settings of a filter program, not Git's own.
const KEPT_PREFIXES: [&str; 8] = [
    "GIT_AUTHOR_",
    "GIT_COMMITTER_",
    "GIT_HTTP_",
    "GIT_SSL_",
    "GIT_PROXY_SSL_",
    "GIT_LFS_",
    "GIT_CONFIG_KEY_",
    "GIT_CONFIG_VALUE_",
];
const INDEX: &str = "GIT_INDEX_FILE";

/// Whether a variable of the caller reaches Git and the programs that may start Git.
pub fn is_kept(name: &[u8]) -> bool {
    !name.starts_with(b"GIT_")
        || KEPT.iter().any(|kept| kept.as_bytes() == name)
        || KEPT_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix.as_bytes()))
}

/// The variables of this process that do not reach what the Workflow starts in the folder `place`.
pub fn dropped(place: &Path) -> Vec<OsString> {
    let mut names = dropped_everywhere();
    names.retain(|name| name != INDEX || !index_stays(place));
    names
}

/// [`dropped`] with the index, whatever file it is: for a folder with an index of its own.
pub(crate) fn dropped_everywhere() -> Vec<OsString> {
    let names = std::env::vars_os().map(|(name, _)| name);
    names.filter(|name| !is_kept(name.as_bytes())).collect()
}

/// Whether the caller's index is one for the checkout that holds `place`: it lies in no Git folder, or
/// in the one of this checkout. A hook has such an index, and so has a run of the Controller.
fn index_stays(place: &Path) -> bool {
    let Some(index) = std::env::var_os(INDEX).map(PathBuf::from) else {
        return true;
    };
    let index = if index.is_absolute() {
        index
    } else {
        // Git reads the name from the top of the working tree.
        let top = asked(place, "--show-toplevel");
        top.unwrap_or_else(|| place.to_owned()).join(index)
    };
    let Ok(index) = py_realpath(&index) else {
        return false;
    };
    // `.git/index` of the main checkout, read in a linked worktree, whose `.git` is a file.
    let mut above = index.ancestors().skip(1);
    if above.any(|folder| folder.exists() && !folder.is_dir()) {
        return false;
    }
    let Some(folder) = index.ancestors().find(|folder| is_git_folder(folder)) else {
        return true;
    };
    asked(place, "--absolute-git-dir").is_some_and(|own| own == folder || samefile(&own, folder))
}

fn is_git_folder(folder: &Path) -> bool {
    let has = |name: &str| folder.join(name).symlink_metadata().is_ok();
    has("HEAD") && (has("objects") || has("commondir"))
}

/// What `git rev-parse` said in this process, by the folder and the question.
static ANSWERS: Mutex<BTreeMap<(PathBuf, &str), PathBuf>> = Mutex::new(BTreeMap::new());

/// The folder that `git rev-parse` names for `question` in `place`; none where there is no repository.
fn asked(place: &Path, question: &'static str) -> Option<PathBuf> {
    // The working directory can change between two calls.
    let place = place.canonicalize().ok()?;
    let answers = || ANSWERS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (place, question);
    if let Some(answer) = answers().get(&key) {
        return Some(answer.clone());
    }
    let mut git = host_program("git", &key.0);
    for name in dropped_everywhere() {
        git.env_remove(name);
    }
    let done = git
        .args(["rev-parse", question])
        .current_dir(&key.0)
        .output()
        .ok()?;
    let answer = done
        .stdout
        .strip_suffix(b"\n")
        .filter(|_| done.status.success())?;
    let answer = PathBuf::from(OsString::from_vec(answer.to_vec()));
    answers().insert(key, answer.clone());
    Some(answer)
}

/// The first folder in which Git failed without a variable of the caller that names a repository.
static FAILED: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// Git failed in `place`, where the caller's variables `dropped` did not reach it.
pub(crate) fn failed_in(place: &Path, dropped: &[OsString]) {
    let names = ["GIT_DIR", "GIT_WORK_TREE"];
    let names = names
        .into_iter()
        .filter(|name| dropped.iter().any(|gone| gone == name));
    let names = names.collect::<Vec<_>>().join(" and ");
    if let (false, Ok(place)) = (names.is_empty(), place.canonicalize()) {
        let mut failed = FAILED.lock().unwrap_or_else(PoisonError::into_inner);
        failed.get_or_insert((place, names));
    }
}

/// One line when a command found no repository and the caller has a variable that names one.
pub fn unused_repository() -> Option<String> {
    let failed = FAILED.lock().unwrap_or_else(PoisonError::into_inner).take();
    let (place, names) = failed?;
    let is_found = !place.exists() || asked(&place, "--absolute-git-dir").is_some();
    (!is_found).then(|| {
        format!(
            "note: no Git repository at or above {}; {names} of the environment is not used\n",
            place.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variable_that_is_not_known_does_not_reach_git() {
        for kept in [
            "PATH",
            "SSH_ASKPASS",
            "GIT_ASKPASS",
            "GIT_AUTHOR_DATE",
            "GIT_COMMITTER_EMAIL",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_PARAMETERS",
            "GIT_SSL_CAINFO",
            "GIT_LFS_SKIP_SMUDGE",
        ] {
            assert!(is_kept(kept.as_bytes()), "{kept}");
        }
        for dropped in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_REPLACE_REF_BASE",
            "GIT_GRAFT_FILE",
            "GIT_SHALLOW_FILE",
            "GIT_ATTR_SOURCE",
            "GIT_CONFIG",
            "GIT_EXTERNAL_DIFF",
            "GIT_LITERAL_PATHSPECS",
            "GIT_EXEC_PATH",
            "GIT_TRACE",
            "GIT_ANYTHING_NEW",
        ] {
            assert!(!is_kept(dropped.as_bytes()), "{dropped}");
        }
    }
}
