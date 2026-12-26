//! Port of `controller/codex_worker_sandbox.py`: the sandbox of a Codex worker.
//!
//! A worker changes its private clone and commits there, and nothing else. Its sandbox is that of the
//! tester ([`crate::codex_sandbox`]) with another [`Role`]: the clone is written, but for its hooks and
//! its configuration, and no readable folder may hold the clone or lie in it.
//!
//! - `worktree`: what a clone must be before a job;
//! - `guard`: whether anything but commits changed its `.git`;
//! - `probe`: the command that tries each boundary, and the judgement of its output.

mod guard;
mod probe;
mod worktree;

pub(crate) use guard::order as name_order;
pub use guard::{check_guard, guard_digest, guard_digest_like};
pub use probe::{judge, probe_command, PROBE_EXPECTED, PROBE_INFORMATIONAL};
pub use worktree::{check_nested, check_worktree, nested_git_entries};

use std::path::PathBuf;

use crate::codex_sandbox::{self, Role, SandboxLayout};
pub use crate::codex_sandbox::{
    argv, build, check_argv, check_compose_argv, check_composed, check_effective, check_home,
    check_launch, check_roots, child_environment, command_environment, compose_argv, composing_run,
    config_toml, effective_policy, listing_run, probe_prompt, profile_toml, readable_roots,
    required_overrides, sandbox_probe_argv, shell_policy_overrides, BuildPlan, Launch,
    ProbeTargets, StandIns, BANNED_FLAGS, LISTING_TIMEOUT,
};

/// The worker, which writes its clone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Worker;

impl Role for Worker {
    const NAME: &'static str = "worker";
    const AREA: &'static str = "worker";
    const OUTPUT: &'static str = "last-message.md";
    /// Codex keeps the `.git` of a folder that is written read-only unless it is listed, and then no
    /// commit can be made.
    const TREE_ACCESS: &'static [(&'static str, &'static str)] = &[
        ("", "write"),
        (".git", "write"),
        (".git/hooks", "read"),
        (".git/config", "read"),
    ];
    const WRITES_TREE: bool = true;
    const VARIABLES: &'static [(&'static str, &'static str)] =
        &[("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_TERMINAL_PROMPT", "0")];
    const ONE_BY_ONE: bool = true;

    fn header() -> String {
        "# Written by the Controller for one worker job; never edited.\n".to_owned()
    }
}

/// The name of the worker's permissions profile.
pub const PROFILE: &str = Worker::NAME;

/// The files of a worker's job, in `<runtime>/worker/<job id>/`.
pub type WorkerLayout = SandboxLayout<Worker>;
/// A prepared job of a worker.
pub type Built = codex_sandbox::Built<Worker>;

impl WorkerLayout {
    pub fn worktree(&self) -> PathBuf {
        self.tree()
    }

    pub fn last_message(&self) -> PathBuf {
        self.output()
    }
}
