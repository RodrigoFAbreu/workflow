//! Port of `controller/workflow_contract.py`: the private runner, which runs a target's Workflow
//! scripts from checked bytes, and the Git isolation it runs them under.
//!
//! Python also holds the contracts of the releases before the orchestration protocol and the
//! queries that read them. They are not ported: [`refuse_dropped_release`] stands in their place.
//!
//! A run has these steps, and the order is the protection: make a private directory, write the
//! given bytes there, check the Git configuration of the target and build an environment in which
//! no program of the target starts, run the private copy, remove the directory. The directory
//! goes away on every way out, also on a Ctrl-C.

mod git_isolation;
mod interpreter;
mod private_dir;

pub(crate) use git_isolation::PINNED_CONFIG;

use crate::gitrepo::target::program_for;
pub(crate) use interpreter::first_python;
use std::cell::OnceCell;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::git::Timeout;
use workflow_core::pyfmt::os::{
    oserror, oserror_class, oserror_text, path_text, py_join, str_units,
};
use workflow_core::pyfmt::{py_repr_code_points, py_strip, splitlines};
use workflow_core::state_reader::py_repr_path;
use workflow_platform::process::{
    self, Command, Finished, Input, Interrupted, Interrupts, Place, StartPart, Stop,
};

use crate::decision::DecisionError;
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::shown;
use crate::gitrepo::Environment;
use crate::runtime::{self, Raised};
use crate::value::Value;

/// The releases that only Python's legacy mode serves.
pub const DROPPED_RELEASES: &[&str] = &["2.5.1", "2.6.0"];

/// The built-in default of the `timeouts.workflow_query_seconds` setting.
pub const QUERY_TIMEOUT_SECONDS: Timeout = Timeout::Float(120.0);

static PROCESS_QUERY_TIMEOUT_SECONDS: RwLock<Option<Timeout>> = RwLock::new(None);

const PRIVATE_SCRIPTS_DIR: &str = "scripts";
const PRIVATE_PYCACHE: &str = "pycache";
const PRIVATE_PYPATH: &str = "pypath";
const PRIVATE_BIN: &str = "bin";
const OUTPUT_TAIL_CHARS: usize = 4000;

/// Workflow's native executable, the one managed file that is not a Python source.
pub const NATIVE_EXECUTABLE_KEY: &str = "scripts/workflow";
/// Tells a launcher which executable to start. It is never inherited: only a run that has checked
/// the executable sets it.
pub const PRIVATE_EXECUTABLE_VAR: &str = "WORKFLOW_PRIVATE_EXECUTABLE";
/// Carries a process's ownership tags.
pub const OWNERSHIP_VAR: &str = "WORKFLOW_CONTROLLER_OWNERSHIP";

/// Why a run gave nothing.
#[derive(Clone, Debug)]
pub enum QueryError {
    Refused(ControllerError),
    /// Another Python exception that the module lets through.
    Raised(WorkflowError),
    /// A Ctrl-C. The program has ended and the private directory is gone.
    Interrupted,
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryError::Refused(e) => e.fmt(f),
            QueryError::Raised(e) => f.write_str(e.message()),
            QueryError::Interrupted => f.write_str("interrupted"),
        }
    }
}

impl std::error::Error for QueryError {}

impl From<ControllerError> for QueryError {
    fn from(error: ControllerError) -> Self {
        QueryError::Refused(error)
    }
}

impl From<DecisionError> for QueryError {
    fn from(error: DecisionError) -> Self {
        match error {
            DecisionError::Refused(e) => QueryError::Refused(e),
            DecisionError::Raised(e) => QueryError::Raised(e),
        }
    }
}

impl From<Raised> for QueryError {
    fn from(error: Raised) -> Self {
        match error {
            Raised::Refusal(e) => QueryError::Refused(e),
            Raised::Exception(e) => QueryError::Raised(e),
        }
    }
}

impl From<Interrupted> for QueryError {
    fn from(_: Interrupted) -> Self {
        QueryError::Interrupted
    }
}

type Res<T> = Result<T, QueryError>;

/// The refusal of a release that this Controller no longer serves, by name.
pub fn refuse_dropped_release(release: &str) -> Result<(), ControllerError> {
    if !DROPPED_RELEASES.contains(&release) {
        return Ok(());
    }
    let dropped = DROPPED_RELEASES.iter().map(|r| text(*r)).collect();
    Err(ControllerError::new(
        ErrorKind::UnsupportedWorkflowVersionError,
        format!(
            "Workflow {release} is not supported by this Controller, which needs the orchestration \
             protocol of Workflow 2.7.0 or later; update the target with the Workflow Manager"
        ),
    )
    .with_evidence(runtime::evidence(vec![
        ("observed_workflow_version", text(release)),
        ("dropped_workflow_releases", Value::List(dropped)),
        ("reason", text("workflow_release_dropped")),
    ])))
}

/// Sets the process-wide `timeouts.workflow_query_seconds`; `None` is [`QUERY_TIMEOUT_SECONDS`].
pub fn set_process_query_timeout_seconds(value: Option<Timeout>) {
    *PROCESS_QUERY_TIMEOUT_SECONDS
        .write()
        .unwrap_or_else(PoisonError::into_inner) = value;
}

/// The Workflow query timeout in force, read at call time.
pub fn query_timeout_seconds() -> Timeout {
    PROCESS_QUERY_TIMEOUT_SECONDS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .unwrap_or(QUERY_TIMEOUT_SECONDS)
}

// ---------------------------------------------------------------------------
// What a run reports.
// ---------------------------------------------------------------------------

/// The evidence of a run, in order. `query` is the operation's name in messages.
#[derive(Clone, Debug, Default)]
pub struct Context {
    items: Vec<(String, Value)>,
    /// All the output of a program that ran out of time; the evidence has only its end.
    timed_out: OnceCell<Completed>,
}

impl Context {
    pub fn new(items: Vec<(&str, Value)>) -> Context {
        Context::from(runtime::evidence(items))
    }

    pub fn into_items(self) -> Vec<(String, Value)> {
        self.items
    }

    /// All the output of the program that ran out of time, when that is why the run failed.
    pub fn timed_out(&self) -> Option<&Completed> {
        self.timed_out.get()
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `context[key] = value`: a known key keeps its place.
    pub fn set(&mut self, key: &str, value: Value) {
        set(&mut self.items, key, value);
    }

    fn query(&self) -> &str {
        match self.get("query") {
            Some(Value::Str(query)) => query,
            _ => "",
        }
    }

    /// `{**context, "reason": reason, **more}` in a `WorkflowQueryError`.
    pub(crate) fn error(
        &self,
        message: String,
        reason: &str,
        more: Vec<(&str, Value)>,
    ) -> ControllerError {
        let mut evidence = self.items.clone();
        set(&mut evidence, "reason", text(reason));
        for (key, value) in more {
            set(&mut evidence, key, value);
        }
        ControllerError::new(ErrorKind::WorkflowQueryError, message).with_evidence(evidence)
    }
}

impl From<Vec<(String, Value)>> for Context {
    fn from(items: Vec<(String, Value)>) -> Context {
        Context {
            items,
            timed_out: OnceCell::new(),
        }
    }
}

/// `items[key] = value`: a known key keeps its place.
pub(crate) fn set(items: &mut Vec<(String, Value)>, key: &str, value: Value) {
    match items.iter_mut().find(|(k, _)| k == key) {
        Some((_, old)) => *old = value,
        None => items.push((key.to_owned(), value)),
    }
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn texts(values: &[OsString]) -> Value {
    Value::List(values.iter().map(|value| text(shown(value))).collect())
}

/// `subprocess.CompletedProcess`: a program that a signal ended has the negative number.
#[derive(Clone, Debug)]
pub struct Completed {
    pub returncode: i64,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl From<Finished> for Completed {
    fn from(finished: Finished) -> Completed {
        let status = finished.status;
        let signal = || status.signal().map(|signal| -i64::from(signal));
        Completed {
            returncode: status.code().map(i64::from).or_else(signal).unwrap_or(-1),
            stdout: finished.stdout,
            stderr: finished.stderr,
        }
    }
}

// ---------------------------------------------------------------------------
// The runner.
// ---------------------------------------------------------------------------

/// The time that a whole run may take.
#[derive(Clone, Copy)]
struct Limit {
    timeout: Timeout,
    start: Instant,
}

impl Limit {
    fn starting_now(timeout: Timeout) -> Limit {
        Limit {
            timeout,
            start: Instant::now(),
        }
    }

    /// What is left, never zero: a program always gets the chance to start.
    fn remaining(self) -> Duration {
        /// Longer than any run, and small enough for every clock.
        const MOST: Duration = Duration::from_secs(1 << 30);
        let seconds = match self.timeout {
            Timeout::Int(n) => n as f64,
            Timeout::Float(f) => f,
        };
        let left = seconds - self.start.elapsed().as_secs_f64();
        Duration::try_from_secs_f64(left.max(0.001)).map_or(MOST, |left| left.min(MOST))
    }
}

/// What a run may choose.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrivateRun {
    /// Use the target's own index instead of a private copy, and switch off by name every hook
    /// that a commit fires. For a run that commits.
    pub real_index: bool,
    /// Tell the script where the private copy of the native executable is.
    pub executable_handoff: bool,
}

/// Write `sources` (path in the target, bytes) into a new private directory and run `script` from
/// there, in `root`, with `args`. `context` gets what the run gave.
#[allow(clippy::too_many_arguments)]
pub fn run_in_private_copy(
    root: &Path,
    sources: &[(String, Vec<u8>)],
    script: &str,
    args: &[OsString],
    timeout: Timeout,
    context: &mut Context,
    options: PrivateRun,
    interrupts: &Interrupts,
) -> Res<Completed> {
    let python = interpreter::find(root, context, interrupts)?;
    private_dir::with(context, |private_dir, context| {
        let limit = Limit::starting_now(timeout);
        let mut executable_copy = None;
        for (rel_path, data) in sources {
            let private_rel = private_name(rel_path);
            runtime::write_bytes(private_dir, &private_rel, data).map_err(|e| {
                copy_failed(context, &format!("write the private copy of {rel_path}"), e)
            })?;
            if rel_path == NATIVE_EXECUTABLE_KEY {
                let copy = runtime::make_executable(private_dir, &private_rel).map_err(|e| {
                    copy_failed(context, &format!("chmod the private copy of {rel_path}"), e)
                })?;
                executable_copy = Some(copy);
            }
        }
        let handoff = executable_copy.filter(|_| options.executable_handoff);
        if handoff.is_some() {
            private_dir::require_executable(private_dir, context)?;
        }
        let mut env = git_isolation::environment(
            root,
            private_dir,
            context,
            limit,
            options.real_index,
            interrupts,
        )?;
        if let Some(copy) = handoff {
            env.insert(PRIVATE_EXECUTABLE_VAR.into(), copy.into_os_string());
        }
        let copy = py_join(private_dir, Path::new(&private_name(script)));
        let mut argv: Vec<OsString> = vec![python.into_os_string()];
        argv.extend(["-B", "-E", "-s"].map(OsString::from));
        argv.push(copy.into_os_string());
        argv.extend(args.iter().cloned());
        run_and_report(
            &argv,
            root,
            &env,
            limit,
            Place::TerminalGroup,
            context,
            private_dir,
            interrupts,
        )
    })
}

/// `scripts/<last component>`: where the private copy of a source is.
fn private_name(rel_path: &str) -> String {
    let name = Path::new(rel_path).file_name().unwrap_or_default();
    format!("{PRIVATE_SCRIPTS_DIR}/{}", shown(name))
}

/// What a run in the target may choose.
#[derive(Clone, Copy, Debug, Default)]
pub struct InPlace<'a> {
    /// Added to the run's ownership tags, so that a run that outlives this process is found.
    pub ownership_tag: Option<&'a str>,
    /// The checked native executable that the launchers start.
    pub executable_path: Option<&'a Path>,
    /// The folder whose files the caller has checked. It is `PYTHONPATH` in place of the empty one, because
    /// a script of the Workflow may import the one beside it, and `PYTHONSAFEPATH` keeps the folder of a
    /// script off `sys.path`.
    pub module_dir: Option<&'a Path>,
}

/// Run `argv` in the target itself, with an interpreter configuration that loads nothing the
/// target could have written. The caller has checked the files that the interpreter will load. The
/// run has a session of its own, and a timeout or a Ctrl-C ends all of it. `PYTHONPATH` separates its folders
/// with `:`, so a `root` with one in its path is refused before anything starts.
pub fn run_in_place(
    root: &Path,
    argv: &[OsString],
    timeout: Timeout,
    context: &mut Context,
    options: InPlace,
    interrupts: &Interrupts,
) -> Res<Completed> {
    if root.as_os_str().as_encoded_bytes().contains(&b':') {
        let message = format!(
            "{} was not run: the repository's path {} holds a ':', which separates the folders of PYTHONPATH; move \
             the repository to a path without it",
            context.query(),
            path_text(root)
        );
        return Err(context
            .error(message, "query_root_unusable", Vec::new())
            .into());
    }
    let python = interpreter::find(root, context, interrupts)?;
    private_dir::with(context, |private_dir, context| {
        let limit = Limit::starting_now(timeout);
        prepare_interpreter(private_dir, &python).map_err(|e| {
            let action = "prepare the private interpreter directories";
            private_copy_failed(context, action, &e)
        })?;
        let env = git_isolation::environment(root, private_dir, context, limit, true, interrupts)?;
        let mut env = interpreter_environment(env, private_dir);
        if let Some(folder) = options.module_dir {
            env.insert("PYTHONPATH".into(), folder.into());
        }
        if let Some(tag) = options.ownership_tag.filter(|tag| !tag.is_empty()) {
            let mut tags = env.remove(OsStr::new(OWNERSHIP_VAR)).unwrap_or_default();
            if !tags.is_empty() {
                tags.push(":");
            }
            tags.push(tag);
            env.insert(OWNERSHIP_VAR.into(), tags);
        }
        if let Some(path) = options.executable_path {
            env.insert(PRIVATE_EXECUTABLE_VAR.into(), path.into());
        }
        run_and_report(
            argv,
            root,
            &env,
            limit,
            Place::OwnSession(Stop::Kill),
            context,
            private_dir,
            interrupts,
        )
    })
}

/// The empty directories, and `bin/python3`. An error is `str(OSError)`.
fn prepare_interpreter(private_dir: &Path, python: &Path) -> Result<(), String> {
    for name in [PRIVATE_PYCACHE, PRIVATE_PYPATH, PRIVATE_BIN] {
        let path = private_dir.join(name);
        std::fs::create_dir(&path).map_err(|e| oserror_text(&e, Some(&path), None))?;
    }
    let link = private_dir.join(PRIVATE_BIN).join("python3");
    std::os::unix::fs::symlink(python, &link)
        .map_err(|e| oserror_text(&e, Some(python), Some(&link)))
}

/// `env` for an interpreter that loads nothing of the target. `PYTHONPATH` names an empty
/// directory instead of being absent: a script that appends to it would else leave an empty
/// entry, which is the working directory.
pub fn interpreter_environment(env: Environment, private_dir: &Path) -> Environment {
    let mut clean = env;
    clean.retain(|name, _| {
        let name = name.as_encoded_bytes();
        !name.starts_with(b"PYTHON")
            && !name.starts_with(b"BASH_FUNC_")
            && !matches!(name, b"BASH_ENV" | b"ENV" | b"SHELLOPTS" | b"BASHOPTS")
    });
    for name in [
        "PYTHONSAFEPATH",
        "PYTHONNOUSERSITE",
        "PYTHONDONTWRITEBYTECODE",
    ] {
        clean.insert(name.into(), "1".into());
    }
    let private = |name: &str| private_dir.join(name).into_os_string();
    clean.insert("PYTHONPYCACHEPREFIX".into(), private(PRIVATE_PYCACHE));
    clean.insert("PYTHONPATH".into(), private(PRIVATE_PYPATH));
    let mut path = private(PRIVATE_BIN);
    if let Some(old) = clean.get(OsStr::new("PATH")).filter(|old| !old.is_empty()) {
        path.push(":");
        path.push(old);
    }
    clean.insert("PATH".into(), path);
    clean
}

/// Run the program and put what it gave into `context`. The answer counts only when Git had no
/// filter program to run.
#[allow(clippy::too_many_arguments)]
fn run_and_report(
    argv: &[OsString],
    root: &Path,
    env: &Environment,
    limit: Limit,
    place: Place,
    context: &mut Context,
    private_dir: &Path,
    interrupts: &Interrupts,
) -> Res<Completed> {
    context.set("argv", texts(argv));
    let left = limit.remaining();
    let completed = match execute(argv, Some(root), env, Input::Null, left, place, interrupts) {
        Ok(completed) => completed,
        Err(Unfinished::TimedOut(output)) => return Err(timed_out(context, limit, &output).into()),
        Err(Unfinished::NotStarted(error)) => {
            let problem = error.message();
            return Err(context
                .error(
                    format!("{} could not be started: {problem}", context.query()),
                    "query_launch_failed",
                    vec![("error", text(problem))],
                )
                .into());
        }
        Err(Unfinished::Interrupted) => return Err(QueryError::Interrupted),
    };
    context.set("returncode", Value::int(completed.returncode));
    context.set("stdout_tail", text(tail(&completed.stdout)));
    context.set("stderr_tail", text(tail(&completed.stderr)));
    git_isolation::refuse_filters_git_would_run(private_dir, context)?;
    Ok(completed)
}

/// Why a program gave no status.
#[derive(Debug)]
pub enum Unfinished {
    /// With the output until then.
    TimedOut(Completed),
    /// The `OSError` or `ValueError` of the start.
    NotStarted(WorkflowError),
    Interrupted,
}

/// Start `argv` in `cwd` (ours for `None`) with `env` and collect its output.
pub(crate) fn execute(
    argv: &[OsString],
    cwd: Option<&Path>,
    env: &Environment,
    input: Input,
    timeout: Duration,
    place: Place,
    interrupts: &Interrupts,
) -> Result<Completed, Unfinished> {
    let not_started = |class, text| Unfinished::NotStarted(WorkflowError::builtin(class, text));
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| not_started("IndexError", "list index out of range".to_owned()))?;
    let path = env.get(OsStr::new("PATH"));
    let mut command = Command::new(program_for(program, path))
        .args(args)
        .env(env)
        .input(input)
        .place(place)
        .timeout(timeout);
    if let Some(cwd) = cwd {
        command = command.directory(cwd);
    }
    let finished = command.run(interrupts);
    let finished = finished.map_err(|error| unfinished(error, program, cwd))?;
    if finished.timed_out {
        return Err(Unfinished::TimedOut(finished.into()));
    }
    Ok(finished.into())
}

/// What Popen or a wait raises for `error`.
pub(crate) fn unfinished(error: process::Error, program: &OsStr, cwd: Option<&Path>) -> Unfinished {
    let not_started = |class, text| Unfinished::NotStarted(WorkflowError::builtin(class, text));
    match error {
        process::Error::Interrupted => Unfinished::Interrupted,
        process::Error::Os(e) => Unfinished::NotStarted(oserror(&e, None, None)),
        process::Error::Start(e) => {
            let Some(errno) = e.error.raw_os_error() else {
                let class = match e.part {
                    StartPart::Launcher => "OSError",
                    _ => "ValueError",
                };
                return not_started(class, e.error.to_string());
            };
            let problem = oserror_text(&e.error, None, None);
            let text = match (e.part, cwd) {
                // Python shows the `Path` that it was given.
                (StartPart::Directory, Some(cwd)) => {
                    format!("{problem}: PosixPath({})", py_repr_path(cwd))
                }
                (StartPart::Program, _) => {
                    let program = py_repr_code_points(&str_units(program.as_bytes()));
                    format!("{problem}: {program}")
                }
                _ => problem,
            };
            not_started(oserror_class(errno), text)
        }
    }
}

// ---------------------------------------------------------------------------
// The refusals.
// ---------------------------------------------------------------------------

fn timed_out(context: &Context, limit: Limit, output: &Completed) -> ControllerError {
    let (shown, value) = match limit.timeout {
        Timeout::Int(n) => (n.to_string(), Value::Int(n.to_string())),
        Timeout::Float(f) => (crate::pynum::float_repr(f), Value::Float(f)),
    };
    // The first program that runs out of time ends the run.
    let _ = context.timed_out.set(output.clone());
    context.error(
        format!("{} did not finish within {shown} s", context.query()),
        "query_timeout",
        vec![
            ("timeout", value),
            ("stdout_tail", text(tail(&output.stdout))),
            ("stderr_tail", text(tail(&output.stderr))),
        ],
    )
}

fn private_copy_failed(context: &Context, action: &str, problem: &str) -> QueryError {
    context
        .error(
            format!("{} failed: could not {action} ({problem})", context.query()),
            "query_private_copy_failed",
            vec![("action", text(action)), ("error", text(problem))],
        )
        .into()
}

/// `except (OSError, RuntimeContainmentError)` around a write into the private directory.
fn copy_failed(context: &Context, action: &str, error: Raised) -> QueryError {
    match error {
        Raised::Exception(e) if !e.is_a("OSError") => QueryError::Raised(e),
        Raised::Refusal(e) if !e.kind.is_a(ErrorKind::RuntimeContainmentError) => e.into(),
        other => private_copy_failed(context, action, &other.to_string()),
    }
}

/// The last line that is not blank: the exception line of a traceback.
fn last_line(output: &[u8]) -> String {
    last_line_of(&tail(output))
}

pub(crate) fn last_line_of(text: &str) -> String {
    let lines = splitlines(text, false);
    let last = lines.iter().rev().map(|line| py_strip(line));
    let last = last.into_iter().find(|line| !line.is_empty());
    last.unwrap_or_default().chars().take(500).collect()
}

fn tail(output: &[u8]) -> String {
    tail_of(&String::from_utf8_lossy(output)).to_owned()
}

/// `text[-4000:]`
pub(crate) fn tail_of(text: &str) -> &str {
    let start = text.char_indices().rev().nth(OUTPUT_TAIL_CHARS - 1);
    start.map_or(text, |(at, _)| &text[at..])
}

/// `str(path)`
fn path_value(path: &Path) -> Value {
    text(path_text(path))
}

/// `Path(os.fsdecode(output.rstrip(b"\n")))`, a line that Git printed.
fn printed_path(output: &[u8]) -> PathBuf {
    let end = output
        .iter()
        .rposition(|b| *b != b'\n')
        .map_or(0, |i| i + 1);
    PathBuf::from(OsStr::from_bytes(&output[..end]))
}
