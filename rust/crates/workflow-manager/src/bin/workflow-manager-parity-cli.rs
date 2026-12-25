//! `workflow_manager::cli` for the parity cases, with the pins and the version a case names:
//! `workflow-manager-parity-cli --pins FILE [--manager-version V] ARGS...`.
//!
//! It is no part of what is installed.

#![deny(unsafe_code)]

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use workflow_manager::cli;
use workflow_manager::source::Pins;
use workflow_platform::process::start_launcher_if_asked;

/// The value of `option`, when it is the next argument.
fn leading(argv: &mut Vec<OsString>, option: &str) -> Option<OsString> {
    let named = argv.len() >= 2 && argv[0] == option;
    named.then(|| argv.drain(..2).nth(1)).flatten()
}

fn main() -> ExitCode {
    start_launcher_if_asked();
    let mut argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    let pins = leading(&mut argv, "--pins").and_then(|path| {
        let text = std::fs::read_to_string(&path).ok()?;
        Pins::parse(&text, Path::new(&path)).ok()
    });
    let Some(pins) = pins else {
        eprintln!("usage: workflow-manager-parity-cli --pins FILE [--manager-version V] ARGS...");
        return ExitCode::from(64);
    };
    let version = leading(&mut argv, "--manager-version");
    let version = version.as_ref().and_then(|version| version.to_str());
    cli::main_with(argv, &pins, version)
}
