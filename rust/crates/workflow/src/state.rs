//! `workflow state <argv...>`: the command line of `scripts/workflow_state.py` (the module's
//! `__main__`, slice 5g-3b), the same as the `workflow-core-state-cli` binary, with the
//! production seams (git, `gh` through the forge's default run, a `python3` runner for the
//! completion obligation's verifier, the system clock and temp root).
//!
//! `prog` is given by the caller ([`crate::dispatch::state_prog`]): `workflow_state.py` through
//! the Python launcher, `workflow state` when called directly. The help and usage are coloured
//! when `_colorize.can_colorize()` would answer true for this process. An argument that is not
//! UTF-8 is refused before the parse with exit status 2 (`DIV-NONUTF8-ARGV`), the message naming
//! `prog`, as `workflow-core-state-cli` does.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::forge::{DefaultRun, Forge, SystemEnviron};
use workflow_core::gate_policy_history::{Gp, GpCache};
use workflow_core::git::SystemGit;
use workflow_core::git_transitions::system_python_program;
use workflow_core::git_transitions_5f_policy::PrForge;
use workflow_core::git_transitions_5g::ObligationSeams;
use workflow_core::git_transitions_5g3::{
    plan_review_publication_status_cli, AcceptanceSeams, CliSeams,
};
use workflow_core::linecache::StderrWarnings;
use workflow_core::pure_state::review_bundles::{ReviewIo, WorktreeContent};
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::temp::SystemTempRoot;

use crate::Outcome;

/// The refusal of an argument that is not UTF-8 (the text of `workflow-core-state-cli`).
pub(crate) fn refuse_non_utf8(prog: &str, raw: &std::ffi::OsStr) -> Outcome {
    Outcome {
        stdout: String::new(),
        stderr: format!(
            "{prog}: error: argument {raw:?} is not UTF-8 (refused: DIV-NONUTF8-ARGV)\n"
        ),
        status: 2,
    }
}

/// Run the state command line over `args` (the arguments after `state`) in `cwd`.
pub(crate) fn run(prog: &str, args: Vec<OsString>, cwd: Option<&Path>) -> Outcome {
    let mut argv = Vec::new();
    for raw in args {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(raw) => return refuse_non_utf8(prog, &raw),
        }
    }
    let env = FormatEnv::from_process();
    let colorize = can_colorize_stdout();
    let git = SystemGit::default();
    let python = SystemGit::with_program(system_python_program());
    let warn = StderrWarnings::for_process();
    let temp = SystemTempRoot;
    let cache = GpCache::new();
    let environ = SystemEnviron;
    let forge = Forge {
        git: &git,
        temp: &temp,
        environ: &environ,
    };
    let run = DefaultRun;
    let content = WorktreeContent { git: &git };
    let io = ReviewIo {
        content: &content,
        temp: &temp,
    };
    let seams = CliSeams {
        acceptance: AcceptanceSeams {
            cx: Gp::new(&git, &cache),
            temp: &temp,
            pr: PrForge {
                forge: &forge,
                run: &run,
                resolve: None,
            },
            obligations: ObligationSeams {
                git: &git,
                python: &python,
                temp: &temp,
                warn: &warn,
            },
        },
        clock: &SystemClock,
        io: &io,
    };
    let out = plan_review_publication_status_cli(&seams, cwd, prog, &argv, &env, colorize);
    Outcome {
        stdout: out.stdout,
        stderr: out.stderr,
        status: out.status,
    }
}
