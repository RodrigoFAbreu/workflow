//! The command line of `workflow_state.py` (`python3 scripts/workflow_state.py ...`, the module's
//! `__main__`, slice 5g-3b): `_plan_review_publication_status_cli` over the process's argv,
//! environment and working directory, with the production seams (git, `gh` through the forge's
//! default run and resolver, the system clock, the system temp root). `prog` is
//! `workflow_state.py`, as Python's `basename(sys.argv[0])` is for the script; the help and usage
//! are coloured when `_colorize.can_colorize()` would answer true for this process.
//!
//! An argument that is not UTF-8 is refused before the parse with exit status 2 (Python holds it
//! as a surrogate-escaped `str`, which a Rust `String` cannot; `DIV-NONUTF8-ARGV`). A working
//! directory that no longer exists is passed as `None`: each command fails where its
//! `Path.cwd()` raises.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::Write;
use std::process::ExitCode;

use workflow_core::clock::SystemClock;
use workflow_core::forge::{DefaultRun, Forge, SystemEnviron};
use workflow_core::gate_policy_history::{Gp, GpCache};
use workflow_core::git::SystemGit;
use workflow_core::git_transitions::system_python_program;
use workflow_core::git_transitions_5f_policy::PrForge;
use workflow_core::git_transitions_5g::ObligationSeams;
use workflow_core::git_transitions_5g3::{
    plan_review_publication_status_cli, AcceptanceSeams, CliOutcome, CliSeams,
};
use workflow_core::linecache::StderrWarnings;
use workflow_core::pure_state::review_bundles::{ReviewIo, WorktreeContent};
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::temp::SystemTempRoot;

const PROG: &str = "workflow_state.py";

fn emit(out: &CliOutcome) -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(out.stdout.as_bytes());
    let _ = stdout.flush();
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(out.stderr.as_bytes());
    let _ = stderr.flush();
    ExitCode::from(u8::try_from(out.status).unwrap_or(1))
}

fn main() -> ExitCode {
    let mut argv = Vec::new();
    for raw in std::env::args_os().skip(1) {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(raw) => {
                eprintln!(
                    "{PROG}: error: argument {:?} is not UTF-8 (refused: DIV-NONUTF8-ARGV)",
                    raw
                );
                return ExitCode::from(2);
            }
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
    // `current_dir().ok()` maps every getcwd failure to the FileNotFoundError text; on Linux only
    // ENOENT (a removed working directory) is practical, so the one text is the right one.
    let cwd = std::env::current_dir().ok();
    emit(&plan_review_publication_status_cli(
        &seams,
        cwd.as_deref(),
        PROG,
        &argv,
        &env,
        colorize,
    ))
}
