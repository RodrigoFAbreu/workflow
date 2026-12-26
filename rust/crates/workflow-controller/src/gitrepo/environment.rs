//! The environment of every Git command that the Controller starts.
//!
//! [`git_environ`] makes it from the caller's environment and [`settle`] from any other one. Of the
//! caller's `GIT_*` variables only those stay that say who commits, how the network and a login work,
//! which files of the person and the system hold the configuration, and where the search for a
//! repository ends ([`is_kept`]). So the folder that a command names decides which repository, index,
//! objects and settings it works with. An object is always read as itself, never as one that replaces it.
//!
//! A command that only reads also takes no optional lock and gets [`READ_CONFIG`]. The settings are in
//! the environment, so the arguments stay as they are; Git reads them there from 2.31 on.

use super::subprocess::{environ, Environment};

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
/// signature is looked at.
pub const READ_CONFIG: [(&str, &str); 3] = [
    ("core.fsmonitor", "false"),
    ("core.hooksPath", "/dev/null"),
    ("log.showSignature", "false"),
];

const KEPT: [&str; 11] = [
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
];
/// `GIT_LFS_*` are the settings of a filter program, not Git's own.
const KEPT_PREFIXES: [&str; 6] = [
    "GIT_AUTHOR_",
    "GIT_COMMITTER_",
    "GIT_HTTP_",
    "GIT_SSL_",
    "GIT_PROXY_SSL_",
    "GIT_LFS_",
];
/// Which files hold the configuration, as `HOME` says it too.
const CONFIG_FILES: [&str; 3] = [
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_CONFIG_SYSTEM",
];

/// Whether a variable of the caller reaches Git.
pub(crate) fn is_kept(name: &[u8]) -> bool {
    let is = |kept: &&str| kept.as_bytes() == name;
    !name.starts_with(b"GIT_")
        || KEPT.iter().chain(&CONFIG_FILES).any(is)
        || KEPT_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix.as_bytes()))
}

/// What Git gets besides what is kept.
pub(crate) fn added(work: Work) -> Vec<(String, String)> {
    let text = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let mut added = vec![text(NO_REPLACE_OBJECTS.0, NO_REPLACE_OBJECTS.1)];
    if work == Work::Read {
        added.push(text("GIT_OPTIONAL_LOCKS", "0"));
        for (index, (key, value)) in READ_CONFIG.iter().enumerate() {
            added.push((format!("GIT_CONFIG_KEY_{index}"), (*key).to_owned()));
            added.push((format!("GIT_CONFIG_VALUE_{index}"), (*value).to_owned()));
        }
        added.push(text("GIT_CONFIG_COUNT", &READ_CONFIG.len().to_string()));
    }
    added
}

/// Makes `env` the environment of a Git command.
pub fn settle(env: &mut Environment, work: Work) {
    env.retain(|name, _| is_kept(name.as_encoded_bytes()));
    env.extend(
        added(work)
            .into_iter()
            .map(|(name, value)| (name.into(), value.into())),
    );
}

/// [`environ`] for a script of the target's Workflow, which starts Git itself. The settings that the
/// caller has in the environment stay, because `workflow_contract` reads them with their scope and
/// refuses the run when it cannot switch one off.
pub(crate) fn script_environ() -> Environment {
    let mut env = environ();
    let is_setting =
        |name: &[u8]| name.starts_with(b"GIT_CONFIG_") || name == b"GIT_TEST_FSMONITOR";
    env.retain(|name, _| is_kept(name.as_encoded_bytes()) || is_setting(name.as_encoded_bytes()));
    env.insert(NO_REPLACE_OBJECTS.0.into(), NO_REPLACE_OBJECTS.1.into());
    env
}

/// [`environ`] for a Git command.
pub fn git_environ(work: Work) -> Environment {
    let mut env = environ();
    settle(&mut env, work);
    env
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
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_KEY_0",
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
