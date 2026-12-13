//! `workflow fingerprint <argv...>`: the command line of `scripts/workflow_fingerprint.py` (its
//! `__main__`, slice FG3) with the production seams: git, the system temp root (the closing
//! check's `tempfile.TemporaryDirectory()`), random quarantine names (`uuid.uuid4().hex`) and this
//! process's id (`os.getpid()`, the temporary manifest's name).
//!
//! `prog` is given by the caller ([`crate::dispatch::prog_for`]): `workflow_fingerprint.py`
//! through a Python launcher, `workflow fingerprint` when called directly. The help and usage are
//! coloured when `_colorize.can_colorize()` would answer true for this process. An argument that
//! is not UTF-8 is refused before the parse with exit status 2 (`DIV-NONUTF8-ARGV`), the message
//! naming `prog`, as `workflow state` does.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::fingerprint_cli::{fingerprint_cli, FingerprintCliSeams};
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::pyargparse::{can_colorize_stdout, FormatEnv};
use workflow_core::temp::SystemTempRoot;

use crate::Outcome;

/// Run the fingerprint command line over `args` (the arguments after `fingerprint`) in `cwd`.
pub(crate) fn run(prog: &str, args: Vec<OsString>, cwd: Option<&Path>) -> Outcome {
    let mut argv = Vec::new();
    for raw in args {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(raw) => return crate::state::refuse_non_utf8(prog, &raw),
        }
    }
    let git = SystemGit::default();
    let seams = FingerprintCliSeams {
        git: &git,
        temp: &SystemTempRoot,
        ids: &SystemIds,
        pid: std::process::id(),
    };
    let out = fingerprint_cli(
        &seams,
        cwd,
        prog,
        &argv,
        &FormatEnv::from_process(),
        can_colorize_stdout(),
    );
    Outcome {
        stdout: out.stdout,
        stderr: out.stderr,
        status: out.status,
    }
}
