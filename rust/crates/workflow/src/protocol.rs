//! `workflow protocol <argv...>`: the command line of `scripts/workflow_protocol.py`, the same
//! as the `workflow-core-protocol-cli` binary (slice P8 of step 6), with the production seams.
//!
//! The argv after `protocol` goes to `protocol_cli::main` unchanged. An argument that is not
//! UTF-8 is refused before the parse (`DIV-NONUTF8-ARGV`): an `invalid_request` envelope, exit
//! status 2, as `workflow-core-protocol-cli` does. The program name is never printed (the
//! parsers raise instead of printing a usage), so this subcommand has no `prog` choice.
//!
//! A panic below this point is Python's unexpected exception: the `internal_error` envelope on
//! stdout, exit status 1 ([`panic_outcome`]). The envelope is built before the operation runs,
//! from the argv alone, and written once by `main`, so a panic never leaves partial output.

use std::ffi::OsString;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::forge::SystemEnviron;
use workflow_core::git::SystemGit;
use workflow_core::ids::SystemIds;
use workflow_core::protocol_cli::{
    envelope, exit_code_for, main as protocol_main, operation_hint, parser, refuse_non_utf8,
    CliOutcome, ProtocolCliSeams,
};
use workflow_core::protocol_helpers::ProtocolError;
use workflow_core::pyfmt::dumps::dumps_default_sorted;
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
    let on_panic = panic_outcome(&argv);
    let out = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        tests::maybe_panic();
        if let Some(raw) = refused {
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
        }
    }))
    .unwrap_or(on_panic);
    Outcome {
        stdout: out.stdout,
        stderr: out.stderr,
        status: out.status,
    }
}

/// The message of the `internal_error` a panic gives. Python's is `"{type}: {exc}"`; a panic's
/// own message goes to stderr (the default hook), so the envelope carries a fixed text.
pub(crate) const PANIC_MESSAGE: &str =
    "panic: the workflow binary panicked (its message is on stderr)";

/// What a panic under `workflow protocol` writes: Python's envelope for an unexpected exception
/// (`run`'s last `except`), `operation` the hint over the UTF-8 arguments (what Python's `run`
/// knows before it parses), and exit status 1. Nothing extra on stderr: the default panic hook
/// has written the panic's message there, where Python writes the traceback.
fn panic_outcome(argv: &[String]) -> CliOutcome {
    let error = ProtocolError::new("internal_error", PANIC_MESSAGE.to_owned(), None);
    let body = envelope(operation_hint(argv, &parser()), Err(&error));
    let mut stdout = dumps_default_sorted(&body).expect("an envelope is writable");
    stdout.push('\n');
    CliOutcome {
        stdout,
        stderr: String::new(),
        status: exit_code_for("internal_error"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        /// Set by a test to make the next guarded body panic (compiled only in tests).
        static INJECT_PANIC: Cell<bool> = const { Cell::new(false) };
    }

    /// The test-only hook inside the guarded body.
    pub(crate) fn maybe_panic() {
        if INJECT_PANIC.with(|c| c.replace(false)) {
            panic!("injected panic");
        }
    }

    fn run_panicking(args: &[&str]) -> Outcome {
        INJECT_PANIC.with(|c| c.set(true));
        run(args.iter().map(OsString::from).collect(), None)
    }

    #[test]
    fn a_panic_is_the_internal_error_envelope_with_status_1() {
        let out = run_panicking(&["--repo-root", ".", "describe"]);
        assert_eq!(out.status, 1);
        assert_eq!(out.stderr, "");
        let want = format!(
            "{{\"error\": {{\"code\": \"internal_error\", \"message\": \"{PANIC_MESSAGE}\", \
             \"native\": null, \"retryable\": false}}, \"ok\": false, \"operation\": \"describe\", \
             \"protocol\": {{\"name\": \"{}\", \"version\": \"{}\"}}, \"workflow_release\": \"{}\"}}\n",
            workflow_core::protocol_constants::PROTOCOL_NAME,
            workflow_core::protocol_constants::PROTOCOL_VERSION,
            workflow_core::protocol_constants::WORKFLOW_RELEASE,
        );
        assert_eq!(out.stdout, want);
    }

    #[test]
    fn a_panic_with_no_operation_word_has_a_null_operation() {
        let out = run_panicking(&[]);
        assert_eq!(out.status, 1);
        assert!(out.stdout.contains("\"operation\": null"), "{}", out.stdout);
        assert!(out.stdout.contains("\"internal_error\""), "{}", out.stdout);
    }

    #[cfg(unix)]
    #[test]
    fn a_panic_after_a_non_utf8_argument_is_still_the_envelope() {
        use std::os::unix::ffi::OsStringExt;
        INJECT_PANIC.with(|c| c.set(true));
        let out = run(
            vec![
                OsString::from("verify"),
                OsString::from_vec(b"w\xff".to_vec()),
            ],
            None,
        );
        assert_eq!(out.status, 1);
        assert!(
            out.stdout.contains("\"operation\": \"verify\""),
            "{}",
            out.stdout
        );
    }
}
