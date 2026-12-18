//! The backlog pass-through command and its production seams.

use std::ffi::OsString;

use workflow_core::backlog_cli::backlog_cli_with_prog;
use workflow_core::backlog_commands::BacklogSeams;
use workflow_core::git::{GitRunner, SystemGit};
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::temp::SystemTempRoot;

use crate::Outcome;

pub(crate) fn run(prog: &str, args: Vec<OsString>) -> Outcome {
    let mut argv = Vec::new();
    for raw in args {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(raw) => return crate::state::refuse_non_utf8(prog, &raw),
        }
    }
    let seams = BacklogSeams {
        temp: &SystemTempRoot,
        run_generator: &|program, cmd| SystemGit::with_program(program).run(cmd),
    };
    let out = backlog_cli_with_prog(
        &seams,
        &SystemGit::default(),
        &argv,
        &FormatEnv::from_process(),
        can_colorize_stdout(),
        prog,
    );
    Outcome {
        stdout: out.stdout,
        stderr: out.stderr,
        status: out.status,
    }
}
