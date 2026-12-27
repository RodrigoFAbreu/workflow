//! Port of `workflow_manager/retention.py`: the retention report of a repository.
//!
//! The installed release's `workflow_retention.py report --json` is run and its output checked
//! before any of it is printed. The Manager's own commands run the script through
//! [`launch_script`] too.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::json::JsonError;
use workflow_core::pyfmt::os::{
    oserror_text, path_text, py_is_file, py_is_symlink, py_join, py_normalize, py_parent,
    py_realpath,
};
use workflow_core::pyfmt::{is_decimal, py_strip, splitlines};
use workflow_platform::process::{Command, Error, Interrupts, Place, StartError, StartPart, Stop};
use workflow_pyvalue::pynum::format_fixed;
use workflow_pyvalue::value::{loads, LoadsError, Value};

use crate::child_env::child_env;
use crate::compatibility::version_key;
use crate::pyops::{returncode, shell_quoted};
use crate::release::Natural;

pub const PROGRAM: &str = "workflow-manager";
pub const SCRIPT: &str = "scripts/workflow_retention.py";
/// The release's files that running the script executes: it imports the second.
pub const EXECUTED: [&str; 2] = [SCRIPT, "scripts/workflow_forge.py"];
pub const TIMEOUT: Duration = Duration::from_secs(300);
pub const SCHEMA_VERSION: i64 = 1;
pub const KIND: &str = "retention-report";

/// Linux's PATH_MAX.
pub const PATH_LIMIT: usize = 4096;
/// A path and the system's message.
pub const ERROR_LIMIT: usize = 8192;
/// A checked id has at most 64 characters; a reason is a short code.
pub const ID_LIMIT: usize = 256;
/// Characters of a refused value echoed.
pub const SHOWN_LIMIT: usize = 40;

/// The first Workflow release whose script has each command.
pub const ARCHIVE_FROM: [u64; 3] = [2, 21, 0];
pub const REMOVE_FROM: [u64; 3] = [2, 22, 0];
pub const PRUNE_FROM: [u64; 3] = [2, 24, 0];

pub const STEP_RUN_DIRECTLY: &str =
    "run `python3 -I scripts/workflow_retention.py report` in the repository";
pub const STEP_UPDATE_MANAGER: &str = "update workflow-manager to the newest release";
pub const STEP_FORGE: &str = "install gh and run `gh auth login`, then run the command again";
pub const STEP_RATE_LIMITED: &str =
    "wait for the forge's rate limit to reset, then run the command again";
pub const STEP_INCOMPLETE: &str = "fix what is named, then run the command again";
/// Not in Python, which runs the script with its own interpreter.
pub const STEP_PYTHON: &str =
    "install Python 3.11 or later as `python3` on the PATH, then run the command again";

const PYTHON: &str = "python3";
const OWN_PROGRAM: &str = "/proc/self/exe";
/// The Python that the Manager's own package requires.
const OLDEST_PYTHON: (u32, u32) = (3, 11);
const ASK_VERSION: &str = "import sys; print('%d.%d' % sys.version_info[:2])";
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
const GRACE: Duration = Duration::from_secs(2);

/// Why there is no report, and what to do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotAvailable {
    pub cause: String,
    pub step: String,
}

impl NotAvailable {
    fn new(cause: impl Into<String>, step: impl Into<String>) -> NotAvailable {
        NotAvailable {
            cause: cause.into(),
            step: step.into(),
        }
    }
}

/// What running the script gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// A report that passed every check.
    Report(Value),
    Refusal(NotAvailable),
}

pub fn not_managed_note(target: &Path) -> NotAvailable {
    let target = shell_quoted(&path_text(target));
    NotAvailable::new(
        "the repository is not managed by workflow-manager",
        format!("{PROGRAM} bootstrap {target}"),
    )
}

pub fn no_script_note(target: &Path) -> NotAvailable {
    let target = shell_quoted(&path_text(target));
    NotAvailable::new(
        format!(
            "the repository has no {SCRIPT} (the Workflow release that ships it is 2.20.0 or later)"
        ),
        format!("{PROGRAM} update {target}"),
    )
}

pub fn render_note(note: &NotAvailable) -> [String; 2] {
    [
        format!("retention: not available: {}", note.cause),
        format!("  next: {}", note.step),
    ]
}

/// The three numbers of an `X.Y.Z`, or `None`. Like Python's `$`, it takes one final newline.
pub fn release_key(version: &Value) -> Result<Option<Vec<Natural>>, WorkflowError> {
    let Value::Str(text) = version else {
        return Ok(None);
    };
    let text = text.strip_suffix('\n').unwrap_or(text);
    let number = |part: &str| !part.is_empty() && part.chars().all(is_decimal);
    if text.split('.').count() != 3 || !text.split('.').all(number) {
        return Ok(None);
    }
    version_key(&Value::Str(text.to_owned())).map(Some)
}

fn script_is_regular(script: &Path) -> bool {
    py_is_file(script) && !py_is_symlink(script) && !py_is_symlink(&py_parent(script))
}

// ---------------------------------------------------------------------------
// Running the script
// ---------------------------------------------------------------------------

/// How the script ended by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    /// The exit status, or minus the signal that ended it.
    pub returncode: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Why [`launch_script`] has no result. Nothing of the script's process group runs any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchError {
    /// Ctrl-C.
    Interrupted,
    /// The script did not finish within its time.
    Timeout,
    /// The script did not start: there is no usable `python3`.
    NoPython(NotAvailable),
    /// The script did not start: `str()` of the `OSError`.
    NotStarted(String),
    /// Its output could not be read: `str()` of the `OSError`. What it did is not known.
    Lost(String),
}

/// Run `script`, a verified release's copy, once: `python3 -I -B SCRIPT ARGS` in the script's
/// own folder, with the environment of [`child_env`] and a session of its own.
///
/// A script that ended before the Ctrl-C was seen counts; the caller's next check sees it.
pub fn launch_script(
    root: &Path,
    args: &[&OsStr],
    timeout: Duration,
    script: &Path,
    interrupts: &Interrupts,
) -> Result<Finished, LaunchError> {
    let script = py_normalize(script);
    let folder = py_parent(&script);
    let python = Command::new(PYTHON)
        .args(["-I", "-B"])
        .env(child_env(root))
        .directory(&folder)
        .place(Place::OwnSession(Stop::Terminate { grace: GRACE }));
    require_python(&python, &folder, interrupts)?;
    let started = python.arg(&script).args(args).spawn(interrupts);
    let done = started
        .map_err(|error| failure(error, &folder))?
        .finish(interrupts, Some(timeout))
        .map_err(|error| failure(error, &folder))?;
    if done.timed_out {
        return Err(LaunchError::Timeout);
    }
    Ok(Finished {
        returncode: returncode(done.status),
        stdout: done.stdout,
        stderr: done.stderr,
    })
}

/// Refuse a `python3` that is missing or older than [`OLDEST_PYTHON`].
fn require_python(
    python: &Command,
    folder: &Path,
    interrupts: &Interrupts,
) -> Result<(), LaunchError> {
    let refused = |cause: String| Err(LaunchError::NoPython(NotAvailable::new(cause, STEP_PYTHON)));
    let ask = python.clone().args(["-c", ASK_VERSION]);
    let done = ask.timeout(VERSION_TIMEOUT).run(interrupts);
    let done = done.map_err(|error| failure(error, folder))?;
    if done.timed_out {
        let limit = VERSION_TIMEOUT.as_secs();
        return refused(format!(
            "the `{PYTHON}` on the PATH did not tell its version within {limit} seconds"
        ));
    }
    let printed = std::str::from_utf8(&done.stdout).unwrap_or_default();
    let version = printed
        .trim_end()
        .split_once('.')
        .and_then(|(major, minor)| {
            let number = |text: &str| text.parse::<u32>().ok();
            Some((number(major)?, number(minor)?))
        });
    let (major, minor) = OLDEST_PYTHON;
    match version.filter(|_| done.success()) {
        Some(found) if found >= OLDEST_PYTHON => Ok(()),
        Some((old_major, old_minor)) => refused(format!(
            "the `{PYTHON}` on the PATH is Python {old_major}.{old_minor}; the retention script \
             needs {major}.{minor} or later"
        )),
        None => refused(format!(
            "the `{PYTHON}` on the PATH did not tell its version (exit status {})",
            returncode(done.status)
        )),
    }
}

/// `folder` is where the program was to start.
fn failure(error: Error, folder: &Path) -> LaunchError {
    explained(error, folder, Path::new(OWN_PROGRAM).exists())
}

/// `shown` tells whether `/proc` leads to this binary.
fn explained(error: Error, folder: &Path, shown: bool) -> LaunchError {
    let StartError { part, error } = match error {
        Error::Interrupted => return LaunchError::Interrupted,
        Error::Os(error) => return LaunchError::Lost(oserror_text(&error, None, None)),
        // Not an error of the system.
        Error::Start(failed) if failed.error.raw_os_error().is_none() => {
            return LaunchError::NotStarted(failed.to_string())
        }
        Error::Start(failed) => failed,
    };
    match part {
        StartPart::Directory => LaunchError::NotStarted(oserror_text(&error, Some(folder), None)),
        StartPart::Launcher => LaunchError::NotStarted(oserror_text(&error, None, None)),
        // The program is started through this binary's own link in `/proc`.
        StartPart::Program if !shown => LaunchError::NotStarted(
            "/proc does not show this process, and a program cannot get a session of its own \
             without that"
                .to_owned(),
        ),
        StartPart::Program => {
            let cause = if error.kind() == io::ErrorKind::NotFound {
                format!("there is no `{PYTHON}` on the PATH that the script gets")
            } else {
                let error = oserror_text(&error, None, None);
                format!("the `{PYTHON}` on the PATH cannot start: {error}")
            };
            LaunchError::NoPython(NotAvailable::new(cause, STEP_PYTHON))
        }
    }
}

// ---------------------------------------------------------------------------
// Checking the report
// ---------------------------------------------------------------------------

/// `Err` holds what is wrong with a report that parsed; the text names the field.
type Checked<T> = Result<T, String>;

/// The name of a field and its value.
fn field<'a>(obj: &'a Value, key: &str, place: &str) -> Checked<(String, &'a Value)> {
    if !matches!(obj, Value::Dict(_)) {
        return Err(format!("{place} is {}, not an object", obj.type_name()));
    }
    let name = match place {
        "" => key.to_owned(),
        _ => format!("{place}.{key}"),
    };
    match obj.get(key) {
        Some(value) => Ok((name, value)),
        None => Err(format!("{name} is missing")),
    }
}

fn wrong_type<T>(name: &str, value: &Value, wanted: &str) -> Checked<T> {
    Err(format!("{name} is {}, not {wanted}", value.type_name()))
}

fn need_bool(obj: &Value, key: &str, place: &str) -> Checked<bool> {
    match field(obj, key, place)? {
        (_, Value::Bool(value)) => Ok(*value),
        (name, value) => wrong_type(&name, value, "bool"),
    }
}

/// An `int` of at most a signed 64-bit value's size.
fn need_int(obj: &Value, key: &str, place: &str) -> Checked<u64> {
    match field(obj, key, place)? {
        (name, Value::Int(digits)) => match digits.parse::<i64>().map(u64::try_from) {
            Ok(Ok(value)) => Ok(value),
            _ => Err(format!("{name} is out of range (0 to 2**63 - 1)")),
        },
        (name, value) => wrong_type(&name, value, "int"),
    }
}

/// With a `limit` the text may be printed as it is.
fn need_str<'a>(obj: &'a Value, key: &str, place: &str, limit: Option<usize>) -> Checked<&'a str> {
    match field(obj, key, place)? {
        (name, Value::Str(text)) => {
            limit.map_or(Ok(()), |limit| printable(text, &name, limit))?;
            Ok(text)
        }
        (name, value) => wrong_type(&name, value, "str"),
    }
}

fn need_list<'a>(obj: &'a Value, key: &str, place: &str) -> Checked<&'a [Value]> {
    match field(obj, key, place)? {
        (_, Value::List(items)) => Ok(items),
        (name, value) => wrong_type(&name, value, "list"),
    }
}

fn need_dict<'a>(obj: &'a Value, key: &str, place: &str) -> Checked<&'a Value> {
    match field(obj, key, place)? {
        (_, value @ Value::Dict(_)) => Ok(value),
        (name, value) => wrong_type(&name, value, "dict"),
    }
}

/// At most `limit` characters, none of them a control character or a line or paragraph separator.
fn printable(text: &str, name: &str, limit: usize) -> Checked<()> {
    if text.chars().count() > limit {
        return Err(format!("{name} is longer than {limit} characters"));
    }
    // `is_control` is the category Cc.
    if text.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(format!("{name} contains a control character"));
    }
    Ok(())
}

/// A value echoed in a refusal: its `repr`, which escapes every control character, cut to
/// [`SHOWN_LIMIT`] characters with the value's own length. A string counts its characters, any
/// other value those of its printed form.
pub fn shown(value: &Value) -> String {
    // The one error is an integer over the digit limit, which no reader lets through.
    let Ok(text) = value.py_repr() else {
        return "<value>".to_owned();
    };
    let Some((cut, _)) = text.char_indices().nth(SHOWN_LIMIT) else {
        return text;
    };
    let counted = match value {
        Value::Str(own) => own,
        _ => &text,
    };
    format!(
        "{}... ({} characters)",
        &text[..cut],
        counted.chars().count()
    )
}

fn validate(report: &Value) -> Checked<()> {
    need_bool(report, "complete", "")?;
    for entry in need_list(report, "read_errors", "")? {
        need_str(entry, "path", "read_errors[]", Some(PATH_LIMIT))?;
        need_str(entry, "error", "read_errors[]", Some(ERROR_LIMIT))?;
    }
    need_str(report, "repository", "", Some(PATH_LIMIT))?;
    need_str(report, "archive_dir", "", Some(PATH_LIMIT))?;
    need_int(report, "ttl_days", "")?;
    need_int(report, "keep_recent", "")?;
    let finished = need_list(report, "finished", "")?;
    for entry in finished {
        need_str(entry, "work_item_id", "finished[]", Some(ID_LIMIT))?;
        let folder = need_dict(entry, "review_folder", "finished[]")?;
        need_bool(folder, "present", "finished[].review_folder")?;
        need_int(folder, "tracked_files", "finished[].review_folder")?;
        need_int(folder, "bytes", "finished[].review_folder")?;
        let archive = need_dict(entry, "archive", "finished[]")?;
        need_bool(archive, "present", "finished[].archive")?;
        need_bool(archive, "readable", "finished[].archive")?;
    }
    for entry in need_list(report, "kept_recent", "")? {
        need_str(entry, "work_item_id", "kept_recent[]", Some(ID_LIMIT))?;
    }
    for entry in need_list(report, "not_finished", "")? {
        let reason = need_str(entry, "reason", "not_finished[]", Some(ID_LIMIT))?;
        // Such an id is reported as it was found, so it can be anything. It is never printed.
        let limit = (reason != "invalid_id").then_some(ID_LIMIT);
        need_str(entry, "work_item_id", "not_finished[]", limit)?;
    }
    let totals = need_dict(report, "totals", "")?;
    let total = need_int(totals, "finished", "totals")?;
    for key in ["finished_folder_bytes", "archives", "prunable"] {
        need_int(totals, key, "totals")?;
    }
    if total != finished.len() as u64 {
        return Err(format!(
            "totals.finished is {total} but finished lists {}",
            finished.len()
        ));
    }
    let Some(removing) = report.get("removing") else {
        return Ok(());
    };
    let texts = match removing {
        Value::List(items) => items.iter().map(as_text).collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let Some(texts) = texts else {
        return wrong_type("removing", removing, "a list of strings");
    };
    texts
        .into_iter()
        .try_for_each(|text| printable(text, "removing", ID_LIMIT))
}

fn as_text(value: &Value) -> Option<&str> {
    match value {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

/// The first line that is not blank, without the space around it.
fn first_line(text: &str) -> &str {
    let mut lines = splitlines(text, false).into_iter().map(py_strip);
    lines.find(|line| !line.is_empty()).unwrap_or("no message")
}

fn other_failure(cause: impl Into<String>) -> NotAvailable {
    NotAvailable::new(cause, STEP_RUN_DIRECTLY)
}

/// A complete report in which the forge answered for no candidate. The read errors of an
/// incomplete one are the first fact, which this note would hide.
fn query_failed_note(report: &Value) -> Option<NotAvailable> {
    let items = |key: &str| match report.get(key) {
        Some(Value::List(items)) => items.as_slice(),
        _ => &[],
    };
    if report.get("complete") != Some(&Value::Bool(true)) {
        return None;
    }
    let entries = items("not_finished").iter();
    let reasons: Vec<&str> = entries
        .filter_map(|entry| entry.get("reason").and_then(as_text))
        .collect();
    let codes: Vec<&str> = reasons
        .iter()
        .filter_map(|reason| reason.strip_prefix("query_failed:"))
        .collect();
    let answered = reasons
        .iter()
        .any(|reason| *reason == "no_pull_request" || reason.starts_with("pr_not_merged:"));
    if answered || !items("finished").is_empty() || !items("kept_recent").is_empty() {
        return None;
    }
    let first = codes.first()?;
    let step = if codes.iter().all(|code| *code == "rate_limited") {
        STEP_RATE_LIMITED
    } else {
        STEP_FORGE
    };
    let count = codes.len();
    let cause = format!("the forge could not be queried ({first}, {count} items)");
    Some(NotAvailable::new(cause, step))
}

/// `^error: ([A-Za-z0-9_]+): (.*)$` on one line, as the text of the cause.
pub(crate) fn refusal_cause(line: &str) -> Option<&str> {
    let cause = line.strip_prefix("error: ")?;
    let (code, _) = cause.split_once(": ")?;
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    (!code.is_empty() && code.bytes().all(word)).then_some(cause)
}

/// The checked report in what the script printed, or the one reason there is none.
fn read_report(done: &Finished) -> Result<Value, NotAvailable> {
    let code = done.returncode;
    let stderr = String::from_utf8_lossy(&done.stderr);
    if code == 2 {
        let lines = splitlines(&stderr, false);
        let cause = lines.iter().find_map(|line| refusal_cause(line));
        let step = lines
            .iter()
            .find_map(|line| line.strip_prefix("next step: "));
        return Err(match (cause, step) {
            (Some(cause), Some(step)) => NotAvailable::new(cause, step),
            _ => other_failure(format!(
                "the script exited with status 2 without a refusal ({})",
                first_line(&stderr)
            )),
        });
    }
    if code != 0 {
        let line = first_line(&stderr);
        return Err(other_failure(format!(
            "the script exited with status {code} ({line})"
        )));
    }
    let Ok(text) = std::str::from_utf8(&done.stdout) else {
        return Err(other_failure("the script's output is not UTF-8 text"));
    };
    let report = match loads(text) {
        Ok(report @ Value::Dict(_)) => report,
        Err(LoadsError::OutOfDomain(e)) if e != JsonError::ReadNestingTooDeep.to_string() => {
            let cause = "the script's report is malformed: it holds text that is not valid";
            return Err(other_failure(cause));
        }
        _ => return Err(other_failure("the script's output is not one JSON object")),
    };
    let kind = report.get("kind").unwrap_or(&Value::None);
    if as_text(kind) != Some(KIND) {
        let kind = shown(kind);
        return Err(NotAvailable::new(
            format!("the script's report has kind {kind}, not '{KIND}'"),
            STEP_UPDATE_MANAGER,
        ));
    }
    let version = report.get("schema_version").unwrap_or(&Value::None);
    // Python's `==`, for which 1.0 is 1 and True is too.
    if *version != Value::int(SCHEMA_VERSION) || matches!(version, Value::Bool(_)) {
        let version = shown(version);
        return Err(NotAvailable::new(
            format!(
                "the script's report has schema_version {version}; this workflow-manager reads \
                 {SCHEMA_VERSION}"
            ),
            STEP_UPDATE_MANAGER,
        ));
    }
    validate(&report)
        .map_err(|wrong| other_failure(format!("the script's report is malformed: {wrong}")))?;
    match query_failed_note(&report) {
        Some(note) => Err(note),
        None => Ok(report),
    }
}

/// Why [`fetch`] has no [`Outcome`].
#[derive(Clone, Debug, PartialEq)]
pub enum FetchError {
    /// Ctrl-C.
    Interrupted,
    /// An exception that Python does not handle here either.
    Python(WorkflowError),
}

/// Run `script` for the target once and give its checked report, or the one reason there is
/// none. `script` is as for [`launch_script`]; a target that has none itself gets no report.
/// Commands pass [`TIMEOUT`].
pub fn fetch(
    target: &Path,
    script: &Path,
    timeout: Duration,
    interrupts: &Interrupts,
) -> Result<Outcome, FetchError> {
    let root = py_realpath(target).map_err(FetchError::Python)?;
    if !script_is_regular(&py_join(&root, Path::new(SCRIPT))) {
        return Ok(Outcome::Refusal(no_script_note(target)));
    }
    let args = ["report", "--json", "--repo-root"].map(OsString::from);
    let mut args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    args.push(root.as_os_str());
    let refusal = match launch_script(&root, &args, timeout, script, interrupts) {
        Ok(done) => match read_report(&done) {
            Ok(report) => return Ok(Outcome::Report(report)),
            Err(refusal) => refusal,
        },
        Err(LaunchError::Interrupted) => return Err(FetchError::Interrupted),
        Err(LaunchError::NoPython(refusal)) => refusal,
        Err(LaunchError::NotStarted(error)) => NotAvailable::new(
            format!("the script could not be started: {error}"),
            STEP_INCOMPLETE,
        ),
        Err(LaunchError::Lost(error)) => NotAvailable::new(
            format!("the script's output could not be read: {error}"),
            STEP_INCOMPLETE,
        ),
        Err(LaunchError::Timeout) => other_failure(format!(
            "the report did not finish within {} seconds",
            timeout.as_secs()
        )),
    };
    Ok(Outcome::Refusal(refusal))
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

// A report here has passed `validate`, so every member these read is there.

/// The items of the list `value[key]`.
pub(crate) fn members<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    match value.get(key) {
        Some(Value::List(items)) => items,
        _ => &[],
    }
}

/// The text `value[key]`.
pub(crate) fn string_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(as_text).unwrap_or_default()
}

/// The number `value[key]`.
pub(crate) fn number_of(value: &Value, key: &str) -> u64 {
    match value.get(key) {
        Some(Value::Int(digits)) => digits.parse().unwrap_or_default(),
        _ => 0,
    }
}

/// Whether `value[object][key]` is true.
pub(crate) fn holds(value: &Value, object: &str, key: &str) -> bool {
    value.get(object).and_then(|object| object.get(key)) == Some(&Value::Bool(true))
}

/// The code of a forge query that failed.
pub(crate) fn query_failure(entry: &Value) -> Option<&str> {
    string_of(entry, "reason").strip_prefix("query_failed:")
}

/// `release_key(version) >= from`, as tuples.
pub(crate) fn at_least(version: &Value, from: [u64; 3]) -> Result<bool, WorkflowError> {
    // Canonical digits: the longer number is the larger one.
    let order = |digits: &str| (digits.len(), digits.to_owned());
    let key = release_key(version)?;
    Ok(key.is_some_and(|key| {
        let key = key.iter().map(|part| order(part.digits()));
        key.ge(from.iter().map(|part| order(&part.to_string())))
    }))
}

/// A count of bytes, as `_size` prints it.
pub fn size(count: u64) -> String {
    if count < 1 << 10 {
        return format!("{count} B");
    }
    let (unit, shift) = match count {
        _ if count < 1 << 20 => ("KiB", 10),
        _ if count < 1 << 30 => ("MiB", 20),
        _ => ("GiB", 30),
    };
    // As Python's `count / (1 << shift)`: dividing by a power of two adds no error.
    let number = count as f64 / (1_u64 << shift) as f64;
    format!("{} {unit}", format_fixed(number, 1))
}

fn counted(number: u64, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

/// The first five, and how many more there are.
fn listed<T: AsRef<str>>(items: &[T]) -> String {
    const LIMIT: usize = 5;
    let first: Vec<&str> = items.iter().take(LIMIT).map(AsRef::as_ref).collect();
    let mut shown = first.join(", ");
    if items.len() > LIMIT {
        shown.push_str(&format!(" and {} more", items.len() - LIMIT));
    }
    shown
}

fn run_script(command: &str, item: &str) -> String {
    let item = shell_quoted(item);
    format!("in the repository, run `python3 -I {SCRIPT} {command} {item} --apply`")
}

/// The one thing for the user to do: the first of archive, remove, resume an interrupted
/// removal. A command that the installed Workflow release lacks is replaced by the update step.
pub fn next_step(report: &Value, version: &Value, target: &Path) -> Result<String, WorkflowError> {
    let finished: Vec<&Value> = members(report, "finished").iter().collect();
    next_step_for(&finished, members(report, "removing"), version, target)
}

/// [`next_step`] of a report that lists `finished`.
pub(crate) fn next_step_for(
    finished: &[&Value],
    removing: &[Value],
    version: &Value,
    target: &Path,
) -> Result<String, WorkflowError> {
    let id = |entry: &Value| string_of(entry, "work_item_id").to_owned();
    let present = |entry: &Value| holds(entry, "review_folder", "present");
    let untracked = |entry: &Value| {
        let folder = entry.get("review_folder");
        folder.is_some_and(|folder| number_of(folder, "tracked_files") == 0)
    };
    let archived = |entry: &Value| holds(entry, "archive", "present");
    let readable = |entry: &Value| holds(entry, "archive", "readable");
    let interrupted = |entry: &Value| {
        let own = string_of(entry, "work_item_id");
        removing.iter().any(|item| as_text(item) == Some(own))
    };
    let first = |wanted: &dyn Fn(&Value) -> bool| finished.iter().find(|e| wanted(e)).copied();

    let found = first(&|e| !archived(e) && readable(e) && present(e) && untracked(e))
        .map(|e| ("archive", e))
        .or_else(|| {
            first(&|e| archived(e) && readable(e) && present(e) && untracked(e) && !interrupted(e))
                .or_else(|| {
                    first(&|e| {
                        interrupted(e) && archived(e) && readable(e) && untracked(e) && !present(e)
                    })
                })
                .map(|e| ("remove", e))
        });
    let Some((kind, entry)) = found else {
        let tracked = finished.iter().filter(|e| present(e) && !untracked(e));
        let who = match tracked.count() {
            0 => return Ok("nothing to archive".to_owned()),
            1 => "1 finished work item has".to_owned(),
            count => format!("{count} finished work items have"),
        };
        return Ok(format!(
            "nothing to archive: {who} tracked review files; the script archives and removes \
             only untracked folders"
        ));
    };
    let needed = if kind == "archive" {
        ARCHIVE_FROM
    } else {
        REMOVE_FROM
    };
    if !at_least(version, needed)? {
        let target = shell_quoted(&path_text(target));
        return Ok(format!(
            "this Workflow release has no `{kind}` command; {PROGRAM} update {target}"
        ));
    }
    let mut text = run_script(kind, &id(entry));
    if kind == "archive" {
        text.push_str(" (run it without `--apply` first for a dry run)");
    }
    Ok(text)
}

/// The section of a report that was read.
pub fn render(
    report: &Value,
    version: &Value,
    target: &Path,
) -> Result<Vec<String>, WorkflowError> {
    let finished = members(report, "finished");
    let totals = report.get("totals").unwrap_or(&Value::None);
    let total = |key| number_of(totals, key);
    let unknown = finished.iter().filter(|e| !holds(e, "archive", "readable"));
    let unknown = unknown.count();
    let archived = finished
        .iter()
        .filter(|e| holds(e, "archive", "present") && holds(e, "archive", "readable"));
    let failed: Vec<String> = members(report, "not_finished")
        .iter()
        .filter_map(|e| {
            let code = query_failure(e)?;
            Some(format!("{} ({code})", string_of(e, "work_item_id")))
        })
        .collect();
    let complete = report.get("complete") == Some(&Value::Bool(true));
    let incomplete = !complete || !failed.is_empty();
    let kept = members(report, "kept_recent").len();
    let ttl = number_of(report, "ttl_days");

    let mut lines = Vec::new();
    if incomplete {
        lines.push(
            "retention: INCOMPLETE (read-only); the numbers below are lower bounds".to_owned(),
        );
        let errors: Vec<String> = members(report, "read_errors")
            .iter()
            .map(|e| format!("{} ({})", string_of(e, "path"), string_of(e, "error")))
            .collect();
        if !errors.is_empty() {
            lines.push(format!("  could not read: {}", listed(&errors)));
        } else if !complete {
            lines.push("  the script reports an incomplete read".to_owned());
        }
        if !failed.is_empty() {
            let failed = listed(&failed);
            lines.push(format!("  not checked against the forge: {failed}"));
        }
    } else if total("finished") == 0 {
        let beyond = match kept {
            0 => String::new(),
            recent => format!(" beyond the {recent} most recent"),
        };
        lines.push(format!(
            "retention (read-only; the Workflow script found no finished work item{beyond}):"
        ));
    } else {
        lines.push(
            "retention (read-only; the Workflow script made one forge query per finished item):"
                .to_owned(),
        );
    }
    lines.push(format!(
        "  repository {}, archive directory {}, time to live {ttl} days",
        string_of(report, "repository"),
        string_of(report, "archive_dir")
    ));
    let unknown = match unknown {
        0 => String::new(),
        count => format!(" ({count} unknown)"),
    };
    lines.push(format!(
        "  finished work items: {} (review folders {}), kept as the most recent: {kept}",
        total("finished"),
        size(total("finished_folder_bytes"))
    ));
    let prunable = total("prunable");
    lines.push(format!(
        "  with an archive: {} of {}{unknown}; archive store: {}, {prunable} prunable (older \
         than {ttl} days)",
        archived.count(),
        total("finished"),
        counted(total("archives"), "archive")
    ));
    if prunable > 0 {
        lines.push(if at_least(version, PRUNE_FROM)? {
            format!(
                "  prunable archives: python3 -I {SCRIPT} prune ID --apply removes one (run \
                 `report` to list them)"
            )
        } else {
            let target = shell_quoted(&path_text(target));
            format!(
                "  prunable archives: this Workflow release has no prune command: {PROGRAM} \
                 update {target}"
            )
        });
    }
    lines.push(match report.get("removing") {
        None => "  interrupted removals: not reported by this Workflow release".to_owned(),
        Some(_) => {
            let removing = members(report, "removing").iter().filter_map(as_text);
            let removing: Vec<&str> = removing.collect();
            let shown = match removing.is_empty() {
                true => "none".to_owned(),
                false => listed(&removing),
            };
            format!("  interrupted removals: {shown}")
        }
    });
    let step = if incomplete {
        STEP_INCOMPLETE.to_owned()
    } else {
        next_step(report, version, target)?
    };
    lines.push(format!("  next: {step}"));
    Ok(lines)
}

/// The lines to print under `--retention` for a managed repository whose script was run. One
/// boundary: no report may change an exit code. A refusal of the port's own domain passes it.
pub fn section(
    target: &Path,
    version: &Value,
    outcome: &Outcome,
) -> Result<Vec<String>, WorkflowError> {
    let report = match outcome {
        Outcome::Report(report) => report,
        Outcome::Refusal(refusal) => return Ok(render_note(refusal).into()),
    };
    match render(report, version, target) {
        Err(error) if !error.is_domain_refusal() => {
            let cause = format!("the script's report is malformed: {}", error.class());
            Ok(render_note(&other_failure(cause)).into())
        }
        rendered => rendered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_that_fails_tells_why() {
        let text = |error| {
            let part = StartPart::Launcher;
            match failure(Error::Start(StartError { part, error }), Path::new("/f")) {
                LaunchError::NotStarted(text) => text,
                other => panic!("{other:?}"),
            }
        };
        let number = io::Error::from_raw_os_error(24);
        assert_eq!(text(number), "[Errno 24] Too many open files");
        let early = io::Error::other("it ended early");
        assert_eq!(text(early), "the launcher: it ended early");
    }

    #[test]
    fn a_missing_proc_is_not_a_missing_python() {
        let told = |shown| {
            let (part, error) = (StartPart::Program, io::Error::from_raw_os_error(2));
            explained(
                Error::Start(StartError { part, error }),
                Path::new("/f"),
                shown,
            )
        };
        let LaunchError::NoPython(missing) = told(true) else {
            panic!("{:?}", told(true));
        };
        let cause = "there is no `python3` on the PATH that the script gets";
        assert_eq!((&*missing.cause, &*missing.step), (cause, STEP_PYTHON));
        let LaunchError::NotStarted(text) = told(false) else {
            panic!("{:?}", told(false));
        };
        assert!(
            text.starts_with("/proc does not show this process"),
            "{text}"
        );
    }
}
