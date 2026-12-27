//! The stand-ins of `gh`, `claude`, `codex` and `ssh` in the sandbox: the scripts that start them, and
//! the calls that they logged.

use std::ffi::OsStr;
use std::path::Path;

use workflow_core::pyfmt::os::{py_join, py_normalize};
use workflow_core::pyfmt::splitlines;

use super::results::{open_regular, read_start, MAX_RESULTS_BYTES};
use super::settings::exact_text;
use super::Result;
use crate::decision::quote_str;
use crate::runtime::{self, chmod};
use crate::stand_in::STAND_IN_ARGUMENT;
use crate::value::{loads, Value};

pub const FAKE_PROGRAMS: [&str; 4] = ["gh", "claude", "codex", "ssh"];

/// What runs the stand-ins: a Python with the folder that holds its `controller` package, or this
/// program itself ([`own_program`](Self::own_program)).
#[derive(Clone, Copy, Debug)]
pub struct Interpreter<'a> {
    pub python: &'a OsStr,
    /// Empty for this program.
    pub package_parent: &'a Path,
}

impl<'a> Interpreter<'a> {
    /// This program, which is at `path` ([`crate::stand_in`]).
    pub fn own_program(path: &'a OsStr) -> Self {
        Interpreter {
            python: path,
            package_parent: Path::new(""),
        }
    }
}

/// The script `bin/NAME`. `-P` keeps the folder that the tester runs it in off the module path.
pub fn launcher_script(name: &str, interpreter: Interpreter, log: &Path) -> Result<Vec<u8>> {
    let quoted = |path: &OsStr| Ok::<_, super::ReviewError>(quote_str(exact_text(path)?));
    let log = quoted(py_normalize(log).as_os_str())?;
    if interpreter.package_parent.as_os_str().is_empty() {
        let program = quoted(interpreter.python)?;
        let script = format!(
            "#!/bin/sh\nFUNCTIONAL_FAKE_LOG={log} exec {program} {STAND_IN_ARGUMENT} {name} \"$@\"\n"
        );
        return Ok(script.into_bytes());
    }
    let package = quoted(py_normalize(interpreter.package_parent).as_os_str())?;
    let python = quoted(interpreter.python)?;
    let script = format!(
        "#!/bin/sh\nFUNCTIONAL_FAKE_LOG={log} PYTHONPATH={package} PYTHONDONTWRITEBYTECODE=1 exec {python} -P -m \
         controller.sandbox_fakes.{name} \"$@\"\n"
    );
    Ok(script.into_bytes())
}

/// Writes the four scripts with mode 0755.
pub fn write_launchers(
    runtime_root: &Path,
    sandbox_rel: &Path,
    fake_logs: &Path,
    interpreter: Interpreter,
) -> Result<()> {
    for name in FAKE_PROGRAMS {
        let log = py_join(fake_logs, Path::new(&format!("{name}.jsonl")));
        let script = launcher_script(name, interpreter, &log)?;
        let rel = py_join(sandbox_rel, Path::new(&format!("bin/{name}")));
        let path = runtime::write_bytes(runtime_root, rel, &script)?;
        chmod(&path, 0o755)?;
    }
    Ok(())
}

/// The calls that each stand-in logged, for a stop's text only. A log that is a link or no regular
/// file is left out, and so is a line that is no JSON object.
pub fn read_fake_calls(fake_logs: &Path) -> Result<Vec<(&'static str, Vec<Value>)>> {
    let mut calls = Vec::new();
    for name in FAKE_PROGRAMS {
        let path = py_join(fake_logs, Path::new(&format!("{name}.jsonl")));
        let Ok(mut file) = open_regular(&path) else {
            continue;
        };
        let data = read_start(&mut file, MAX_RESULTS_BYTES)?;
        let data = String::from_utf8_lossy(&data);
        let lines = splitlines(&data, false).into_iter();
        let records = lines.filter_map(|line| loads(line).ok());
        let records: Vec<Value> = records.filter(|r| matches!(r, Value::Dict(_))).collect();
        if !records.is_empty() {
            calls.push((name, records));
        }
    }
    Ok(calls)
}
