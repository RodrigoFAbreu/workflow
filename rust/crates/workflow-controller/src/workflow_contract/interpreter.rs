//! The Python that runs a target's Workflow scripts (D-032). Python's Controller uses its own
//! interpreter; this one is a program without one, so it takes the `python3` on `PATH`.
//!
//! An entry of `PATH` that is relative or lies in the target is skipped: the target must not
//! choose what runs its scripts.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use workflow_core::pyfmt::os::path_text;
use workflow_core::sys_access;
use workflow_platform::process::{leads_into, Input, Interrupts, Place};

use super::{execute, last_line, text, Context, QueryError, Res, Unfinished};
use crate::gitrepo::environ;
use crate::gitrepo::target::folders_with_target;

/// The oldest Python that the Controller supports.
const OLDEST: (u32, u32) = (3, 12);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// The version, then the path of the interpreter itself, as `sys.executable` names it.
const PROBE: &str = "import os, sys\n\
    sys.stdout.write('%d %d\\n' % sys.version_info[:2])\n\
    sys.stdout.flush()\n\
    sys.stdout.buffer.write(os.fsencode(sys.executable or ''))";

/// `sys.executable` for each `python3` that this process has asked.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, PathBuf>>> = LazyLock::new(Mutex::default);

/// The interpreter for a run in `root`, or the refusal of the run.
pub(super) fn find(root: &Path, context: &Context, interrupts: &Interrupts) -> Res<PathBuf> {
    let refused = |problem: String| -> QueryError {
        let message = format!("{} was not run: {problem}", context.query());
        let more = vec![("error", text(problem))];
        context
            .error(message, "query_python_unavailable", more)
            .into()
    };
    let needed = format!("Python {}.{} or later is required", OLDEST.0, OLDEST.1);
    let target = folders_with_target(root);
    let Some(candidate) = first_python(&target) else {
        return Err(refused(format!(
            "PATH has no python3 outside the target; {needed}"
        )));
    };
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    // Another target may hold the program that an earlier one could use.
    let earlier = known().get(&candidate).cloned();
    if let Some(executable) = earlier.filter(|executable| usable(executable, &target)) {
        return Ok(executable);
    }
    let shown = path_text(&candidate);
    let argv: [OsString; 4] = [
        candidate.clone().into(),
        "-I".into(),
        "-c".into(),
        PROBE.into(),
    ];
    let place = Place::TerminalGroup;
    let answer = execute(
        &argv,
        Some(Path::new("/")),
        &environ(),
        Input::Null,
        PROBE_TIMEOUT,
        place,
        interrupts,
    );
    let answer = answer.map_err(|error| match error {
        Unfinished::Interrupted => QueryError::Interrupted,
        Unfinished::TimedOut(_) => refused(format!("{shown} gave no version in time; {needed}")),
        Unfinished::NotStarted(e) => {
            let problem = e.message();
            refused(format!("{shown} cannot be started: {problem}; {needed}"))
        }
    })?;
    let parsed = (answer.returncode == 0).then(|| parse(&answer.stdout));
    let Some((version, executable)) = parsed.flatten() else {
        let said = last_line(&answer.stderr);
        return Err(refused(format!(
            "{shown} gave no version ({said}); {needed}"
        )));
    };
    if version < OLDEST {
        let (major, minor) = version;
        return Err(refused(format!(
            "{shown} is Python {major}.{minor}; {needed}"
        )));
    }
    if !usable(&executable, &target) {
        let named = path_text(&executable);
        return Err(refused(format!(
            "{shown} names {named:?} as its program, which cannot be used"
        )));
    }
    known().insert(candidate, executable.clone());
    Ok(executable)
}

/// The first usable `python3` on `PATH`, outside the folders of the `target`.
pub(crate) fn first_python(target: &[PathBuf]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/bin:/usr/bin".into());
    first_on(&path, target)
}

fn first_on(path: &OsStr, target: &[PathBuf]) -> Option<PathBuf> {
    let folders = path.as_bytes().split(|b| *b == b':');
    folders
        .map(|folder| Path::new(OsStr::from_bytes(folder)).join("python3"))
        .find(|file| usable(file, target))
}

/// An absolute path of an executable file outside the target. Both the folder and the file it
/// leads to count, so a virtual environment of the target is not used either.
fn usable(file: &Path, target: &[PathBuf]) -> bool {
    file.is_absolute()
        && file.is_file()
        && sys_access::executable(file).unwrap_or(false)
        && !leads_into(file, target)
        && file
            .parent()
            .is_some_and(|folder| !leads_into(folder, target))
}

fn parse(answer: &[u8]) -> Option<((u32, u32), PathBuf)> {
    let end = answer.iter().position(|b| *b == b'\n')?;
    let (major, minor) = std::str::from_utf8(&answer[..end]).ok()?.split_once(' ')?;
    let executable = PathBuf::from(OsStr::from_bytes(&answer[end + 1..]));
    Some(((major.parse().ok()?, minor.parse().ok()?), executable))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    #[test]
    fn the_first_python_is_absolute_and_outside_the_target() {
        let folder = workflow_core::temp::make_dir_in(Path::new("/tmp"), "wci-").unwrap();
        let at = |name: &str| folder.join(name);
        let make = |name: &str, mode: u32| {
            std::fs::create_dir_all(at(name)).unwrap();
            let file = at(name).join("python3");
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        make("target/bin", 0o755);
        make("outside", 0o755);
        make("text", 0o644);
        std::fs::create_dir(at("leads")).unwrap();
        symlink(at("target/bin/python3"), at("leads/python3")).unwrap();
        symlink(at("target/bin"), at("folder")).unwrap();
        // A link in the target to a program outside it.
        std::fs::create_dir(at("target/venv")).unwrap();
        symlink(at("outside/python3"), at("target/venv/python3")).unwrap();

        let target = [at("target")];
        let first = |names: &[&str], root: &[PathBuf]| {
            let names = names.iter().map(|name| match name.strip_prefix('=') {
                Some(relative) => relative.into(),
                None => at(name).into_os_string(),
            });
            first_on(&names.collect::<Vec<_>>().join(OsStr::new(":")), root)
        };
        let outside = Some(at("outside/python3"));
        for skipped in [
            "target/bin",
            "target/venv",
            "leads",
            "folder",
            "text",
            "none",
            "=target/bin",
            "=",
            "=.",
        ] {
            assert_eq!(first(&[skipped], &target), None, "{skipped}");
            assert_eq!(first(&[skipped, "outside"], &target), outside);
        }
        let own = Some(at("target/bin/python3"));
        assert_eq!(
            first(&["=target/bin", "text", "target/bin", "outside"], &[]),
            own
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
