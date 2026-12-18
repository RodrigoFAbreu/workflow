//! Local read-only entry point for the retention report. The default repository is two
//! path components above the resolved executable, as it is for the frozen script.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use workflow_core::forge::{DefaultRun, Forge, SystemEnviron};
use workflow_core::git::SystemGit;
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::retention::{
    platform_ok, report_command, CommandOutput, ReportContext, ReportError,
};
use workflow_core::temp::SystemTempRoot;

fn emit(output: CommandOutput) -> ExitCode {
    let _ = io::stdout().lock().write_all(output.stdout.as_bytes());
    let _ = io::stderr().lock().write_all(output.stderr.as_bytes());
    ExitCode::from(output.status as u8)
}

fn main() -> ExitCode {
    let mut argv = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => argv.push(arg),
            Err(arg) => {
                return emit(CommandOutput {
                    status: 2,
                    stderr: format!("workflow_retention.py: error: argument {arg:?} is not UTF-8 (refused: DIV-NONUTF8-ARGV)\n"),
                    ..CommandOutput::default()
                });
            }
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
        Ok(duration) => duration.as_micros() as i64,
        Err(error) => -(error.duration().as_micros() as i64),
    };
    let executable = std::env::current_exe().ok();
    let default_root = executable
        .as_deref()
        .and_then(std::path::Path::parent)
        .and_then(std::path::Path::parent)
        .and_then(std::path::Path::to_str)
        .unwrap_or(".");
    let output = report_command(
        &context,
        &argv,
        default_root,
        now,
        &FormatEnv::from_process(),
        can_colorize_stdout(),
    );
    match output {
        Ok(output) => emit(output),
        Err(ReportError::Python(error)) => emit(CommandOutput {
            status: 1,
            stderr: format!(
                "Traceback (most recent call last):\n{}: {}\n",
                error.class_name(),
                error.message()
            ),
            ..CommandOutput::default()
        }),
        Err(ReportError::Refused(error)) => emit(CommandOutput {
            status: 2,
            stderr: format!(
                "error: {}: {}\nnext step: {}\n",
                error.code, error.message, error.next_step
            ),
            ..CommandOutput::default()
        }),
    }
}
