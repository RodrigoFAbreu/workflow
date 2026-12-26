//! The scratch `TMPDIR` of a tester. Claude puts Unix sockets in it, whose paths have a limit that
//! the runtime folder is too deep for, so it lies outside the sandbox's folder, which records it.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{
    path_text, py_is_dir, py_join, py_normalize, py_parent, read_bytes, str_units, strerror,
    units_path,
};
use workflow_core::pyfmt::py_strip;
use workflow_core::temp::make_dir_in;

use super::sandbox::sandbox_rel;
use super::{unavailable, Result, UNAVAILABLE_ENFORCEMENT};
use crate::runtime::{self, name_of};

/// The longer name of Claude's two sockets: `claude-socks-<16 hex>.sock`.
pub const SOCKET_NAME_LENGTH: usize = "claude-socks-".len() + 16 + ".sock".len();
/// How long the path of a Unix socket may be, in bytes.
pub const SOCKET_PATH_LIMIT: usize = 107;
pub const TMP_PREFIX: &str = "wcf-";
/// The file of the sandbox's folder that names the scratch folder.
pub const TMP_RECORD: &str = "TMPDIR";

/// Where the scratch folder may be made: `$XDG_RUNTIME_DIR` when it is an absolute path of a folder,
/// then `/tmp`.
pub fn short_tmp_roots() -> Vec<PathBuf> {
    let own = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let own = own.filter(|root| root.is_absolute() && py_is_dir(root));
    let own = own.map(|root| py_normalize(&root));
    own.into_iter().chain([PathBuf::from("/tmp")]).collect()
}

/// The length in bytes of the longest path of a socket in `tmp`.
pub fn longest_socket_path(tmp: &Path) -> usize {
    py_normalize(tmp).as_os_str().len() + 1 + SOCKET_NAME_LENGTH
}

/// Makes a folder of mode 0700 in the first of `roots` where the sockets fit. A refusal names the
/// `purpose`.
pub(crate) fn short_dir(prefix: &str, purpose: &str, roots: &[PathBuf]) -> Result<PathBuf> {
    let mut problems = Vec::new();
    for root in roots {
        let shown = path_text(root);
        let tmp = match make_dir_in(root, prefix) {
            Ok(tmp) => tmp,
            Err(error) => {
                let problem = error.raw_os_error().map(strerror);
                let problem = problem.unwrap_or_else(|| error.to_string());
                problems.push(format!("{shown}: {problem}"));
                continue;
            }
        };
        let length = longest_socket_path(&tmp);
        if length <= SOCKET_PATH_LIMIT {
            return Ok(tmp);
        }
        runtime::remove_tree(root, name_of(&tmp), &[])?;
        problems.push(format!("{shown}: a socket path would be {length} bytes"));
    }
    let message = format!(
        "no short folder for {purpose}: Claude's bridge sockets need a path of at most \
         {SOCKET_PATH_LIMIT} bytes ({})",
        problems.join("; ")
    );
    Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into())
}

/// Makes the scratch folder of a tester with [`short_dir`], and records it in the sandbox's folder.
pub fn make_short_tmp(runtime_root: &Path, job_id: &str, roots: &[PathBuf]) -> Result<PathBuf> {
    let tmp = short_dir(TMP_PREFIX, "the tester's TMPDIR", roots)?;
    let record = sandbox_rel(OsStr::new(job_id), &[TMP_RECORD]);
    if let Err(error) = runtime::write_bytes(runtime_root, record, tmp.as_os_str().as_bytes()) {
        runtime::remove_tree(&py_parent(&tmp), name_of(&tmp), &[])?;
        return Err(error.into());
    }
    Ok(tmp)
}

/// `os.fsdecode(record).strip()`
fn recorded_path(record: &[u8]) -> PathBuf {
    let units = str_units(record);
    let is_space = |unit: &u32| {
        char::from_u32(*unit).is_some_and(|c| py_strip(c.encode_utf8(&mut [0; 4])).is_empty())
    };
    let start = units.iter().take_while(|unit| is_space(unit)).count();
    let end = units[start..]
        .iter()
        .rev()
        .take_while(|unit| is_space(unit))
        .count();
    py_normalize(&units_path(&units[start..units.len() - end]))
}

/// Removes the scratch folder that the sandbox's folder `base` records, and nothing else: the record
/// must name a `wcf-` folder by an absolute path.
pub fn remove_short_tmp(base: &Path) -> Result<()> {
    let Ok(record) = read_bytes(&py_join(base, Path::new(TMP_RECORD))) else {
        return Ok(());
    };
    let recorded = recorded_path(&record);
    let name = name_of(&recorded);
    let parent = py_parent(&recorded);
    if recorded.is_absolute()
        && name.as_bytes().starts_with(TMP_PREFIX.as_bytes())
        && parent != recorded
    {
        runtime::remove_tree(&parent, name, &[])?;
    }
    Ok(())
}
