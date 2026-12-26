//! The settings that the tester is launched under: what its sandbox may write and read, and the
//! links through which a flow writes inside the clone.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    mkdir_parents_exist_ok, oserror, path_text, py_exists, py_join, py_normalize, py_realpath,
    read_bytes,
};
use workflow_core::temp::py_abspath;

use super::{string, unavailable, Result, UNAVAILABLE_ENFORCEMENT};
use crate::runtime::{self, evidence, raw_text, relative_to};
use crate::value::Value;

/// The tester's whole tool set. The sandbox covers shell commands only, so a file tool would run
/// outside it.
pub const TESTER_TOOLS: [&str; 1] = ["Bash"];

/// The entries of a job's Claude home that hold a credential or an account identity.
pub const JOB_HOME_PRIVATE: [&str; 3] = [".credentials.json", ".claude.json", "backups"];

/// `sandbox.filesystem` of the settings.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Filesystem {
    pub allow_write: Vec<OsString>,
    pub deny_write: Vec<OsString>,
    pub deny_read: Vec<OsString>,
}

/// Refuses a write allowance that equals or lies below a denied path, by its text and as the file
/// system resolves it. So the settings mean the same whether an allowance or the denial above it
/// wins. A `ValueError`: such a document is a mistake of the program.
pub fn assert_writes_not_below_denies(filesystem: &Filesystem) -> Result<(), WorkflowError> {
    let absolute = |path: &OsStr| {
        let path = py_abspath(Path::new(path)).map_err(|e| oserror(&e, None, None))?;
        Ok(py_normalize(&path))
    };
    let resolved = |path: &OsStr| py_realpath(Path::new(path));
    let denies = filesystem.deny_write.iter().chain(&filesystem.deny_read);
    let denies: Vec<&OsString> = denies.collect();
    for entry in &filesystem.allow_write {
        let of = |view: &dyn Fn(&OsStr) -> Result<PathBuf, WorkflowError>| {
            let denied = denies.iter().map(|deny| view(deny));
            Ok::<_, WorkflowError>((view(entry)?, denied.collect::<Result<Vec<_>, _>>()?))
        };
        // Both views before the first refusal, as in Python.
        for (allowed, denied) in [of(&absolute)?, of(&resolved)?] {
            for blocked in denied {
                if relative_to(&allowed, &blocked).is_some() {
                    let message = format!(
                        "the write allowance {} equals or lies below the denied path {}",
                        raw_text(Path::new(entry)),
                        path_text(&blocked)
                    );
                    return Err(WorkflowError::builtin("ValueError", message));
                }
            }
        }
    }
    Ok(())
}

/// What the tester may not read: the private entries of its job's Claude home, the operator's whole
/// Claude home and account file, each followed by its resolved form when that differs. The target
/// of a credential file that links out of the operator's home comes last.
pub fn read_denies(
    job_claude_home: &Path,
    operator_home: &Path,
    account_file: &Path,
) -> Result<Vec<OsString>, WorkflowError> {
    let private = JOB_HOME_PRIVATE.map(|name| py_join(job_claude_home, Path::new(name)));
    let shared = [operator_home, account_file].map(py_normalize);
    let mut denied = Vec::new();
    for entry in private.into_iter().chain(shared) {
        let resolved = py_realpath(&entry)?;
        let differs = resolved.as_os_str() != entry.as_os_str();
        denied.push(entry.into_os_string());
        if differs {
            denied.push(resolved.into_os_string());
        }
    }
    let credential = py_realpath(&py_join(operator_home, Path::new(JOB_HOME_PRIVATE[0])))?;
    let home = py_realpath(operator_home)?;
    let below = relative_to(&credential, &home).is_some_and(|rest| !rest.as_os_str().is_empty());
    let credential = credential.into_os_string();
    if !below && !denied.contains(&credential) {
        denied.push(credential);
    }
    Ok(denied)
}

/// The places of a run that its settings name.
#[derive(Clone, Copy, Debug)]
pub struct RunPlaces<'a> {
    pub clone_dir: &'a Path,
    /// Also the working directory of the run: with one above the clone, the CLI's own grant for the
    /// working directory outranks the allowances.
    pub output_dir: &'a Path,
    pub scratch_dirs: &'a [PathBuf],
    /// Holds the external folder of each name of `writable`.
    pub writable_dir: &'a Path,
    pub writable: &'a [String],
    pub deny_read: &'a [OsString],
}

/// The text of a path that a document or a script will name. One that is not UTF-8 is refused:
/// shown in another way, it would name another path.
pub(super) fn exact_text(path: &OsStr) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        let message = format!(
            "the sandbox cannot name the path {}, which is not UTF-8",
            raw_text(Path::new(path))
        );
        unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into()
    })
}

/// The `--settings` document. The sandbox is required, with no way around it, no network and no Unix
/// socket. The clone and its `.git` are denied; every write lands outside the clone.
pub fn tester_settings(run: &RunPlaces) -> Result<Value> {
    let own = |path: &Path| py_normalize(path).into_os_string();
    let external = |name: &String| py_join(run.writable_dir, Path::new(name)).into_os_string();
    let mut allow_write = vec![own(run.output_dir)];
    allow_write.extend(run.scratch_dirs.iter().map(|path| own(path)));
    allow_write.extend(run.writable.iter().map(external));
    let filesystem = Filesystem {
        allow_write,
        deny_write: vec![
            own(run.clone_dir),
            py_join(run.clone_dir, Path::new(".git")).into_os_string(),
        ],
        deny_read: run.deny_read.to_vec(),
    };
    assert_writes_not_below_denies(&filesystem)?;
    let texts = |paths: &[OsString]| {
        let texts = paths.iter().map(|path| Ok(string(exact_text(path)?)));
        Ok::<_, super::ReviewError>(Value::List(texts.collect::<Result<_>>()?))
    };
    let dict = |items| Value::Dict(evidence(items));
    let nothing = || Value::List(Vec::new());
    let filesystem = dict(vec![
        ("allowWrite", texts(&filesystem.allow_write)?),
        ("denyWrite", texts(&filesystem.deny_write)?),
        ("denyRead", texts(&filesystem.deny_read)?),
    ]);
    let network = vec![
        ("allowedDomains", nothing()),
        ("allowUnixSockets", nothing()),
    ];
    let sandbox = dict(vec![
        ("enabled", Value::Bool(true)),
        ("failIfUnavailable", Value::Bool(true)),
        ("allowUnsandboxedCommands", Value::Bool(false)),
        ("autoAllowBashIfSandboxed", Value::Bool(true)),
        ("excludedCommands", nothing()),
        ("filesystem", filesystem),
        ("network", dict(network)),
    ]);
    Ok(dict(vec![("sandbox", sandbox)]))
}

/// Makes the folder `writable_dir/NAME` of each writable location and a link to it in the clone.
pub fn make_writable_links(
    clone: &Path,
    writable_dir: &Path,
    names: &[String],
) -> Result<(), WorkflowError> {
    for name in names {
        let target = py_join(writable_dir, Path::new(name));
        mkdir_parents_exist_ok(&target)?;
        let link = py_join(clone, Path::new(name));
        symlink(&target, &link).map_err(|e| oserror(&e, Some(&target), Some(&link)))?;
    }
    Ok(())
}

/// Adds a line for each link to `info/exclude` of the clone's Git folder, so that `git status` stays
/// empty. `git_dir_rel` is relative to the runtime root.
pub fn exclude_writable_links(
    runtime_root: &Path,
    git_dir_rel: &OsStr,
    names: &[String],
) -> Result<()> {
    let rel = py_join(Path::new(git_dir_rel), Path::new("info/exclude"));
    let exclude = py_join(runtime_root, &rel);
    let mut lines = if py_exists(&exclude) {
        read_bytes(&exclude).map_err(|e| e.exception(&exclude))?
    } else {
        Vec::new()
    };
    if !lines.is_empty() && !lines.ends_with(b"\n") {
        lines.push(b'\n');
    }
    for name in names {
        lines.extend(format!("/{name}\n").bytes());
    }
    runtime::write_bytes(runtime_root, rel, &lines)?;
    Ok(())
}

/// The launch flags for the closed tool set and the settings. A prompt is never answered.
pub fn tester_flags(settings_path: &Path) -> Vec<OsString> {
    let tools = TESTER_TOOLS.join(",");
    let mut flags: Vec<OsString> = [
        "--tools",
        &tools,
        "--allowedTools",
        &tools,
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--settings",
    ]
    .map(OsString::from)
    .into();
    flags.push(py_normalize(settings_path).into_os_string());
    flags
}
