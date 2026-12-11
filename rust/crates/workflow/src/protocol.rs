//! `workflow protocol <argv...>`: the command line of `scripts/workflow_protocol.py`, the same
//! as the `workflow-core-protocol-cli` binary (slice P8 of step 6), with the production seams.
//!
//! The argv after `protocol` goes to `protocol_cli::main` unchanged. An argument that is not
//! UTF-8 is refused before the parse (`DIV-NONUTF8-ARGV`): an `invalid_request` envelope, exit
//! status 2, as `workflow-core-protocol-cli` does. The program name is never printed (the
//! parsers raise instead of printing a usage), so this subcommand has no `prog` choice.

use std::ffi::OsString;
use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::forge::SystemEnviron;
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::protocol_cli::{main as protocol_main, refuse_non_utf8, ProtocolCliSeams};
use workflow_core::temp::SystemTempRoot;

use crate::Outcome;

/// Run the protocol command line over `args` (the arguments after `protocol`) in `cwd`.
pub(crate) fn run(args: Vec<OsString>, cwd: Option<&Path>) -> Outcome {
    let mut argv = Vec::new();
    let mut refused = None;
    for raw in args {
        match raw.into_string() {
            Ok(text) => argv.push(text),
            Err(raw) => {
                refused.get_or_insert(raw);
            }
        }
    }
    let out = if let Some(raw) = refused {
        refuse_non_utf8(&argv, &raw)
    } else {
        let git = SystemGit::default();
        let seams = ProtocolCliSeams {
            git: &git,
            temp: &SystemTempRoot,
            ids: &SystemIds,
            clock: &SystemClock,
            environ: &SystemEnviron,
        };
        protocol_main(&seams, &argv, cwd)
    };
    Outcome {
        stdout: out.stdout,
        stderr: out.stderr,
        status: out.status,
    }
}
