//! The environment of every Git command that the Controller starts, and of the programs that may start
//! Git for it.
//!
//! [`git_environ`] makes it from the caller's environment and [`settle`] from any other one. Of the
//! caller's `GIT_*` variables only those stay that name no repository, index or objects: who commits, how
//! the network and a login work, the settings of the environment and the like ([`is_kept`]). So the folder
//! that a command names decides which repository, index and objects it works with. An object is always read as itself, never as one that replaces it.
//!
//! A command that only reads also takes no optional lock and gets [`READ_CONFIG`]. The settings stand in
//! the environment, so the arguments stay as they are, in the form that Git itself gives to its `-c`. There
//! they win over every other setting of the environment.

use std::ffi::{OsStr, OsString};
use std::path::Path;

use workflow_core::git_environment::is_kept;
use workflow_core::programs::{path_for, trusted_path};

use super::subprocess::{environ, inherited_environ, Environment};
use super::target::folders_around;

/// What a command does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Work {
    Read,
    /// It changes the repository or a remote one, with the hooks and the signing that the person set.
    Change,
}

/// An object is read as itself, never as one that replaces it.
pub const NO_REPLACE_OBJECTS: (&str, &str) = ("GIT_NO_REPLACE_OBJECTS", "1");

/// The settings of a command that only reads: no program that watches the files, no hook, and no
/// signature is looked at. Git before 2.36 takes `false` for the name of a program that watches.
pub const READ_CONFIG: [(&str, &str); 3] = [
    ("core.fsmonitor", ""),
    ("core.hooksPath", "/dev/null"),
    ("log.showSignature", "false"),
];

/// The settings of `git -c`, as Git gives them to the programs that it starts.
pub(crate) const PARAMETERS: &str = "GIT_CONFIG_PARAMETERS";

/// What Git gets besides what is kept. `parameters` are the caller's [`PARAMETERS`].
pub(crate) fn added(work: Work, parameters: Option<&OsStr>) -> Vec<(&'static str, OsString)> {
    let mut added = vec![(NO_REPLACE_OBJECTS.0, NO_REPLACE_OBJECTS.1.into())];
    if work == Work::Read {
        let mut all = parameters.unwrap_or_default().to_owned();
        for (key, value) in READ_CONFIG {
            if !all.is_empty() {
                all.push(" ");
            }
            all.push(format!("'{key}={value}'"));
        }
        added.push(("GIT_OPTIONAL_LOCKS", "0".into()));
        added.push((PARAMETERS, all));
    }
    added
}

/// Makes `env` the environment of a Git command.
pub fn settle(env: &mut Environment, work: Work) {
    env.retain(|name, _| is_kept(name.as_encoded_bytes()));
    let parameters = env.get(OsStr::new(PARAMETERS)).cloned();
    let added = added(work, parameters.as_deref()).into_iter();
    env.extend(added.map(|(name, value)| (name.into(), value)));
}

/// The environment for a script of the Workflow at `root`, which starts Git and `gh` itself, by name: its
/// `PATH` has the folders in which both are looked up for the Controller. `workflow_contract` reads the
/// settings of the environment with their scope and refuses the run when it cannot switch one off; so it also
/// has to see the variable that sets a program of its own.
pub(crate) fn script_environ(root: &Path) -> Environment {
    let mut env = inherited_environ();
    let folders = folders_around(root);
    let path = trusted_path(
        env.get(OsStr::new("PATH")).map(OsString::as_os_str),
        &folders,
    );
    let path = ["git", "gh"]
        .iter()
        .fold(path, |path, name| path_for(name.as_ref(), path, &folders));
    env.extend(path.map(|path| ("PATH".into(), path)));
    env.retain(|name, _| is_kept(name.as_encoded_bytes()) || name == "GIT_TEST_FSMONITOR");
    env.insert(NO_REPLACE_OBJECTS.0.into(), NO_REPLACE_OBJECTS.1.into());
    env
}

/// [`environ`] for `gh` and the Workflow Manager, which may start Git themselves: only the variables that
/// [`is_kept`] names, so that the folder decides here too.
pub(crate) fn program_environ() -> Environment {
    for_programs(environ())
}

/// The same for a command of a policy, which has the whole `PATH` of the caller.
pub(crate) fn policy_environ() -> Environment {
    for_programs(inherited_environ())
}

fn for_programs(mut env: Environment) -> Environment {
    env.retain(|name, _| is_kept(name.as_encoded_bytes()));
    env
}

/// The programs that show a text to the person. They choose no repository, and one who has set them for
/// a run without a terminal must not wait for an editor.
const OF_THE_PERSON: [&str; 3] = ["GIT_EDITOR", "GIT_SEQUENCE_EDITOR", "GIT_PAGER"];

/// Whether a variable of this process reaches a worker of Claude: as for `gh`, and [`OF_THE_PERSON`].
pub(crate) fn reaches_a_worker(name: &[u8]) -> bool {
    is_kept(name) || OF_THE_PERSON.iter().any(|kept| kept.as_bytes() == name)
}

/// [`environ`] for a Git command.
pub fn git_environ(work: Work) -> Environment {
    let mut env = environ();
    settle(&mut env, work);
    env
}
