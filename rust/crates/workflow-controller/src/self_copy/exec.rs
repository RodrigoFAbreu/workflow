//! The start of a copy in the place of this process, and why it can fail.

use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use workflow_core::pyfmt::os::path_text;
use workflow_core::sys_access::{close_on_exec, inherited_files, keep_over_exec};
use workflow_platform::process::{coerced_ctype, keep_open_files, Interrupted, Interrupts};

use super::{text, Copy, Result};
use crate::identity::{snapshot_error, EXEC_HANDOFF_ENV, SOURCE_KIND_BINARY};
use crate::runtime::{evidence, Raised};
use crate::value::{dumps, Value};

const EACCES: i32 = 13;
const ETXTBSY: i32 = 26;
/// How often a start is tried again while some process still has the new file open for writing: a
/// child of another thread, between its fork and its exec.
const BUSY_RETRIES: u32 = 40;
const BUSY_PAUSE: Duration = Duration::from_millis(50);

/// The files that the caller of this process left open for it, a lock for example.
static INHERITED: OnceLock<Vec<RawFd>> = OnceLock::new();

/// Keeps every open file but the standard streams from the programs that this process starts. The copy
/// that it becomes gets those of the caller: it is the same command. A `main` calls it once, before it
/// opens a file.
pub fn keep_files_for_the_copy() -> io::Result<()> {
    let inherited = inherited_files()?;
    INHERITED.get_or_init(|| inherited);
    keep_open_files()
}

/// Why [`start`] returned.
#[derive(Debug)]
pub enum NotStarted {
    Raised(Raised),
    Interrupted,
}

impl From<Interrupted> for NotStarted {
    fn from(_: Interrupted) -> Self {
        NotStarted::Interrupted
    }
}

/// `_reexec`: this process becomes `copy` with `args`. The environment gains [`EXEC_HANDOFF_ENV`]
/// and the `LC_CTYPE` that Python sets for itself in the C locale, and is otherwise this one. The open
/// files of the caller stay open in it.
pub fn start(
    copy: &Copy,
    runtime_root: &Path,
    args: &[OsString],
    exec_depth: i64,
    interrupts: &Interrupts,
) -> Result<Infallible, NotStarted> {
    let handoff = Value::Dict(evidence(vec![
        ("exec_depth", Value::int(exec_depth)),
        ("source_kind", text(SOURCE_KIND_BINARY)),
        ("source_commit", copy.source_commit.clone()),
        ("tree_digest", text(&copy.digest)),
        ("origin_source_root", text(&copy.origin)),
    ]));
    let handoff = dumps(&handoff).map_err(|error| NotStarted::Raised(error.into()))?;
    let mut command = Command::new(&copy.program);
    command.args(args).env(EXEC_HANDOFF_ENV, handoff);
    if let Some(value) = coerced_ctype(|name| std::env::var_os(name)) {
        command.env("LC_CTYPE", value);
    }
    let mut retries = 0;
    let error = loop {
        interrupts.check()?;
        let error = become_program(&mut command);
        if error.raw_os_error() != Some(ETXTBSY) || retries == BUSY_RETRIES {
            break error;
        }
        retries += 1;
        interrupts.sleep(BUSY_PAUSE)?;
    };
    Err(NotStarted::Raised(refused_start(
        copy,
        runtime_root,
        &error,
    )))
}

/// The `exec` with the files of the caller, which are kept from other programs again when it fails.
fn become_program(command: &mut Command) -> io::Error {
    let inherited = INHERITED.get().map_or(&[][..], Vec::as_slice);
    let for_each =
        |change: fn(RawFd) -> io::Result<()>| inherited.iter().try_for_each(|fd| change(*fd));
    let error = match for_each(keep_over_exec) {
        Ok(()) => command.exec(),
        Err(error) => error,
    };
    match for_each(close_on_exec) {
        Ok(()) => error,
        Err(error) => error,
    }
}

fn refused_start(copy: &Copy, runtime_root: &Path, error: &io::Error) -> Raised {
    let denied = error.raw_os_error() == Some(EACCES);
    let mount = denied.then(|| noexec_mount(&copy.program)).flatten();
    let shown = path_text(&copy.program);
    let root = path_text(runtime_root);
    let message = match &mount {
        Some(mount) => format!(
            "the runtime root at {root} is on a file system that runs no programs ({} is mounted \
             noexec), so the Controller's copy there cannot start -- give another place with \
             --runtime-dir",
            path_text(mount)
        ),
        None => format!("the Controller's copy at {shown} could not be started: {error}"),
    };
    let mount = mount.map_or(Value::None, |mount| text(path_text(&mount)));
    let items = vec![
        ("raised_by", text("reexec")),
        ("path", text(shown)),
        ("runtime_root", text(root)),
        ("noexec_mount", mount),
        ("os_error", text(error.to_string())),
    ];
    snapshot_error(message, items)
}

/// The mount that holds `path`, when it is mounted `noexec`.
fn noexec_mount(path: &Path) -> Option<PathBuf> {
    noexec_mount_in(&std::fs::read("/proc/self/mountinfo").ok()?, path)
}

fn noexec_mount_in(mounts: &[u8], path: &Path) -> Option<PathBuf> {
    let mut holds: Option<(PathBuf, bool)> = None;
    for line in mounts.split(|byte| *byte == b'\n') {
        let mut fields = line.split(|byte| *byte == b' ').skip(4);
        let (Some(point), Some(options)) = (fields.next(), fields.next()) else {
            continue;
        };
        let point = PathBuf::from(OsStr::from_bytes(&unescaped(point)));
        let is_nearer = holds
            .as_ref()
            .is_none_or(|(held, _)| point.starts_with(held));
        if path.starts_with(&point) && is_nearer {
            // A later mount on the same point covers the earlier one.
            let noexec = options.split(|byte| *byte == b',').any(|o| o == b"noexec");
            holds = Some((point, noexec));
        }
    }
    holds.filter(|(_, noexec)| *noexec).map(|(point, _)| point)
}

/// A path of `/proc`, where blanks, line ends and backslashes are `\` and three octal digits.
fn unescaped(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut at = 0;
    while at < field.len() {
        let digits = field.get(at + 1..at + 4).filter(|_| field[at] == b'\\');
        let code = digits
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        out.push(code.unwrap_or(field[at]));
        at += if code.is_some() { 4 } else { 1 };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mount_nearest_to_the_program_counts() {
        let mounts = b"22 1 8:1 / / rw,relatime - ext4 /dev/a rw\n\
            30 22 0:30 / /data rw,noexec - tmpfs tmpfs rw\n\
            31 30 0:31 / /data/with\\040blank rw,nosuid,noexec - tmpfs tmpfs rw\n\
            32 30 0:32 / /data/runs rw - tmpfs tmpfs rw\n\
            33 22 0:33 / /covered rw,noexec - tmpfs tmpfs rw\n\
            34 33 0:34 / /covered rw - tmpfs tmpfs rw\n";
        let find = |path: &str| noexec_mount_in(mounts, Path::new(path));
        assert_eq!(find("/data/x/program"), Some("/data".into()));
        let blank = "/data/with blank";
        assert_eq!(find(&format!("{blank}/x")), Some(blank.into()));
        for runs in ["/data/runs/x", "/database/x", "/covered/x", "/x"] {
            assert_eq!(find(runs), None, "{runs}");
        }
    }
}
