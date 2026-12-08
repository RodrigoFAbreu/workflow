//! The command line of `workflow_protocol.py` (`python3 scripts/workflow_protocol.py
//! [--repo-root P] [--protocol-major N] <operation> ...`, slice P8 of step 6): `main()` over the
//! process's argv and working directory, with the production git seam. One envelope line on
//! stdout; exit status 0, 1, 2 or 3.
//!
//! An argument that is not UTF-8 is refused before the parse (Python holds it as a
//! surrogate-escaped `str`, which a Rust `String` cannot; `DIV-NONUTF8-ARGV`): an
//! `invalid_request` envelope naming the entry, exit status 2. A working directory that no longer
//! exists is passed as `None`: `Path.cwd()` (and the resolution of a relative `--repo-root`) then
//! raises `FileNotFoundError`, an `internal_error`.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::Write;
use std::process::ExitCode;

use workflow_core::clock::SystemClock;
use workflow_core::forge::SystemEnviron;
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::protocol_cli::{
    main as protocol_main, refuse_non_utf8, CliOutcome, ProtocolCliSeams,
};
use workflow_core::temp::SystemTempRoot;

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
    let mut refused = None;
    for raw in std::env::args_os().skip(1) {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(raw) => {
                refused.get_or_insert(raw);
            }
        }
    }
    if let Some(raw) = refused {
        return emit(&refuse_non_utf8(&argv, &raw));
    }
    let git = SystemGit::default();
    let seams = ProtocolCliSeams {
        git: &git,
        temp: &SystemTempRoot,
        ids: &SystemIds,
        clock: &SystemClock,
        environ: &SystemEnviron,
    };
    // `current_dir().ok()` maps every getcwd failure to the FileNotFoundError text; on Linux only
    // ENOENT (a removed working directory) is practical, so the one text is the right one.
    let cwd = std::env::current_dir().ok();
    emit(&protocol_main(&seams, &argv, cwd.as_deref()))
}
