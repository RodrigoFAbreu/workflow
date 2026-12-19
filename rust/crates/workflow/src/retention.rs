//! Retention pass-through and its production seams.
use crate::Outcome;
use std::ffi::OsString;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use workflow_core::forge::{DefaultRun, Forge, SystemEnviron};
use workflow_core::git::SystemGit;
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::retention::{
    platform_ok, retention_command_with_prog, ReportContext, ReportError,
};
use workflow_core::temp::SystemTempRoot;

pub(crate) fn run(prog: &str, args: Vec<OsString>, cwd: Option<&Path>) -> Outcome {
    let mut argv = Vec::new();
    for arg in args {
        match arg.into_string() {
            Ok(arg) => argv.push(arg),
            Err(arg) => return crate::state::refuse_non_utf8(prog, &arg),
        }
    }
    let context = ReportContext {
        forge: Forge {
            git: &SystemGit::default(),
            temp: &SystemTempRoot,
            environ: &SystemEnviron,
        },
        run: &DefaultRun,
        resolve: None,
        platform_ok: platform_ok(),
    };
    let now = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_micros() as i64,
        Err(e) => -(e.duration().as_micros() as i64),
    };
    let git_root = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd.unwrap_or_else(|| Path::new(".")))
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|root| root.trim_end_matches('\n').to_owned())
        .filter(|root| !root.is_empty());
    let root = git_root
        .as_deref()
        .or_else(|| cwd.and_then(Path::to_str))
        .unwrap_or(".");
    match retention_command_with_prog(
        &context,
        &argv,
        root,
        now,
        &FormatEnv::from_process(),
        can_colorize_stdout(),
        None,
        prog,
    ) {
        Ok(out) => Outcome {
            stdout: out.stdout,
            stderr: out.stderr,
            status: out.status,
        },
        Err(ReportError::Python(error)) => Outcome {
            stdout: String::new(),
            stderr: workflow_core::protocol_cli::traceback_text(&error),
            status: 1,
        },
        Err(ReportError::Refused(error)) => Outcome {
            stdout: String::new(),
            stderr: format!(
                "error: {}: {}\nnext step: {}\n",
                error.code, error.message, error.next_step
            ),
            status: 2,
        },
    }
}
