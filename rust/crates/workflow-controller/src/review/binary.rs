//! Where the program of a harness and its interpreter are.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{oserror, py_is_file, py_normalize, py_parent, py_realpath};
use workflow_core::pyfmt::{py_repr_str, py_split_ws};
use workflow_core::sys_access::executable;
use workflow_core::temp::py_abspath;

use super::{refuse, Result};
use crate::gitrepo::target::{left_out, target, which};
use crate::value::Value;

/// The directory of the interpreter that a script's `#!` line names, or `None`.
pub fn interpreter_dir(binary: &Path) -> Option<PathBuf> {
    // Unlike the kernel, `resolve()` accepts `missing/../bin/program`.
    let file = std::fs::File::open(py_realpath(binary).ok()?).ok()?;
    let mut first = Vec::new();
    BufReader::new(file.take(512))
        .read_until(b'\n', &mut first)
        .ok()?;
    let first = String::from_utf8_lossy(&first);
    let parts = py_split_ws(first.strip_prefix("#!")?);
    let interpreter = *parts.first()?;
    if interpreter.ends_with("/env") && parts.len() > 1 {
        // It is looked up on the `PATH` made from the binary's own directory.
        return None;
    }
    Some(py_parent(&py_normalize(Path::new(interpreter))))
}

/// The path of the configured binary: a path as given, or a name looked up on `PATH` as
/// [`which`] does. A symlink is not resolved, because its directory also holds the interpreter.
pub fn resolve_binary(name: &str) -> Result<PathBuf> {
    let candidate = py_normalize(Path::new(name));
    let resolved = if name.contains('/') {
        py_abspath(&candidate).map_err(|e| oserror(&e, None, None))?
    } else {
        which(name)?.map_or(candidate, |found| py_normalize(Path::new(&found)))
    };
    if !py_is_file(&resolved) || !executable(&resolved)? {
        let left_out = left_out(name, &target())?;
        let shown = py_repr_str(name);
        let message = format!("the reviewer binary {shown} cannot be resolved{left_out}");
        let evidence = vec![
            ("check", Value::Str("binary".into())),
            ("entry", Value::Str(name.into())),
        ];
        return Err(refuse(message, evidence));
    }
    Ok(resolved)
}
