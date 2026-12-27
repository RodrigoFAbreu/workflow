//! `workflow_controller::cli` for the parity cases and the tests of the command line: the same
//! program, built as the release that the cases compare it with. A case can give it the time of
//! the usage budget.
//!
//! It is no part of what is installed.

#![deny(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use workflow_controller::binary_info::Given;
use workflow_controller::cli::BudgetClock;
use workflow_controller::pynum::float_repr;
use workflow_controller::{cli, embed_build_information};
use workflow_platform::process::{Interrupted, Interrupts};

embed_build_information!(Given {
    version: Some("1.35.1"),
    commit: Some("aec88d3d37630575edfa839e96d5b883fdcaa4df"),
    dirty: Some("false"),
    release_tag: Some("v1.35.1"),
});

/// Names the folder of a [`Script`].
const CLOCK: &str = "WORKFLOW_CONTROLLER_PARITY_CLOCK";

/// The clock in a folder, as `adapters/cli_usage_clock.py` describes it.
struct Script(PathBuf);

impl Script {
    fn read(&self) -> f64 {
        let text = fs::read_to_string(self.0.join("now")).expect("the clock has a time");
        text.trim().parse().expect("the time is a number")
    }
}

impl BudgetClock for Script {
    fn now(&self) -> f64 {
        self.read()
    }

    fn pause(&self, seconds: f64, interrupts: &Interrupts) -> Result<(), Interrupted> {
        let place = |name: &str| self.0.join(name);
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(place("pauses"));
        let mut log = log.expect("the pauses can be written");
        writeln!(log, "{}", float_repr(seconds)).expect("the pauses can be written");
        if fs::rename(place("next"), place("running")).is_ok() {
            let done = Command::new("/bin/sh")
                .arg(place("running"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .status();
            assert!(
                done.is_ok_and(|status| status.success()),
                "the script failed"
            );
        }
        if Path::exists(&place("block")) {
            fs::write(place("blocked"), "").expect("the folder can be written");
            interrupts.sleep(Duration::from_secs(60))?;
        }
        fs::write(place("now"), float_repr(self.read() + seconds))
            .expect("the time can be written");
        Ok(())
    }
}

fn main() -> ExitCode {
    match std::env::var_os(CLOCK) {
        Some(folder) => cli::start_with(&BLOCK, &Script(folder.into())),
        None => cli::start(&BLOCK),
    }
}
