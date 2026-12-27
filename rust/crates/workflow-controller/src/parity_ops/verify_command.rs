//! The calls of `codex_tester.run` for the commands `verify-claude` and `verify-codex`.
//! `rust/parity/components/controller/adapters/codex_tester_wrappers.py` describes them.

use std::cell::RefCell;
use std::path::PathBuf;

use workflow_core::clock::SystemClock;
use workflow_platform::process::Interrupts;

use super::contract::dict;
use super::functional::{answered, field, optional_text, string, Answer, Failure};
use super::functional_run::{path, shown};
use super::host::failed;
use super::{build, codex_verify, text, BadRequest};
use crate::claude_build as cb;
use crate::codex_verify as cv;
use crate::functional_review::VERIFIED_NATIVE_BUILDS;
use crate::gitrepo::subprocess::environ;
use crate::value::Value;
use crate::verify_command::{self as command, CommandError, Options};

const VERSION: &str = "9.9.9";

/// The places that the commands take the credentials from.
pub(super) fn homes() -> Answer {
    let env = environ();
    Ok(Value::List(vec![
        shown(command::claude_home(&env)?),
        shown(command::codex_home(&env)?),
    ]))
}

fn with_options(
    given: &Value,
    then: impl FnOnce(&Options) -> Answer<Result<(), CommandError>>,
) -> Answer<Result<(), CommandError>> {
    then(&Options {
        binary: optional_text(field(given, "binary"))?.as_deref(),
        force: field(given, "force").truthy(),
        runtime_root: &path(field(given, "root"))?,
        controller_version: VERSION,
        clock: &SystemClock,
    })
}

/// How a command ended, with the line for the operator of a refusal.
fn ended(done: Result<(), CommandError>, output: Vec<u8>, runs: Vec<Value>) -> Answer {
    let error_line = done.as_ref().err().and_then(CommandError::refusal);
    let error_line = error_line.map_or(Value::None, string);
    let refused = |class: &str, code: &str, message: String, evidence| {
        let shown = dict(vec![
            ("class", string(class)),
            ("code", string(code)),
            ("message", string(message)),
            ("evidence", Value::Dict(evidence)),
        ]);
        ("refused", shown)
    };
    let class = |is_unreachable| match is_unreachable {
        true => "ModelUnreachable",
        false => "BuildNotVerified",
    };
    let outcome = match done {
        Ok(()) => ("ok", Value::int(0)),
        Err(CommandError::Claude(error)) => {
            let (class, code) = (class(error.model_unreachable), cb::BuildNotVerified::CODE);
            refused(class, code, error.message, error.evidence)
        }
        Err(CommandError::Codex(error)) => {
            let (class, code) = (
                class(error.is_model_unreachable()),
                cv::BuildNotVerified::CODE,
            );
            refused(class, code, error.message, Vec::new())
        }
        Err(CommandError::Other(error)) => answered(Err(Failure::Review(error)))?,
    };
    let output = String::from_utf8_lossy(&output).into_owned();
    Ok(dict(vec![
        ("ended", dict(vec![outcome])),
        ("error", error_line),
        ("output", string(output)),
        ("runs", Value::List(runs)),
    ]))
}

pub(super) fn verify_claude(given: &Value, interrupts: &Interrupts) -> Answer {
    let calls = RefCell::new(Vec::new());
    let mut output = Vec::new();
    let built_in = match field(given, "built_in") {
        Value::Dict(builds) => builds
            .iter()
            .map(|(version, digest)| Ok((version.as_str(), text(digest)?)))
            .collect::<Result<Vec<_>, BadRequest>>()?,
        _ => VERIFIED_NATIVE_BUILDS.to_vec(),
    };
    let done = with_options(given, |options| {
        let probe = |binary: &std::path::Path| {
            let home = command::claude_home(&environ())?;
            let places = (options.runtime_root, home.as_path());
            build::verified(binary, places, given, &calls, interrupts).map_err(failed)?
        };
        Ok(command::verify_claude(
            options,
            &built_in,
            &probe,
            &mut output,
        ))
    })?;
    ended(done, output, calls.take())
}

pub(super) fn verify_codex(given: &Value, interrupts: &Interrupts) -> Answer {
    let runs = RefCell::new(Vec::new());
    let mut output = Vec::new();
    let done = with_options(given, |options| {
        let probe = |binary: &std::path::Path, report: &dyn Fn(&str)| {
            let home: PathBuf = command::codex_home(&environ())?;
            let places = (options.runtime_root, home.as_path());
            let seen = (report, &runs);
            codex_verify::verified(binary, places, given, seen, interrupts).map_err(failed)?
        };
        Ok(command::verify_codex(options, &probe, &mut output))
    })?;
    ended(done, output, runs.take())
}
