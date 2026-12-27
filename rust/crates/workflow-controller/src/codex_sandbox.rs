//! Port of `controller/codex_sandbox.py`: the sandbox of the Codex functional tester.
//!
//! Codex runs on a disposable clone. A permissions profile in its private `config.toml` lets the
//! commands of the checklist read the system, the programs and the clone, write a scratch folder, and
//! nothing else. The pinned constants and most checks are those of [`crate::review`].
//!
//! - `layout`: where the files of a job are;
//! - `roots`: the folders that the sandbox makes readable;
//! - `home`: the profile, the private home and the checks before a launch;
//! - `command`: the environment and the command lines;
//! - `effective`: the composed configuration;
//! - `build`: the preparation of a job;
//! - `probe`: the command that tries each boundary, and the judgement of its output.

mod build;
mod command;
mod effective;
mod home;
mod layout;
pub(crate) mod probe;
mod roots;

pub use build::{build, BuildPlan, Built};
pub use command::{
    argv, check_argv, check_compose_argv, child_environment, command_environment, compose_argv,
    required_overrides, sandbox_probe_argv, shell_policy_overrides, Launch, BANNED_FLAGS,
};
pub use effective::{check_composed, check_effective, effective_policy, origin_of, set_leaves};
pub use home::{check_home, check_launch, config_toml, profile_toml};
pub use layout::{Role, SandboxLayout, Tester, TesterLayout};
pub use probe::{
    judge, probe_command, probe_prompt, ProbeTargets, PROBE_EXPECTED, PROBE_INFORMATIONAL,
};
pub use roots::{
    check_roots, codex_install_roots, contains, forms, package_root, quoted_path, readable_roots,
    toml_string, StandIns, SYSTEM_READ_DIRS,
};

use std::ffi::OsString;
use std::time::Duration;

use workflow_platform::process::Interrupts;

pub use crate::review::composing_run;
use crate::review::{run_bounded, Bounds, Result, RunResult};
use crate::value::Value;

/// The name of the tester's permissions profile.
pub const PROFILE: &str = Tester::NAME;

/// How long a control that starts Codex may take.
pub const LISTING_TIMEOUT: Duration = Duration::from_secs(60);

/// A boundary that the sandbox does not enforce.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limit {
    pub name: &'static str,
    pub reason: &'static str,
    pub closed_by: &'static str,
    /// The sentence for the guide and for the profile.
    pub guide: &'static str,
}

/// The time between the check of the composed configuration and the launch.
pub const COMPOSITION_WINDOW: Limit = Limit {
    name: "composition_window",
    reason: "check_composed reads the configuration from a separate app-server process started just before the \
             launch, with the same home, environment and -c items, so a layer that changes between that read and the \
             launch, or a setting only the exec command composes differently, is not seen; the reviewer's control (b) \
             makes the same assumption",
    closed_by: "none: a different composing path would need a Codex command that reports the exec's own composition",
    guide: "the composed configuration is read by the app-server just before the launch, so a layer that changes in \
            that window, or a setting only exec composes differently, is not seen",
};

/// Everything that the sandbox does not guarantee.
pub const KNOWN_LIMITS: [Limit; 1] = [COMPOSITION_WINDOW];

/// Runs a command of Codex to its end: [`listing_run`] or [`composing_run`], or that of a test.
pub type Run<'a> = &'a dyn Fn(&[OsString], &Bounds) -> Result<RunResult>;

/// The run of a command that only prints.
pub fn listing_run(
    interrupts: &Interrupts,
) -> impl Fn(&[OsString], &Bounds) -> Result<RunResult> + '_ {
    |command, bounds| run_bounded(command, bounds, None, interrupts)
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}
