//! Port of `controller/sandbox_fakes`: what stands in the sandboxes in the place of `gh`, `claude`,
//! `codex` and `ssh`. It logs its call, says that it refuses, and starts nothing.
//!
//! It is this program itself, started with a hidden first argument by the scripts of
//! [`crate::functional_review`].

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use workflow_core::pyfmt::os::path_text;

use crate::functional_review::FAKE_PROGRAMS;
use crate::runtime::evidence;
use crate::value::{dumps_with, DumpOptions, Value};

/// The hidden argument; the name of the program and the arguments of the call follow it.
pub const STAND_IN_ARGUMENT: &str = "--internal-stand-in";

/// How each stand-in says that it refuses, after its name.
pub(crate) const REFUSAL: &str = "not available in the functional tester's sandbox";

/// The variable with the path of the log.
const LOG: &str = "FUNCTIONAL_FAKE_LOG";
/// The shell's exit code for a program that it does not find.
const NOT_FOUND: i32 = 127;

/// Become a stand-in if this process was started as one; otherwise return.
pub fn start_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|first| first != STAND_IN_ARGUMENT) {
        return;
    }
    let Some(name) = args.next() else {
        return;
    };
    let Some(name) = FAKE_PROGRAMS.into_iter().find(|known| name == *known) else {
        return;
    };
    let args: Vec<OsString> = args.collect();
    log_call(name, &args);
    let line = format!(
        "{name}: {REFUSAL} (a stand-in that refuses and \
         logs; there is no network, no real GitHub, no real claude, codex or ssh)\n"
    );
    let _ = std::io::stderr().write_all(line.as_bytes());
    std::process::exit(NOT_FOUND);
}

/// One line in one write. A log that cannot be written changes nothing for the caller.
fn log_call(name: &str, args: &[OsString]) {
    let Some(log) = std::env::var_os(LOG).filter(|log| !log.is_empty()) else {
        return;
    };
    let text = |text: &Path| Value::Str(path_text(text));
    let args = args.iter().map(|arg| match arg.to_str() {
        Some(arg) => Value::Str(arg.to_owned()),
        None => text(Path::new(arg)),
    });
    let cwd = std::env::current_dir().unwrap_or_default();
    let call = Value::Dict(evidence(vec![
        ("name", Value::Str(name.to_owned())),
        ("argv", Value::List(args.collect())),
        ("cwd", text(&cwd)),
    ]));
    let Ok(line) = dumps_with(&call, &DumpOptions::SORTED) else {
        return;
    };
    let mut options = OpenOptions::new();
    let file = options.append(true).create(true).mode(0o600).open(log);
    if let Ok(mut file) = file {
        let _ = file.write_all((line + "\n").as_bytes());
    }
}
