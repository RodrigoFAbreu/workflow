//! Retention pass-through and its production seams.
use crate::Outcome;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use workflow_core::forge::{DefaultRun, Forge, SystemEnviron};
use workflow_core::git::SystemGit;
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::retention::{
    platform_ok, retention_command_with_prog, ReportContext, ReportError, RetentionError,
};
use workflow_core::temp::SystemTempRoot;

/// The repository without `--repo-root`. The script takes the one that holds it. The program has no
/// such place, so it takes the one that holds the current folder, whatever `GIT_*` variables say,
/// and the folder itself where Git finds none.
fn default_root(cwd: Option<&Path>) -> Result<String, RetentionError> {
    let mut git = std::process::Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"GIT_") {
            git.env_remove(name);
        }
    }
    let folder = cwd.unwrap_or(Path::new("."));
    let found = git
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(folder)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|root| root.trim_end_matches('\n').to_owned())
        .filter(|root| !root.is_empty());
    let Some(root) = found else {
        return Ok(folder.to_str().unwrap_or(".").to_owned());
    };
    let holds = match (folder.canonicalize(), Path::new(&root).canonicalize()) {
        (Ok(folder), Ok(root)) => folder.starts_with(root),
        _ => false,
    };
    if !holds {
        return Err(RetentionError::new(
            "repository_mismatch",
            format!(
                "Git names {root} as the repository, which does not hold the current folder {}",
                folder.display()
            ),
            "run it inside a Workflow repository, or pass --repo-root",
        ));
    }
    Ok(root)
}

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
    match retention_command_with_prog(
        &context,
        &argv,
        &|| default_root(cwd),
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
