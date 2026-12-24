//! Port of `workflow_manager/source.py`: pins, release sources and the verified cache. So far
//! only what reading a repository needs.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os;
use workflow_pyvalue::value::Value;

pub const CACHE_ENV: &str = "WORKFLOW_MANAGER_RELEASE_CACHE";

/// An environment to read, as the Python `environ` argument.
pub type Environ<'a> = dyn Fn(&str) -> Option<OsString> + 'a;

/// Whether `text` is one strict `X.Y.Z`.
pub fn is_strict_version(text: &Value) -> bool {
    let Value::Str(text) = text else {
        return false;
    };
    let number = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    text.split('.').count() == 3 && text.split('.').all(number)
}

/// `--release-cache`, else the environment, else the XDG cache directory.
pub fn cache_root(option: Option<&OsStr>, environ: &Environ<'_>) -> Result<PathBuf, WorkflowError> {
    let set = |value: Option<OsString>| value.filter(|v| !v.is_empty());
    let path = |value: OsString| os::py_normalize(Path::new(&value));
    if let Some(option) = set(option.map(OsStr::to_owned)) {
        return Ok(path(option));
    }
    if let Some(named) = set(environ(CACHE_ENV)) {
        return Ok(path(named));
    }
    let under = |base: PathBuf, rest: &str| os::py_join(&base, Path::new(rest));
    if let Some(base) = set(environ("XDG_CACHE_HOME")) {
        return Ok(under(path(base), "workflow-manager/releases"));
    }
    Ok(under(home()?, ".cache/workflow-manager/releases"))
}

/// `Path.home()`: this process's `HOME`, else the password database.
fn home() -> Result<PathBuf, WorkflowError> {
    // An empty `HOME` counts: `home_dir` would ignore it.
    let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
    else {
        let message = "Could not determine home directory.";
        return Err(WorkflowError::builtin("RuntimeError", message));
    };
    let mut home = home.into_os_string().into_vec();
    while home.last() == Some(&b'/') {
        home.pop();
    }
    if home.is_empty() {
        home.push(b'/');
    }
    Ok(os::py_normalize(Path::new(OsStr::from_bytes(&home))))
}
