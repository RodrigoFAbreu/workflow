//! Port of `workflow_manager/retention_unattended.py`: the unattended retention run.
//!
//! [`open_audit`] opens the audit file, to which every step adds one line. It lies outside the
//! repository and outside the engine's archive store. [`Run`] is what the run has come to, for
//! its exit status and its JSON document; the command itself is in `cli`.

use std::cell::Cell;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    is_exists, oserror, path_text, py_exists, py_join, py_normalize, py_parent, py_realpath,
    strerror, ELOOP, O_NOFOLLOW,
};
use workflow_core::sys_access::user_id;
use workflow_pyvalue::value::{DumpOptions, Value};

use crate::pyops::shell_quoted;
use crate::retention::{number_of, PROGRAM};
use crate::retention_alert_json::dumps_naming;
use crate::retention_cleanup::Plan;
use crate::retention_policy::{Refusal, ARCHIVE_ROOT};
use crate::retention_prune::{self as prune, PruneResult};
use crate::retention_run::{self as run, ObserverError, Report, Verdict};
use crate::source::home;

pub const SCHEMA_VERSION: u32 = 1;
pub const KIND: &str = "retention_cleanup_run";
const AUDIT_NAME: &str = "retention-audit.jsonl";
const STATE_DIR_NAME: &str = "workflow-manager";
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

// x86_64 Linux values, like `O_NOFOLLOW`.
const O_NONBLOCK: i32 = 0o4000;
const ENXIO: i32 = 6;
const EISDIR: i32 = 21;

/// The argument checks, before anything is read.
pub fn argument_refusal(
    target: &Path,
    confirm: Option<&str>,
    unattended: bool,
    json: bool,
) -> Option<Refusal> {
    let target = shell_quoted(&path_text(target));
    let again = format!("{PROGRAM} retention-cleanup {target}");
    let (cause, step) = if unattended && confirm.is_some() {
        (
            "retention cleanup: --confirm and --unattended cannot be combined (the per-plan \
             sentence and the adopted unattended policy are two authorities)",
            format!("run {again} --unattended alone, or {again} --confirm \"...\" alone"),
        )
    } else if json && !unattended {
        (
            "retention cleanup: --json is for the unattended run",
            format!("add --unattended, or run {again} without --json"),
        )
    } else {
        return None;
    };
    Some(Refusal {
        cause: cause.to_owned(),
        step,
    })
}

// ---------------------------------------------------------------------------
// Where the audit file is
// ---------------------------------------------------------------------------

/// The two variables that place the audit file and the archive store.
#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub xdg_state_home: Option<OsString>,
    pub home: Option<OsString>,
}

impl Environment {
    pub fn of_process() -> Environment {
        Environment {
            xdg_state_home: std::env::var_os("XDG_STATE_HOME"),
            home: std::env::var_os("HOME"),
        }
    }

    /// `environ.get("HOME") or str(Path.home())`
    fn home(&self) -> Result<PathBuf, WorkflowError> {
        match self.home.as_ref().filter(|home| !home.is_empty()) {
            Some(home) => Ok(py_normalize(Path::new(home))),
            None => home(self.home.clone()),
        }
    }

    /// `$XDG_STATE_HOME` when it is an absolute path, else `~/.local/state`.
    fn state_base(&self) -> Result<PathBuf, WorkflowError> {
        let set = self.xdg_state_home.as_deref().map(Path::new);
        match set.filter(|path| path.is_absolute()) {
            Some(path) => Ok(py_normalize(path)),
            None => Ok(py_join(&self.home()?, Path::new(".local/state"))),
        }
    }

    pub fn audit_path(&self) -> Result<PathBuf, WorkflowError> {
        let own = Path::new(STATE_DIR_NAME).join(AUDIT_NAME);
        Ok(py_join(&self.state_base()?, &own))
    }

    /// The engine's own default archive store.
    pub fn archive_store(&self) -> Result<PathBuf, WorkflowError> {
        let below = ARCHIVE_ROOT.strip_prefix("~/").unwrap_or(ARCHIVE_ROOT);
        Ok(py_join(&self.home()?, Path::new(below)))
    }
}

/// Whether the real path `path` is `root` or below it.
fn inside(path: &Path, root: &Path) -> bool {
    let (path, mut root) = (path.as_os_str().as_bytes(), root.as_os_str().as_bytes());
    if path == root {
        return true;
    }
    while let Some(shorter) = root.strip_suffix(b"/") {
        root = shorter;
    }
    path.strip_prefix(root)
        .is_some_and(|rest| rest.first() == Some(&b'/'))
}

// ---------------------------------------------------------------------------
// The audit file
// ---------------------------------------------------------------------------

/// Why there is no audit file, before the run does anything.
#[derive(Clone, Debug, PartialEq)]
pub enum OpenError {
    Refusal(Refusal),
    /// An exception that Python does not handle here either.
    Python(WorkflowError),
}

impl From<WorkflowError> for OpenError {
    fn from(error: WorkflowError) -> OpenError {
        OpenError::Python(error)
    }
}

/// One attempt to write.
pub type WriteOnce<'a> = &'a dyn Fn(&File, &[u8]) -> io::Result<usize>;

/// What the audit lines take from outside.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    pub clock: &'a dyn Clock,
    pub run_id: &'a str,
    pub write: WriteOnce<'a>,
}

/// One `write(2)`.
pub fn write_once(mut file: &File, data: &[u8]) -> io::Result<usize> {
    file.write(data)
}

/// The step that an audit line names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Preflight,
    Plan,
    Cleanup(run::Step),
    Prune(prune::Step),
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Preflight => "preflight",
            Step::Plan => "plan",
            Step::Cleanup(step) => step.as_str(),
            Step::Prune(step) => step.as_str(),
        }
    }
}

/// The fields of a line that a step may leave out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Details<'a> {
    pub policy_digest: Option<&'a str>,
    pub plan_digest: Option<&'a str>,
    pub item_id: Option<&'a str>,
    pub engine_code: Option<&'a str>,
    pub error: Option<&'a str>,
}

/// An open audit file. It is only ever appended to.
pub struct Audit<'a> {
    file: File,
    path: PathBuf,
    /// The repository's real path.
    repository: PathBuf,
    sources: Sources<'a>,
    lines: Cell<u64>,
}

/// Whether a file or folder of this owner and mode is the user's own, and nobody else can write
/// to it.
fn acceptable(owner: u32, mode: u32, user: u32) -> bool {
    owner == user && mode & 0o022 == 0
}

/// `exc.strerror or exc`
fn reason(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(errno) => strerror(errno),
        None => error.to_string(),
    }
}

/// Create `folder` and its missing parents, each 0700. An existing one is not looked at.
fn make_folders(folder: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut probe = folder.to_owned();
    while !py_exists(&probe) {
        let parent = py_parent(&probe);
        if parent == probe {
            break;
        }
        missing.push(std::mem::replace(&mut probe, parent));
    }
    for made in missing.iter().rev() {
        match DirBuilder::new().mode(DIR_MODE).create(made) {
            Ok(()) => {}
            Err(error) if is_exists(&error) => continue,
            Err(error) => return Err(error),
        }
        // Whatever the umask.
        fs::set_permissions(made, Permissions::from_mode(DIR_MODE))?;
    }
    Ok(())
}

/// Open the audit file for appending. Its folder and the file itself are made when there are
/// none, and nothing that exists is changed.
pub fn open_audit<'a>(
    repository: &Path,
    environment: &Environment,
    sources: Sources<'a>,
) -> Result<Audit<'a>, OpenError> {
    let path = environment.audit_path()?;
    let folder = py_parent(&path);
    let (shown, shown_folder) = (path_text(&path), path_text(&folder));
    let refuse = |why: &str, step: String| {
        OpenError::Refusal(Refusal {
            cause: format!("the audit file cannot be written: {why} ({shown})"),
            step,
        })
    };
    let store = environment.archive_store()?;
    let real = py_join(&py_realpath(&folder)?, Path::new(AUDIT_NAME));
    for (label, root) in [
        ("the repository", repository),
        ("the archive store", &store),
    ] {
        if inside(&real, &py_realpath(root)?) {
            let step = "set XDG_STATE_HOME to a private directory outside the repository and the \
                        archive store";
            return Err(refuse(&format!("it is inside {label}"), step.to_owned()));
        }
    }
    let user = user_id();

    let found = make_folders(&folder).and_then(|()| fs::metadata(&folder));
    let found = found.map_err(|error| {
        refuse(
            &format!(
                "its directory cannot be created or read: {}",
                reason(&error)
            ),
            format!("make {shown_folder} a directory you own and can write"),
        )
    })?;
    if !found.is_dir() {
        let step = format!("remove {shown_folder} and run again");
        return Err(refuse("its directory is not a directory", step));
    }
    if !acceptable(found.uid(), found.mode(), user) {
        return Err(refuse(
            "its directory is not owned by you or is group- or world-writable",
            format!("run: chmod go-w {shown_folder} (it must be yours)"),
        ));
    }

    let mut options = OpenOptions::new();
    options.append(true).mode(FILE_MODE);
    let created = options
        .clone()
        .create_new(true)
        .custom_flags(O_NOFOLLOW)
        .open(&path);
    let (opened, created) = match created {
        // Without a wait, so that a FIFO nobody reads is an error.
        Err(error) if is_exists(&error) => {
            let flags = O_NOFOLLOW | O_NONBLOCK;
            (options.custom_flags(flags).open(&path), false)
        }
        opened => (opened, true),
    };
    let file = opened.map_err(|error| {
        let why = match error.raw_os_error() {
            Some(ELOOP) => "it is a link".to_owned(),
            Some(EISDIR) => "it is a directory".to_owned(),
            Some(ENXIO) => "it is not a regular file".to_owned(),
            _ => format!("it cannot be opened: {}", reason(&error)),
        };
        refuse(&why, format!("fix or remove {shown} and run again"))
    })?;
    let raised = |error: io::Error| oserror(&error, None, None);
    if created {
        // Whatever the umask.
        file.set_permissions(Permissions::from_mode(FILE_MODE))
            .map_err(raised)?;
    }
    let found = file.metadata().map_err(raised)?;
    if !found.is_file() {
        let step = format!("remove {shown} and run again");
        return Err(refuse("it is not a regular file", step));
    }
    if !acceptable(found.uid(), found.mode(), user) {
        return Err(refuse(
            "it is not owned by you or is group- or world-writable",
            format!("run: chmod go-w {shown} (it must be yours)"),
        ));
    }
    Ok(Audit {
        file,
        path,
        repository: py_realpath(repository)?,
        sources,
        lines: Cell::new(0),
    })
}

fn text(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn optional(given: Option<&str>) -> Value {
    given.map_or(Value::None, text)
}

fn number(number: impl ToString) -> Value {
    Value::Int(number.to_string())
}

fn dict<const N: usize>(items: [(&str, Value); N]) -> Value {
    let owned = items.into_iter().map(|(key, item)| (key.to_owned(), item));
    Value::Dict(owned.collect())
}

impl Audit<'_> {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The lines written.
    pub fn lines(&self) -> u64 {
        self.lines.get()
    }

    /// JSON on which a path of this file may stand.
    fn json(&self, value: Value, options: &DumpOptions) -> Result<String, WorkflowError> {
        dumps_naming(value, &[&self.path, &self.repository], options)
    }

    /// Append one line with one write: a rest is never written after it.
    pub fn line(&self, step: Step, result: Verdict, details: Details) -> Result<(), ObserverError> {
        const COMPACT: DumpOptions = DumpOptions {
            compact: true,
            ..DumpOptions::DEFAULT
        };
        let failed = |why: String| ObserverError {
            cause: format!("the audit file cannot be written: {why}"),
            step: Some(format!(
                "inspect {} (free space, permissions) and run again",
                path_text(&self.path)
            )),
        };
        let record = dict([
            ("schema_version", number(SCHEMA_VERSION)),
            ("time", text(&self.sources.clock.utc_now_stamp())),
            ("run_id", text(self.sources.run_id)),
            ("repository", text(&path_text(&self.repository))),
            ("policy_digest", optional(details.policy_digest)),
            ("plan_digest", optional(details.plan_digest)),
            ("item_id", optional(details.item_id)),
            ("step", text(step.as_str())),
            ("engine_code", optional(details.engine_code)),
            ("result", text(result.as_str())),
            ("error", optional(details.error)),
        ]);
        let line = self.json(record, &COMPACT);
        let line = line.map_err(|error| failed(error.to_string()))? + "\n";
        let written = loop {
            match (self.sources.write)(&self.file, line.as_bytes()) {
                // Nothing was written: Python's `os.write` tries again too.
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                done => break done,
            }
        };
        let written = written.map_err(|error| failed(reason(&error)))?;
        if written != line.len() {
            let size = line.len();
            return Err(failed(format!("a short write ({written} of {size} bytes)")));
        }
        self.lines.set(self.lines.get() + 1);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// What a run has come to
// ---------------------------------------------------------------------------

/// A step of the cleanup, for the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    pub item_id: String,
    pub step: run::Step,
    pub result: Verdict,
    pub engine_code: Option<String>,
    pub error: Option<String>,
}

impl Recorded {
    pub fn of(event: &run::Event) -> Recorded {
        Recorded {
            item_id: event.item_id.to_owned(),
            step: event.step,
            result: event.result,
            engine_code: event.engine_code.map(str::to_owned),
            error: event.text.map(str::to_owned),
        }
    }
}

/// How the prune phase ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pruned {
    /// The adopted policy has no prune.
    Disabled,
    /// The cleanup stopped.
    NotAttempted,
    Ran(Box<PruneResult>),
}

impl Pruned {
    fn as_str(&self) -> &'static str {
        match self {
            Pruned::Disabled => "disabled",
            Pruned::NotAttempted => "not-attempted",
            Pruned::Ran(result) => result.outcome.as_str(),
        }
    }

    /// The phase, when it ran.
    pub fn ran(&self) -> Option<&PruneResult> {
        match self {
            Pruned::Ran(result) => Some(result),
            Pruned::Disabled | Pruned::NotAttempted => None,
        }
    }
}

/// An unattended run after its last call.
pub struct Run<'a> {
    pub plan: &'a Plan,
    /// The plan's digest; `None` when there was nothing to do.
    pub digest: Option<&'a str>,
    /// `None` when the plan has no item.
    pub cleanup: Option<&'a Report>,
    pub steps: &'a [Recorded],
    pub pruned: &'a Pruned,
    /// The adopted `unattended` object.
    pub unattended: &'a Value,
}

/// Where a run stopped, from either phase.
struct Stopped<'a> {
    step: &'static str,
    item_id: Option<&'a str>,
    engine_code: Option<&'a str>,
    error: &'a str,
    next_step: Option<&'a str>,
}

impl Run<'_> {
    fn stopped(&self) -> Option<Stopped<'_>> {
        if let Some(report) = self.cleanup {
            if let Some(stop) = &report.stop {
                return Some(Stopped {
                    step: stop.step.as_str(),
                    item_id: Some(&stop.item_id),
                    engine_code: stop.engine_code.as_deref(),
                    error: &stop.error,
                    next_step: report.next_step.as_deref(),
                });
            }
        }
        let stop = self.pruned.ran()?.stop.as_ref()?;
        Some(Stopped {
            step: stop.step.as_str(),
            item_id: stop.item_id.as_deref(),
            engine_code: stop.engine_code.as_deref(),
            error: &stop.error,
            next_step: Some(&stop.next_step),
        })
    }

    /// The error and the next step of a run that stopped.
    pub fn failure(&self) -> Option<(&str, &str)> {
        let stopped = self.stopped()?;
        // Both texts live as long as the results they come from.
        Some((stopped.error, stopped.next_step.unwrap_or_default()))
    }

    /// 0: complete. 1: stopped after a call that may have changed something was attempted.
    /// 2: stopped before that.
    pub fn exit_code(&self) -> u8 {
        if let Some(report) = self.cleanup.filter(|report| report.exit_code != 0) {
            return report.exit_code;
        }
        match self.pruned.ran() {
            Some(result) if result.outcome == prune::Outcome::Stopped => {
                let called = self.cleanup.is_some_and(|report| !report.calls.is_empty());
                match called || result.apply_attempted {
                    true => 1,
                    false => 2,
                }
            }
            _ => 0,
        }
    }

    fn outcome(&self) -> &'static str {
        if self.stopped().is_some() {
            "stopped"
        } else if self.cleanup.is_some() {
            "done"
        } else if self.plan.outcome.is_some() {
            "nothing-eligible"
        } else {
            "nothing-to-do"
        }
    }

    fn items(&self) -> Value {
        let done = self.cleanup.map_or(0, |report| report.done);
        let stop = self.cleanup.and_then(|report| report.stop.as_ref());
        let items = self.plan.items.iter().enumerate().map(|(index, item)| {
            let id = &item.work_item_id;
            let state = if index < done {
                "done"
            } else if stop.is_some_and(|stop| stop.item_id == *id) {
                "stopped"
            } else {
                "not-attempted"
            };
            let steps = self.steps.iter().filter(|step| step.item_id == *id);
            let steps = steps.map(|step| {
                dict([
                    ("step", text(step.step.as_str())),
                    ("result", text(step.result.as_str())),
                    ("engine_code", optional(step.engine_code.as_deref())),
                    ("error", optional(step.error.as_deref())),
                ])
            });
            dict([
                ("id", text(id)),
                ("action", text(item.action.as_str())),
                ("result", text(state)),
                ("steps", Value::List(steps.collect())),
            ])
        });
        Value::List(items.collect())
    }

    fn prune(&self) -> Value {
        let limit = |key| match self.pruned {
            Pruned::Disabled => Value::None,
            _ => number(number_of(self.unattended, key)),
        };
        let result = self.pruned.ran();
        let plan = result.and_then(|result| result.plan.as_ref());
        let ids = plan.map_or(Vec::new(), |plan| plan.ids().map(text).collect());
        let results = result.map_or(&[][..], |result| &result.results);
        let results = results.iter().map(|archive| {
            dict([
                ("id", text(archive.id.as_str())),
                ("result", text(archive.result.as_str())),
                ("engine_code", optional(archive.engine_code.as_deref())),
                ("error", optional(archive.error.as_deref())),
            ])
        });
        let skipped = plan.map_or(&[][..], |plan| &plan.skipped);
        let skipped = skipped
            .iter()
            .map(|(id, why)| dict([("id", text(id)), ("reason", text(why))]));
        dict([
            ("enabled", Value::Bool(prunes(self.unattended))),
            ("outcome", text(self.pruned.as_str())),
            ("ttl_days", limit("ttl_days")),
            ("max_per_run", limit("prune_max_per_run")),
            (
                "plan_digest",
                optional(result.and_then(|result| result.digest.as_deref())),
            ),
            ("ids", Value::List(ids)),
            ("results", Value::List(results.collect())),
            ("skipped", Value::List(skipped.collect())),
        ])
    }

    /// The whole run as `--json` prints it, without the last newline.
    pub fn document(&self, audit: &Audit) -> Result<String, WorkflowError> {
        let stopped = self.stopped().map_or(Value::None, |stopped| {
            dict([
                ("step", text(stopped.step)),
                ("item_id", optional(stopped.item_id)),
                ("engine_code", optional(stopped.engine_code)),
                ("error", text(stopped.error)),
                ("next_step", optional(stopped.next_step)),
            ])
        });
        let outcome = self.outcome();
        let reached = match outcome {
            "nothing-eligible" => self.plan.reached.iter().map(|key| text(key)).collect(),
            _ => Vec::new(),
        };
        let cleanup_error = self
            .cleanup
            .and_then(|report| report.audit_error.as_deref());
        let prune_error = || self.pruned.ran()?.audit_error.as_deref();
        let document = dict([
            ("kind", text(KIND)),
            ("schema_version", number(SCHEMA_VERSION)),
            ("repository", text(&path_text(&audit.repository))),
            ("run_id", text(audit.sources.run_id)),
            ("policy_digest", text(&self.plan.policy_digest)),
            ("plan_digest", optional(self.digest)),
            ("outcome", text(outcome)),
            ("items", self.items()),
            ("done", number(self.cleanup.map_or(0, |report| report.done))),
            ("total", number(self.plan.items.len())),
            ("stopped", stopped),
            ("thresholds_reached", Value::List(reached)),
            ("exit_code", number(self.exit_code())),
            (
                "audit",
                dict([
                    ("path", text(&path_text(&audit.path))),
                    ("lines_written", number(audit.lines())),
                    ("error", optional(cleanup_error.or_else(prune_error))),
                ]),
            ),
            ("prune", self.prune()),
        ]);
        audit.json(document, &DumpOptions::INDENT2)
    }
}

/// Whether the adopted `unattended` object allows a prune.
pub fn prunes(unattended: &Value) -> bool {
    matches!(unattended.get("prune"), Some(Value::Bool(true)))
}

/// The last word on the archives that a phase deleted, if it did.
pub fn deleted_line(result: &PruneResult) -> Option<String> {
    let (count, total) = (result.done(), result.results.len());
    let lead = match result.outcome {
        _ if count == 0 => return None,
        prune::Outcome::Done => format!("done, {count} of {total} archives deleted"),
        _ => format!("{count} of {total} archives were deleted before the stop"),
    };
    Some(format!(
        "retention prune: {lead}; a deleted archive cannot be undone; the archive store is \
         {ARCHIVE_ROOT}, which the Manager does not back up"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::process::Command;
    use workflow_core::clock::FixedClock;

    const EINTR: i32 = 4;
    const ENOSPC: i32 = 28;
    const CLOCK: FixedClock = FixedClock(1_767_225_600);
    const ID: &str = "0123456789ab4def8123456789abcdef";

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let name = format!("wm-audit-{}-{name}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            fs::create_dir(&folder).unwrap();
            fs::create_dir(folder.join("repo")).unwrap();
            Scratch(folder)
        }

        fn environment(&self) -> Environment {
            Environment {
                xdg_state_home: Some(self.0.join("state").into()),
                home: Some(self.0.join("home").into()),
            }
        }

        fn open<'a>(&self, write: WriteOnce<'a>) -> Result<Audit<'a>, OpenError> {
            let sources = Sources {
                clock: &CLOCK,
                run_id: ID,
                write,
            };
            open_audit(&self.0.join("repo"), &self.environment(), sources)
        }

        fn file(&self) -> PathBuf {
            self.environment().audit_path().unwrap()
        }
    }

    #[test]
    fn only_the_users_own_file_that_nobody_else_writes_is_accepted() {
        for mode in 0..0o7777 {
            let closed = mode & 0o020 == 0 && mode & 0o002 == 0;
            assert_eq!(acceptable(1000, mode, 1000), closed, "{mode:o}");
            assert!(!acceptable(1001, mode, 1000) && !acceptable(0, mode, 1000));
            assert!(!acceptable(1000, mode, 0));
        }
    }

    #[test]
    fn inside_is_the_folder_or_below_it() {
        let inside = |path: &str, root: &str| inside(Path::new(path), Path::new(root));
        assert!(inside("/a/b", "/a/b") && inside("/a/b/c", "/a/b") && inside("/a", "/"));
        assert!(!inside("/a/bc", "/a/b") && !inside("/a", "/a/b") && !inside("/a/b", "/b"));
    }

    #[test]
    fn a_line_has_the_time_and_the_run_id_it_is_given() {
        let scratch = Scratch::new("line");
        let audit = scratch.open(&write_once).unwrap();
        let details = Details {
            item_id: Some("é\"\n\u{1f600}"),
            engine_code: Some("x"),
            ..Details::default()
        };
        audit
            .line(Step::Prune(prune::Step::Prune), Verdict::Failed, details)
            .unwrap();
        let repository = scratch.0.join("repo");
        let wanted = format!(
            "{{\"schema_version\":1,\"time\":\"2026-01-01T00:00:00Z\",\"run_id\":\"{ID}\",\
             \"repository\":\"{}\",\"policy_digest\":null,\"plan_digest\":null,\
             \"item_id\":\"\\u00e9\\\"\\n\\ud83d\\ude00\",\"step\":\"prune\",\"engine_code\":\"x\",\
             \"result\":\"failed\",\"error\":null}}\n",
            fs::canonicalize(repository).unwrap().display()
        );
        assert_eq!(fs::read_to_string(scratch.file()).unwrap(), wanted);
        assert_eq!(audit.lines(), 1);
    }

    /// What a write that is not whole leaves is not repaired.
    #[test]
    fn a_line_is_one_write() {
        let scratch = Scratch::new("write");
        let sizes = RefCell::new(Vec::new());
        let half = |file: &File, data: &[u8]| {
            sizes.borrow_mut().push(data.len());
            write_once(file, &data[..data.len() / 2])
        };
        let audit = scratch.open(&half).unwrap();
        let failed = audit
            .line(Step::Plan, Verdict::Started, Details::default())
            .unwrap_err();
        let size = sizes.borrow()[0];
        let cause = format!(
            "the audit file cannot be written: a short write ({} of {size} bytes)",
            size / 2
        );
        assert_eq!((failed.cause, sizes.borrow().len()), (cause, 1));
        let step = format!(
            "inspect {} (free space, permissions) and run again",
            scratch.file().display()
        );
        assert_eq!((failed.step, audit.lines()), (Some(step), 0));
        let size = fs::metadata(scratch.file()).unwrap().len();
        assert_eq!(size, sizes.borrow()[0] as u64 / 2);
    }

    #[test]
    fn a_write_is_tried_again_only_after_a_signal() {
        let scratch = Scratch::new("again");
        let errors = RefCell::new(vec![ENOSPC, EINTR, EINTR]);
        let calls = Cell::new(0);
        let write = |file: &File, data: &[u8]| {
            calls.set(calls.get() + 1);
            match errors.borrow_mut().pop() {
                Some(errno) => Err(io::Error::from_raw_os_error(errno)),
                None => write_once(file, data),
            }
        };
        let audit = scratch.open(&write).unwrap();
        let line = || audit.line(Step::Plan, Verdict::Started, Details::default());
        let cause = "the audit file cannot be written: No space left on device";
        assert_eq!(line().unwrap_err().cause, cause);
        assert_eq!((calls.get(), audit.lines()), (3, 0));
        line().unwrap();
        assert_eq!((calls.get(), audit.lines()), (4, 1));
    }

    #[test]
    fn a_fifo_that_somebody_reads_is_refused() {
        let scratch = Scratch::new("fifo");
        let path = scratch.file();
        make_folders(path.parent().unwrap()).unwrap();
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        // Read and write, so that this open does not wait.
        let _reader = OpenOptions::new().read(true).write(true).open(&path);
        let Err(OpenError::Refusal(refusal)) = scratch.open(&write_once) else {
            panic!("a fifo was opened");
        };
        assert!(refusal.cause.contains(": it is not a regular file ("));
    }
}
