//! `workflow [--repo-root P] [--now T] <noun> <verb> ...`: the step subcommands (step 7, slice
//! A2a), `workflow_core::step_cli` with the production seams (git, the system clock and temp
//! root, a fresh gate-policy cache). A panic inside a step is its `internal_error` envelope
//! (`step_cli::run`); the binary's own guard stays the outer net.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::gate_policy_history::GpCache;
use workflow_core::git::SystemGit;
use workflow_core::step_cli::{run as run_step, StepSeams};
use workflow_core::temp::SystemTempRoot;

use crate::Outcome;

/// Run one step call over `args` (every argument after the program name) in `cwd`.
pub(crate) fn run(args: Vec<OsString>, cwd: Option<&Path>) -> Outcome {
    let git = SystemGit::default();
    let cache = GpCache::new();
    let seams = StepSeams {
        git: &git,
        temp: &SystemTempRoot,
        clock: &SystemClock,
        cache: &cache,
        acceptance_forge: None,
    };
    let out = run_step(&seams, args, cwd);
    Outcome {
        stdout: out.stdout,
        stderr: out.stderr,
        status: out.status,
    }
}
