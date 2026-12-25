//! Port of `workflow_manager/compatibility.py`: release versions, the printed commands, the
//! hermetic Git runner, the reader and the read-only destinations here; the release tables in
//! `releases` and the report in `report`.
//!
//! Git's standard input, the environment and the paths are bytes here as in Python. Text that
//! is printed shows a byte that is not UTF-8 as its surrogate escape.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::{py_int_from_str, PyInt};
use workflow_core::pyfmt::os;
use workflow_core::pyfmt::{
    decode_text_mode, is_decimal, posixpath, py_repr_str, py_strip, splitlines,
};
use workflow_core::sys_access::writable_and_searchable;
use workflow_pyvalue::value::Value;

use crate::child_env::child_env;
use crate::installation::{self, Installation, InstallationError};
use crate::pyops::shell_quoted;
use crate::release::{self, Natural, ReleaseError, STATE_TEMPLATES};
use crate::source::{self, Environ};

mod releases;
mod report;

pub use releases::*;
pub use report::*;

pub const GOVERNING_VERSIONS: [&str; 3] = ["1", "2.1", "2.2"];
pub const STATE_SCHEMA_VERSION: i64 = 1;
pub const STATE_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
pub const CONFIG_PATH: &str = "docs/ai-workflow/WORKFLOW_CONFIG.json";
pub const GATE_POLICY_PATH: &str = "docs/ai-workflow/GATE_POLICY.json";
pub const INSTALLATION_RECORD_PATH: &str = ".workflow-manager/installation.json";
pub const CLAIMS_RELDIR: &str = "ai-workflow/checkpoint-claims";

/// Phases before implementation starts.
pub const PLAN_PHASES: [&str; 7] = [
    "PLANNING",
    "SELF_REVIEWING_PLAN",
    "AWAITING_EXTERNAL_PLAN_REVIEW",
    "REVISING_PLAN",
    "AWAITING_LOCAL_PLAN_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
    "AWAITING_PLAN_APPROVAL",
];
pub const IMPLEMENTING_OR_LATER_PHASES: [&str; 11] = [
    "IMPLEMENTING",
    "SELF_REVIEWING_IMPLEMENTATION",
    "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW",
    "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
    "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
    "APPLYING_REVIEW_FEEDBACK",
    "AWAITING_TECHNICAL_APPROVAL",
    "AWAITING_FUNCTIONAL_REVIEW",
    "FIXING_FUNCTIONAL_FINDINGS",
    "AWAITING_USER_ACCEPTANCE",
    "AMENDING_PLAN",
];
pub const NON_ACTIVE_EXEMPT_PHASES: [&str; 2] = ["MILESTONE_COMPLETE", "LEGACY_READY"];
pub const AMBIENT_EXCLUDED_PATHS: [&str; 1] = [INSTALLATION_RECORD_PATH];
/// The gate stays human whatever the policy says: gate, governing versions.
pub const ALWAYS_HUMAN_GATES: [(&str, &[&str]); 3] = [
    ("plan_approval", &["1"]),
    ("technical_approval", &["1", "2.1"]),
    ("acceptance", &[]),
];
/// The release that stops creating work items under a "2.1" default, and the next step it prints.
pub const RETIRED_DEFAULT_FROM: &str = "2.10.0";
pub const RETIRED_DEFAULT_NEXT_STEP: &str = "Set `default_workflow_version` to \"2.2\" in `docs/ai-workflow/WORKFLOW_CONFIG.json` (with \"2.2\" in `supported_versions`), commit it with the trailer `Workflow-Activation: 2.2`, then run the command again. Existing \"2.1\" work items are not affected.";
pub const NOT_MANAGED_PROBLEM: &str = "the repository is not managed (no installation record)";

fn is_known_phase(phase: &str) -> bool {
    PLAN_PHASES.contains(&phase)
        || IMPLEMENTING_OR_LATER_PHASES.contains(&phase)
        || NON_ACTIVE_EXEMPT_PHASES.contains(&phase)
}

/// `WORK_ITEM_ID_RE.match`. Its `$` also matches before one final newline.
pub fn is_work_item_id(id: &str) -> bool {
    let id = id.strip_suffix('\n').unwrap_or(id).as_bytes();
    let word = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=64).contains(&id.len())
        && word(&id[0])
        && id[1..].iter().all(|b| word(b) || b"_-".contains(b))
}

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

/// `"2.5.1"` as `(2, 5, 1)`; a `ValueError` for anything else.
pub fn version_key(version: &Value) -> Result<Vec<Natural>, WorkflowError> {
    let number = |part: &str| !part.is_empty() && part.chars().all(is_decimal);
    if !matches!(version, Value::Str(text) if text.split('.').all(number)) {
        let message = format!("not a release version: {}", version.py_repr()?);
        return Err(WorkflowError::builtin("ValueError", message));
    }
    release::parse_version_tuple(version).map_err(|error| match error {
        ReleaseError::Python(error) => error,
        ReleaseError::Integrity(error) => WorkflowError::builtin("ValueError", error.message),
    })
}

pub fn lt(a: &Value, b: &Value) -> Result<bool, WorkflowError> {
    Ok(version_key(a)? < version_key(b)?)
}

pub fn le(a: &Value, b: &Value) -> Result<bool, WorkflowError> {
    Ok(version_key(a)? <= version_key(b)?)
}

/// The installation record's release when it is one strict `X.Y.Z`.
pub fn recorded_release(installation: Option<&Installation>) -> Option<String> {
    let name = &installation?.workflow_version;
    match name {
        Value::Str(text) if source::is_strict_version(text) => Some(text.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Rendering commands
// ---------------------------------------------------------------------------

/// How a printed command is validated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Manager,
    Git,
    Slash,
}

impl Family {
    pub fn as_str(self) -> &'static str {
        match self {
            Family::Manager => "manager",
            Family::Git => "git",
            Family::Slash => "slash",
        }
    }

    pub fn named(name: &str) -> Result<Self, WorkflowError> {
        let all = [Family::Manager, Family::Git, Family::Slash];
        all.into_iter()
            .find(|family| family.as_str() == name)
            .ok_or_else(|| {
                let message = format!("unknown command family {}", py_repr_str(name));
                WorkflowError::builtin("ValueError", message)
            })
    }
}

/// A command the report prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub family: Family,
    pub argv: Vec<String>,
    pub note: String,
}

impl Command {
    fn new(family: Family, argv: Vec<String>) -> Self {
        Command {
            family,
            argv,
            note: String::new(),
        }
    }

    pub fn render(&self) -> String {
        render_command(&self.argv)
    }
}

/// The shell line for an argv (`shlex.join`).
pub fn render_command(argv: &[String]) -> String {
    let quoted: Vec<String> = argv.iter().map(|arg| shell_quoted(arg)).collect();
    quoted.join(" ")
}

/// Global options the operator gave, as pairs such as `("--release-source", S)`.
pub type Options = Vec<(String, String)>;

/// A global option as argv: one word when the value starts with a hyphen.
fn option(flag: &str, value: &str) -> Vec<String> {
    if value.starts_with('-') {
        vec![format!("{flag}={value}")]
    } else {
        vec![flag.to_owned(), value.to_owned()]
    }
}

/// `workflow-manager [global options] <args> [--] [target]`; `None` for a command that
/// writes while `withheld`.
pub fn manager_command(
    args: &[String],
    release_version: Option<&str>,
    withheld: bool,
    target: Option<&str>,
    options: &[(String, String)],
) -> Option<Command> {
    let writes = args
        .first()
        .is_some_and(|a| a == "update" || a == "bootstrap")
        && !args.iter().any(|a| a == "--dry-run");
    if withheld && writes {
        return None;
    }
    let mut argv = vec!["workflow-manager".to_owned()];
    if let Some(version) = release_version.filter(|v| !v.is_empty()) {
        argv.extend(option("--release-version", version));
    }
    for (flag, value) in options {
        argv.extend(option(flag, value));
    }
    argv.extend_from_slice(args);
    if let Some(target) = target {
        if target.starts_with('-') {
            argv.push("--".to_owned());
        }
        argv.push(target.to_owned());
    }
    Some(Command::new(Family::Manager, argv))
}

/// Every "run it again" instruction.
pub fn rerun_phrase(
    withheld: bool,
    command_is_write: bool,
    page_url: &str,
    phrase: &str,
) -> String {
    if withheld && command_is_write {
        return format!(
            "do not run it again until the Workflow data named above is back in place \
             ({page_url})"
        );
    }
    phrase.to_owned()
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// `git -C target ...`; an inspection command never fetches a promised object.
pub fn git_command(target: &Path, args: &[String], inspection: bool) -> Command {
    git_command_text(&os::path_text(target), args, inspection)
}

/// [`git_command`] on a repository given as text, which is printed as it is.
pub(crate) fn git_command_text(target: &str, args: &[String], inspection: bool) -> Command {
    let target = target.to_owned();
    let mut argv = if inspection {
        let mut argv = owned(&["env", "GIT_NO_LAZY_FETCH=1", "git", "-C"]);
        argv.extend([target, "--no-optional-locks".to_owned()]);
        argv
    } else {
        vec!["git".to_owned(), "-C".to_owned(), target]
    };
    argv.extend_from_slice(args);
    Command::new(Family::Git, argv)
}

/// `git init X`.
pub fn git_init_command(target: &Path) -> Command {
    git_init_command_text(&os::path_text(target))
}

pub(crate) fn git_init_command_text(path: &str) -> Command {
    let mut argv = owned(&["git", "init"]);
    if path.starts_with('-') {
        argv.push("--".to_owned());
    }
    argv.push(path.to_owned());
    Command::new(Family::Git, argv)
}

pub fn slash_command(name: &str, args: &[String]) -> Command {
    let mut argv = vec![format!("/{name}")];
    argv.extend_from_slice(args);
    Command::new(Family::Slash, argv)
}

// ---------------------------------------------------------------------------
// Git, hermetically
// ---------------------------------------------------------------------------

pub const GIT_TIMEOUT_SECONDS: u64 = 10;
const GIT_CONFIG_FLAGS: [&str; 11] = [
    "--no-optional-locks",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "core.hooksPath=/dev/null",
];
const GIT_ENVIRONMENT: [(&str, &str); 3] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
];
/// Variables that point Git at another repository than `git -C <target>` names.
const REPOSITORY_SELECTORS: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// `returncode` is `None` when git could not be run or timed out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitResult {
    pub returncode: Option<i32>,
    pub stdout: String,
}

impl GitResult {
    pub fn ok(&self) -> bool {
        self.returncode == Some(0)
    }
}

pub fn git_argv(repo: &Path, args: &[&str]) -> Vec<OsString> {
    let repo = os::py_normalize(repo).into_os_string();
    let mut argv = vec!["git".into(), "-C".into(), repo];
    argv.extend(GIT_CONFIG_FLAGS.iter().chain(args).map(OsString::from));
    argv
}

pub type Environment = BTreeMap<OsString, OsString>;

/// CPython sets `LC_CTYPE` in its own environment when it starts in the C or POSIX locale, so
/// the published Manager's Git receives it. (A locale that is named but not installed is not
/// detected here.)
fn coerce_c_locale(env: &mut Environment) {
    let set = |key: &str| env.get(OsStr::new(key)).filter(|value| !value.is_empty());
    if set("LC_ALL").is_some() || set("PYTHONCOERCECLOCALE").is_some_and(|v| v == "0") {
        return;
    }
    let ctype = set("LC_CTYPE").or_else(|| set("LANG"));
    if ctype.is_none_or(|name| name == "C" || name == "POSIX") {
        env.insert("LC_CTYPE".into(), "C.UTF-8".into());
    }
}

/// The hermetic environment made from `inherited`.
fn hermetic(
    mut env: Environment,
    extra_config: &[(String, String)],
    drop_config_parameters: bool,
) -> Environment {
    coerce_c_locale(&mut env);
    for name in REPOSITORY_SELECTORS {
        env.remove(OsStr::new(name));
    }
    if drop_config_parameters {
        env.remove(OsStr::new("GIT_CONFIG_PARAMETERS"));
    }
    for (name, value) in GIT_ENVIRONMENT {
        env.insert(name.into(), value.into());
    }
    if !extra_config.is_empty() {
        let found = env.get(OsStr::new("GIT_CONFIG_COUNT"));
        let count = match found.map(|v| v.to_str()) {
            None => Some("0"),
            Some(text) => text,
        };
        // `max(int(count), 0)`, and 0 for a `ValueError`; the count is not bounded.
        let mut index = count
            .and_then(|text| py_int_from_str(text).ok())
            .filter(|n| !n.neg)
            .unwrap_or(PyInt::from_u64(0));
        for (key, value) in extra_config {
            let n = &index.digits;
            env.insert(format!("GIT_CONFIG_KEY_{n}").into(), key.into());
            env.insert(format!("GIT_CONFIG_VALUE_{n}").into(), value.into());
            index = index.plus_one();
        }
        env.insert("GIT_CONFIG_COUNT".into(), index.digits.into());
    }
    env
}

/// The environment Git runs in on `target`: [`child_env`] without the variables that select
/// another repository, plus the fixed settings and `extra_config`.
pub fn git_env(
    target: &Path,
    extra_config: &[(String, String)],
    drop_config_parameters: bool,
) -> Environment {
    hermetic(child_env(target), extra_config, drop_config_parameters)
}

/// `subprocess.Popen`'s search of the child's `PATH`: the first entry that starts wins.
fn spawn(argv: &[OsString], env: &Environment, piped: bool) -> Option<std::process::Child> {
    let path = env.get(OsStr::new("PATH"));
    let path = path.map_or(b"/bin:/usr/bin".as_slice(), |p| p.as_bytes());
    path.split(|b| *b == b':').find_map(|directory| {
        let directory = if directory.is_empty() {
            b".".as_slice()
        } else {
            directory
        };
        let program = [directory, b"/", argv[0].as_bytes()].concat();
        let mut command = Process::new(OsString::from_vec(program));
        command.arg0(&argv[0]).args(&argv[1..]);
        command.env_clear().envs(env);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        if piped {
            command.stdin(Stdio::piped());
        }
        command.spawn().ok()
    })
}

/// `subprocess.run(..., capture_output=True, timeout=...)`: exit status (or minus the signal),
/// standard output and standard error. `None` when the program did not run or ran too long.
fn communicate(
    argv: &[OsString],
    env: &Environment,
    input: Option<Vec<u8>>,
    timeout: Duration,
) -> Option<(i32, Vec<u8>, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    let mut child = spawn(argv, env, input.is_some())?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        // A child that exits early closes the pipe, which Python ignores too.
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let (send, receive) = mpsc::channel();
    let pipes: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take()?),
        Box::new(child.stderr.take()?),
    ];
    for (index, mut pipe) in pipes.into_iter().enumerate() {
        let send = send.clone();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            let _ = send.send((index, bytes));
        });
    }
    let mut outputs = [Vec::new(), Vec::new()];
    let mut status = None;
    let finished = (0..2).all(|_| {
        let left = deadline.saturating_duration_since(Instant::now());
        let received = receive.recv_timeout(left);
        received.map(|(i, bytes)| outputs[i] = bytes).is_ok()
    });
    while finished && status.is_none() && Instant::now() < deadline {
        status = child.try_wait().ok()?;
        if status.is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let code = status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(1));
    let [stdout, stderr] = outputs;
    Some((code, stdout, stderr))
}

/// The one Git entry point of the read-only paths. `raw` is for `-z` output that carries
/// paths: bytes mapped one to one through latin-1, on standard input too. Text mode decodes
/// strict UTF-8 with universal newlines, and a failure of either stream is a failed call.
pub fn run_git(repo: &Path, args: &[&str], stdin: Option<&str>, raw: bool) -> GitResult {
    let env = git_env(repo, &[], false);
    let failed = GitResult {
        returncode: None,
        stdout: String::new(),
    };
    let input = match stdin {
        Some(text) if raw => {
            let latin1: Result<Vec<u8>, _> = text.chars().map(u8::try_from).collect();
            let Ok(bytes) = latin1 else {
                return failed;
            };
            Some(bytes)
        }
        other => other.map(|text| text.as_bytes().to_vec()),
    };
    let timeout = Duration::from_secs(GIT_TIMEOUT_SECONDS);
    let Some((code, stdout, stderr)) = communicate(&git_argv(repo, args), &env, input, timeout)
    else {
        return failed;
    };
    let stdout = if raw {
        stdout.into_iter().map(char::from).collect()
    } else {
        match (decode_text_mode(&stdout), decode_text_mode(&stderr)) {
            (Ok(stdout), Ok(_)) => stdout,
            _ => return failed,
        }
    };
    GitResult {
        returncode: Some(code),
        stdout,
    }
}

fn git(repo: &Path, args: &[&str]) -> GitResult {
    run_git(repo, args, None, false)
}

// ---------------------------------------------------------------------------
// Facts
// ---------------------------------------------------------------------------

/// One stage's classification sets from an artifacts file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageDeclarations {
    pub protected_paths: BTreeSet<String>,
    pub protected_prefixes: Vec<String>,
    pub excluded_paths: BTreeSet<String>,
    pub excluded_prefixes: Vec<String>,
}

/// What `<id>-artifacts.json` declares: `None` for a stage it lacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemDeclarations {
    pub plan_stage: Option<StageDeclarations>,
    pub implementation_stage: Option<StageDeclarations>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkItemFacts {
    pub id: String,
    pub phase: String,
    pub governing: String,
    pub work_item_type: Option<String>,
    pub parent: Option<String>,
    pub entry: Value,
    /// `None`: the file is missing or unreadable.
    pub declarations: Option<ItemDeclarations>,
    pub registry_ids: Vec<String>,
}

impl WorkItemFacts {
    pub fn active(&self) -> bool {
        self.phase != "MILESTONE_COMPLETE"
    }

    pub fn legacy(&self) -> bool {
        self.governing == "1" || self.phase == "LEGACY_READY"
    }

    /// An unrecognised phase counts, the cautious side.
    pub fn implementing_or_later(&self) -> bool {
        IMPLEMENTING_OR_LATER_PHASES.contains(&self.phase.as_str()) || !is_known_phase(&self.phase)
    }
}

type OptionsForRelease = dyn Fn(Option<&str>) -> Options;

/// The global options the operator gave, as a function of the version a printed command uses.
#[derive(Clone)]
pub struct OptionsFor(pub Rc<OptionsForRelease>);

impl Default for OptionsFor {
    fn default() -> Self {
        OptionsFor(Rc::new(|_| Vec::new()))
    }
}

impl fmt::Debug for OptionsFor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OptionsFor")
    }
}

#[derive(Clone, Debug, Default)]
pub struct RepositoryFacts {
    pub target: PathBuf,
    pub managed: bool,
    pub installation: Option<Installation>,
    pub installation_error: Option<String>,
    pub config_default: Option<String>,
    pub gate_policy_present: bool,
    pub state: Option<Value>,
    pub active_work_item_id: Option<String>,
    pub items: Vec<WorkItemFacts>,
    pub plan_inputs_dirs: Vec<String>,
    pub dirty: Option<bool>,
    pub worktree_count: Option<usize>,
    pub retirement_trailer: Option<bool>,
    pub activation_trailer: Option<bool>,
    pub amendment_witnesses: Option<Vec<String>>,
    pub partial_clone: bool,
    /// The state templates absent from the working tree.
    pub missing_templates: Vec<&'static str>,
    /// Whether the target holds Workflow data.
    pub holds_data: bool,
    pub options_for: OptionsFor,
    /// Reasons an inspection could not be completed: each is a finding.
    pub problems: Vec<String>,
}

impl RepositoryFacts {
    pub fn inspection_complete(&self) -> bool {
        self.problems.is_empty()
    }
}

fn read_json(path: &Path) -> Result<Value, WorkflowError> {
    release::read_json(path)
}

/// `except (OSError, ValueError)`.
fn is_read_failure(error: &WorkflowError) -> bool {
    error.is_a("OSError") || error.is_a("ValueError")
}

/// `_read_json` where the Python catches `(OSError, ValueError)`: any other error passes.
fn try_json(path: &Path) -> Result<Result<Value, WorkflowError>, WorkflowError> {
    match read_json(path) {
        Err(error) if !is_read_failure(&error) => Err(error),
        read => Ok(read),
    }
}

/// `target / relative`.
fn below(target: &Path, relative: &str) -> PathBuf {
    os::py_join(target, Path::new(relative))
}

fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|found| found.is_dir())
}

/// `repr(value)` of a value that a document held, which cannot fail.
fn repr(value: &Value) -> String {
    value.py_repr().unwrap_or_default()
}

/// `value.get(key)` of a dict, `None` for a missing key.
fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::None)
}

fn text(value: &Value) -> Option<&str> {
    match value {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

/// A declaration's paths: a list, or a mapping from path to reason.
fn string_set(value: &Value) -> BTreeSet<String> {
    match value {
        Value::Dict(items) => items.iter().map(|(key, _)| key.clone()).collect(),
        Value::List(items) => items.iter().filter_map(text).map(str::to_owned).collect(),
        _ => BTreeSet::new(),
    }
}

pub(crate) fn stage(data: &Value) -> Option<StageDeclarations> {
    let set = |key: &str| string_set(get(data, key));
    matches!(data, Value::Dict(_)).then(|| StageDeclarations {
        protected_paths: set("protected_paths"),
        protected_prefixes: set("protected_prefixes").into_iter().collect(),
        excluded_paths: set("excluded_paths"),
        excluded_prefixes: set("excluded_prefixes").into_iter().collect(),
    })
}

pub fn artifacts_relpath(work_item_id: &str) -> Result<String, WorkflowError> {
    if !is_work_item_id(work_item_id) {
        let id = py_repr_str(work_item_id);
        let message = format!("not a valid work item id: {id}");
        return Err(WorkflowError::builtin("ValueError", message));
    }
    Ok(format!(
        "docs/ai-workflow/registry/{work_item_id}-artifacts.json"
    ))
}

/// The parsed JSON of an item's registry or mapping file. A file that exists and cannot be
/// read as the expected object is a `problems` entry; an absent one is not.
fn damaged_declaration(
    target: &Path,
    relative: &str,
    problems: &mut Vec<String>,
    objects: bool,
) -> Result<Option<Value>, WorkflowError> {
    let path = below(target, relative);
    if !lexists(&path) {
        return Ok(None);
    }
    let data = match try_json(&path)? {
        Ok(data) => data,
        Err(error) => {
            let error = error.message();
            problems.push(format!("{relative} cannot be read as JSON ({error})"));
            return Ok(None);
        }
    };
    let understood = matches!(data, Value::Dict(_))
        && (!objects
            || match data.get("checkpoints") {
                None => true,
                Some(Value::List(all)) => all.iter().all(|c| matches!(c, Value::Dict(_))),
                Some(_) => false,
            });
    if !understood {
        problems.push(format!(
            "{relative} is not the JSON object this report understands"
        ));
        return Ok(None);
    }
    Ok(Some(data))
}

fn registry_ids(
    target: &Path,
    work_item_id: &str,
    entry: &Value,
    problems: &mut Vec<String>,
    active: bool,
) -> Result<Vec<String>, WorkflowError> {
    let mut ids = match get(entry, "checkpoints") {
        value @ Value::Dict(_) => string_set(value),
        _ => BTreeSet::new(),
    };
    let relative = format!("docs/ai-workflow/registry/{work_item_id}-registry.json");
    let data = if active {
        let data = damaged_declaration(target, &relative, problems, true)?;
        let mapping = format!("docs/ai-workflow/requirements/{work_item_id}-mapping.json");
        damaged_declaration(target, &mapping, problems, false)?;
        data
    } else {
        try_json(&below(target, &relative))?.ok()
    };
    if let Some(Value::List(checkpoints)) = data.as_ref().and_then(|d| d.get("checkpoints")) {
        let found = checkpoints
            .iter()
            .filter_map(|c| c.get("id").and_then(text));
        ids.extend(found.map(str::to_owned));
    }
    Ok(ids.into_iter().collect())
}

fn load_declarations(
    target: &Path,
    work_item_id: &str,
) -> Result<Option<ItemDeclarations>, WorkflowError> {
    let path = below(target, &artifacts_relpath(work_item_id)?);
    Ok(match try_json(&path)? {
        Ok(data @ Value::Dict(_)) => Some(ItemDeclarations {
            plan_stage: stage(get(&data, "plan_stage")),
            implementation_stage: stage(get(&data, "implementation_stage")),
        }),
        _ => None,
    })
}

struct ItemCore {
    phase: String,
    governing: String,
    work_item_type: Option<String>,
    parent: Option<String>,
}

/// The validation of one `work_items` entry, or `None` when it is skipped.
fn item_core(wid: &str, entry: &Value, problems: &mut Vec<String>) -> Option<ItemCore> {
    let name = py_repr_str(wid);
    if !matches!(entry, Value::Dict(_)) {
        problems.push(format!("work item {name} is not an object"));
        return None;
    }
    let Some(phase) = text(get(entry, "phase")) else {
        problems.push(format!("work item {name} has no phase"));
        return None;
    };
    let given = get(entry, "governing_workflow_version");
    let Some(governing) = text(given).filter(|g| GOVERNING_VERSIONS.contains(g)) else {
        problems.push(format!(
            "work item {name} has governing_workflow_version {}, not one of {}",
            repr(given),
            GOVERNING_VERSIONS.join(", ")
        ));
        return None;
    };
    if !is_known_phase(phase) {
        problems.push(format!(
            "work item {name} is in unknown phase {}; treated as implementing or later",
            py_repr_str(phase)
        ));
    }
    let mut optional = |key: &str| match get(entry, key) {
        Value::None => None,
        Value::Str(value) => Some(value.clone()),
        _ => {
            problems.push(format!("work item {name} has a {key} that is not text"));
            None
        }
    };
    let work_item_type = optional("work_item_type");
    let parent = optional("parent_work_item_id");
    if !is_work_item_id(wid) {
        problems.push(format!(
            "work item id {name} is not a valid id; its declarations were not read"
        ));
    }
    Some(ItemCore {
        phase: phase.to_owned(),
        governing: governing.to_owned(),
        work_item_type,
        parent,
    })
}

fn sorted_items(work_items: &[(String, Value)]) -> Vec<&(String, Value)> {
    let mut items: Vec<_> = work_items.iter().collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items
}

fn read_items(
    target: &Path,
    state: &Value,
    problems: &mut Vec<String>,
) -> Result<Vec<WorkItemFacts>, WorkflowError> {
    let Value::Dict(work_items) = get(state, "work_items") else {
        problems.push(format!("{STATE_PATH} has no work_items object"));
        return Ok(Vec::new());
    };
    let mut items = Vec::new();
    for (wid, entry) in sorted_items(work_items) {
        let Some(core) = item_core(wid, entry, problems) else {
            continue;
        };
        let valid = is_work_item_id(wid);
        let declarations = if valid {
            load_declarations(target, wid)?
        } else {
            None
        };
        let active = valid && core.phase != "MILESTONE_COMPLETE";
        items.push(WorkItemFacts {
            id: wid.clone(),
            registry_ids: registry_ids(target, wid, entry, problems, active)?,
            phase: core.phase,
            governing: core.governing,
            work_item_type: core.work_item_type,
            parent: core.parent,
            entry: entry.clone(),
            declarations,
        });
    }
    Ok(items)
}

/// How `read_work_items` found the state file.
pub const STATE_READ: &str = "read";
pub const STATE_MISSING: &str = "missing";
pub const STATE_UNREADABLE: &str = "unreadable";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InFlightItem {
    pub id: String,
    pub phase: String,
    pub work_item_type: Option<String>,
    pub governing: String,
    pub known_phase: bool,
}

/// What `status` says is in flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkInFlight {
    pub state_read: String,
    pub items: Vec<InFlightItem>,
    pub problems: Vec<String>,
    pub active_work_item_id: Option<String>,
}

impl WorkInFlight {
    pub fn new(state_read: &str) -> Self {
        WorkInFlight {
            state_read: state_read.to_owned(),
            items: Vec::new(),
            problems: Vec::new(),
            active_work_item_id: None,
        }
    }
}

/// The work items in flight, from the state file alone. An error is one Python does not catch.
pub fn read_work_items(target: &Path) -> Result<WorkInFlight, WorkflowError> {
    let path = below(target, STATE_PATH);
    if !os::py_exists(&path) {
        return Ok(WorkInFlight::new(STATE_MISSING));
    }
    let state = match try_json(&path)? {
        Ok(state @ Value::Dict(_))
            if *get(&state, "schema_version") == Value::int(STATE_SCHEMA_VERSION) =>
        {
            state
        }
        _ => return Ok(WorkInFlight::new(STATE_UNREADABLE)),
    };
    let mut flight = WorkInFlight::new(STATE_READ);
    let Value::Dict(work_items) = get(&state, "work_items") else {
        let problem = format!("{STATE_PATH} has no work_items object");
        flight.problems.push(problem);
        return Ok(flight);
    };
    for (wid, entry) in sorted_items(work_items) {
        let Some(core) = item_core(wid, entry, &mut flight.problems) else {
            continue;
        };
        if core.phase == "MILESTONE_COMPLETE" {
            continue;
        }
        flight.items.push(InFlightItem {
            id: wid.clone(),
            known_phase: is_known_phase(&core.phase),
            phase: core.phase,
            work_item_type: core.work_item_type,
            governing: core.governing,
        });
    }
    flight.active_work_item_id = text(get(&state, "active_work_item_id")).map(str::to_owned);
    Ok(flight)
}

/// The block lists at most this many items.
pub const IN_FLIGHT_LIMIT: usize = 10;

/// The `work in flight` block of `status`.
pub fn render_work_in_flight(
    flight: &WorkInFlight,
    target: &str,
    options: &[(String, String)],
) -> Vec<String> {
    let doctor = manager_command(&owned(&["doctor"]), None, false, Some(target), options)
        .map_or_else(String::new, |command| command.render());
    if flight.state_read == STATE_MISSING {
        let name = os::py_name(Path::new(STATE_PATH));
        return vec![format!(
            "  work in flight: unknown ({name} is missing; {doctor} says what to do)"
        )];
    }
    if flight.state_read == STATE_UNREADABLE {
        return vec![format!(
            "  work in flight: could not be read ({doctor} says why)"
        )];
    }
    let mut lines = Vec::new();
    let shown = &flight.items[..flight.items.len().min(IN_FLIGHT_LIMIT)];
    if !flight.items.is_empty() {
        let count = flight.items.len();
        let plural = if count == 1 { "" } else { "s" };
        lines.push(format!(
            "  work in flight: {count} active work item{plural}"
        ));
        let widest = |f: fn(&InFlightItem) -> &str| {
            shown
                .iter()
                .map(|i| f(i).chars().count())
                .max()
                .unwrap_or(0)
        };
        let width = widest(|i| &i.id);
        let phase_width = widest(|i| &i.phase);
        for item in shown {
            let active = flight.active_work_item_id.as_ref() == Some(&item.id);
            let mark = if active { "  (active)" } else { "" };
            let unknown = if item.known_phase {
                ""
            } else {
                "  (unknown phase)"
            };
            let kind = item.work_item_type.as_deref().filter(|t| !t.is_empty());
            let kind = kind.unwrap_or("-");
            let (id, phase, governing) = (&item.id, &item.phase, &item.governing);
            lines.push(format!(
                "    {id:<width$}  {phase:<phase_width$}  {kind:<8}  governing {governing}\
                 {mark}{unknown}"
            ));
        }
        if count > shown.len() {
            lines.push(format!("    and {} more", count - shown.len()));
        }
    } else if !flight.problems.is_empty() {
        lines.push("  work in flight: nothing could be listed".to_owned());
    } else {
        lines.push("  work in flight: none".to_owned());
    }
    if let Some(first) = flight.problems.first() {
        lines.push(format!(
            "  inspection incomplete: {} problem(s) ({first}); {doctor} lists them",
            flight.problems.len()
        ));
    }
    lines
}

/// Reads a repository, writing nothing. An unreadable part becomes a `problems` entry; an
/// error is one Python does not catch.
pub fn read_repository(target: &Path) -> Result<RepositoryFacts, WorkflowError> {
    let target = os::py_normalize(target);
    let mut facts = RepositoryFacts {
        target: target.clone(),
        managed: installation::is_managed(&target),
        ..RepositoryFacts::default()
    };
    if facts.managed {
        let unread = |why: &str| format!("the installation record cannot be read ({why})");
        match Installation::read(&target) {
            Ok(record) => facts.installation = Some(record),
            Err(error) => {
                facts.installation_error = Some(match error {
                    InstallationError::Corrupt(message) => message,
                    InstallationError::UnsupportedSchema(error) => unread(&error.message),
                    InstallationError::NotInstalled(message) => unread(&message),
                    InstallationError::Python(e) if is_read_failure(&e) => unread(e.message()),
                    InstallationError::Python(e) => return Err(e),
                });
            }
        }
    } else {
        facts.problems.push(NOT_MANAGED_PROBLEM.to_owned());
    }
    facts.missing_templates = missing_templates(&target);
    facts.holds_data = holds_data(&target);
    read_config(&target, &mut facts)?;
    facts.gate_policy_present = os::py_exists(&below(&target, GATE_POLICY_PATH));
    read_state(&target, &mut facts)?;
    read_plan_inputs(&target, &mut facts);
    read_git(&target, &mut facts);
    Ok(facts)
}

fn read_config(target: &Path, facts: &mut RepositoryFacts) -> Result<(), WorkflowError> {
    let path = below(target, CONFIG_PATH);
    if !os::py_exists(&path) {
        return Ok(());
    }
    let unread = |why: &str| format!("{CONFIG_PATH} cannot be read ({why})");
    let data = match try_json(&path)? {
        Ok(data @ Value::Dict(_)) => data,
        Ok(other) => {
            let name = other.type_name();
            let why = format!("'{name}' object has no attribute 'get'");
            facts.problems.push(unread(&why));
            return Ok(());
        }
        Err(error) => {
            facts.problems.push(unread(error.message()));
            return Ok(());
        }
    };
    match get(&data, "default_workflow_version") {
        Value::None => {}
        Value::Str(default) => facts.config_default = Some(default.clone()),
        _ => facts.problems.push(format!(
            "{CONFIG_PATH} has a default_workflow_version that is not text"
        )),
    }
    Ok(())
}

fn read_state(target: &Path, facts: &mut RepositoryFacts) -> Result<(), WorkflowError> {
    let path = below(target, STATE_PATH);
    if !os::py_exists(&path) {
        if facts.managed {
            let problem = format!("{STATE_PATH} is missing from a managed repository");
            facts.problems.push(problem);
        }
        return Ok(());
    }
    let state = match try_json(&path)? {
        Ok(state) => state,
        Err(error) => {
            let error = error.message();
            let problem = format!("{STATE_PATH} cannot be read as JSON ({error})");
            facts.problems.push(problem);
            return Ok(());
        }
    };
    if !matches!(state, Value::Dict(_)) {
        let problem = format!("{STATE_PATH} is not a JSON object");
        facts.problems.push(problem);
        return Ok(());
    }
    let version = get(&state, "schema_version");
    if *version != Value::int(STATE_SCHEMA_VERSION) {
        facts.problems.push(format!(
            "{STATE_PATH} has schema_version {}; this report understands {STATE_SCHEMA_VERSION}",
            repr(version)
        ));
        return Ok(());
    }
    facts.active_work_item_id = text(get(&state, "active_work_item_id")).map(str::to_owned);
    facts.items = read_items(target, &state, &mut facts.problems)?;
    facts.state = Some(state);
    Ok(())
}

fn read_plan_inputs(target: &Path, facts: &mut RepositoryFacts) {
    for item in &facts.items {
        let relative = format!(".ai-review/{}/plan-inputs", item.id);
        if is_work_item_id(&item.id) && is_dir(&below(target, &relative)) {
            facts.plan_inputs_dirs.push(relative);
        }
    }
}

/// The path `git rev-parse <flag>` prints, byte-exact, resolved against the target.
pub(crate) fn git_path(target: &Path, flag: &str) -> Option<PathBuf> {
    let result = run_git(target, &["rev-parse", flag], None, true);
    let printed = result.stdout.strip_suffix('\n').unwrap_or(&result.stdout);
    if !result.ok() || printed.is_empty() {
        return None;
    }
    // Raw output: every character is one byte.
    let bytes: Vec<u8> = printed.chars().map(|c| c as u8).collect();
    let path = os::py_normalize(Path::new(&OsString::from_vec(bytes)));
    if path.is_absolute() {
        return Some(path);
    }
    let joined = os::py_join(target, &path).into_os_string().into_vec();
    let normal = OsString::from_vec(posixpath::normpath(&joined));
    Some(os::py_normalize(Path::new(&normal)))
}

/// `Some(true)` for a partial clone, `None` when the detection itself failed.
pub fn detect_partial_clone(target: &Path) -> Option<bool> {
    let probes: [&[&str]; 2] = [
        &["config", "--get", "extensions.partialClone"],
        &[
            "config",
            "--get-regexp",
            r"^remote\..*\.(promisor|partialclonefilter)$",
        ],
    ];
    let mut partial = false;
    for probe in probes {
        let result = git(target, probe);
        if result.ok() && !py_strip(&result.stdout).is_empty() {
            partial = true;
        } else if !matches!(result.returncode, Some(0 | 1)) {
            return None;
        }
    }
    Some(partial)
}

fn trailer_found(target: &Path, pattern: &str) -> Option<bool> {
    let grep = format!("--grep={pattern}");
    let args = [
        "log",
        "-n",
        "1",
        "--format=%H",
        "--extended-regexp",
        &grep,
        "HEAD",
    ];
    let result = git(target, &args);
    result.ok().then(|| !py_strip(&result.stdout).is_empty())
}

pub const RETIREMENT_GREP: &str = "^Workflow-Legacy-Retirement:";
pub const ACTIVATION_GREP: &str = r"^Workflow-Activation: 2\.2[[:space:]]*$";

/// Whether a configured clean or process filter is selected by a tracked path, or could be.
fn filter_selected_by_a_tracked_path(target: &Path) -> bool {
    let pattern = r"^filter\..*\.(clean|process)$";
    let args = ["config", "-z", "--get-regexp", pattern];
    let configured = run_git(target, &args, None, true);
    match configured.returncode {
        Some(1) => return false,
        Some(0) => {}
        _ => return true,
    }
    let drivers: BTreeSet<&str> = configured
        .stdout
        .split('\0')
        .filter_map(|entry| {
            let key = entry.split('\n').next().unwrap_or_default();
            let rest = key.strip_prefix("filter.")?;
            rest.rfind('.').map(|dot| &rest[..dot])
        })
        .collect();
    if drivers.is_empty() {
        return true;
    }
    // Every tracked path of the work tree, not only those below the target.
    let args = ["--no-literal-pathspecs", "ls-files", "-z", "--", ":/"];
    let listed = run_git(target, &args, None, true);
    if !listed.ok() {
        return true;
    }
    if listed.stdout.is_empty() {
        return false;
    }
    let args = ["check-attr", "-z", "--stdin", "filter"];
    let attributes = run_git(target, &args, Some(&listed.stdout), true);
    if !attributes.ok() {
        return true;
    }
    // `<path> NUL <attribute> NUL <value> NUL`, repeated: the values.
    let mut values = attributes.stdout.split('\0').skip(2).step_by(3);
    values.any(|value| drivers.contains(value))
}

/// The names in `directory` that end in `.amendment.json`, in Python's order of `str`.
fn amendment_witnesses(directory: &Path) -> Vec<String> {
    // pathlib's glob ignores a directory that it cannot list.
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names: Vec<(Vec<u32>, String)> = entries
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| name.as_bytes().ends_with(b".amendment.json"))
        .map(|name| {
            let mut points = Vec::new();
            for chunk in name.as_bytes().utf8_chunks() {
                points.extend(chunk.valid().chars().map(u32::from));
                points.extend(chunk.invalid().iter().map(|b| 0xDC00 + u32::from(*b)));
            }
            (points, os::path_text(Path::new(&name)))
        })
        .collect();
    names.sort();
    names.into_iter().map(|(_, name)| name).collect()
}

fn read_git(target: &Path, facts: &mut RepositoryFacts) {
    let mut problem = |text: &str| facts.problems.push(text.to_owned());
    if !git(target, &["rev-parse", "--git-dir"]).ok() {
        problem(
            "not a Git repository, or Git could not be run: the tree state, worktrees and \
             history trailers were not checked",
        );
        return;
    }
    let worktrees = git(target, &["worktree", "list", "--porcelain"]);
    if worktrees.ok() {
        let lines = splitlines(&worktrees.stdout, false).into_iter();
        facts.worktree_count = Some(lines.filter(|l| l.starts_with("worktree ")).count());
    } else {
        problem("`git worktree list` failed: linked worktrees were not counted");
    }
    match git_path(target, "--git-common-dir") {
        Some(common) => {
            let claims = below(&common, CLAIMS_RELDIR);
            facts.amendment_witnesses = Some(if is_dir(&claims) {
                amendment_witnesses(&claims)
            } else {
                Vec::new()
            });
        }
        None => {
            problem("`git rev-parse --git-common-dir` failed: amendment witnesses were not checked")
        }
    }
    let Some(partial) = detect_partial_clone(target) else {
        problem(
            "partial-clone detection failed: the tree state and history trailers were not read",
        );
        return;
    };
    if partial {
        facts.partial_clone = true;
        problem(
            "this is a partial clone: the tree state and history trailers were not read, \
             because reading them could fetch objects",
        );
        return;
    }
    // `git status` would run a selected filter, which is arbitrary code.
    if filter_selected_by_a_tracked_path(target) {
        problem(
            "a configured Git clean/process filter is selected by a tracked path (or that could \
             not be ruled out): whether the tree is clean was not checked, because `git status` \
             could run the filter",
        );
    } else {
        // `dirty`: a submodule's own status, where a filter could run, is not started.
        let args = [
            "status",
            "--porcelain",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
        ];
        let status = git(target, &args);
        if status.ok() {
            facts.dirty = Some(!py_strip(&status.stdout).is_empty());
        } else {
            problem("`git status` failed: whether the tree is clean is unknown");
        }
    }
    let head = git(target, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    if head.returncode == Some(1) {
        // no commits yet
        facts.retirement_trailer = Some(false);
        facts.activation_trailer = Some(false);
        return;
    }
    facts.retirement_trailer = trailer_found(target, RETIREMENT_GREP);
    facts.activation_trailer = trailer_found(target, ACTIVATION_GREP);
    if facts.retirement_trailer.is_none() || facts.activation_trailer.is_none() {
        problem("`git log` failed: history trailers were not searched");
    }
}

/// Whether the target holds Workflow data.
pub fn holds_data(target: &Path) -> bool {
    let target = os::py_normalize(target);
    if STATE_TEMPLATES
        .iter()
        .any(|relative| lexists(&below(&target, relative)))
    {
        return true;
    }
    if !lexists(&below(&target, installation::INSTALLATION_DIR)) {
        return false;
    }
    Installation::read(&target).is_ok() || head_held_templates(&target) != Some(false)
}

/// Whether `HEAD` holds a state template; `None` when Git could not establish it.
pub fn head_held_templates(target: &Path) -> Option<bool> {
    let head = git(
        target,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
    );
    if head.ok() {
        let mut args = vec!["ls-tree", "-r", "--name-only", "HEAD", "--"];
        args.extend(STATE_TEMPLATES);
        let listing = git(target, &args);
        return listing.ok().then(|| !py_strip(&listing.stdout).is_empty());
    }
    if head.returncode != Some(1) {
        return None;
    }
    // Exit 1 is "no such commit": only an unborn branch is an empty history.
    let branch = git(target, &["symbolic-ref", "--quiet", "HEAD"]);
    if !branch.ok() || py_strip(&branch.stdout).is_empty() {
        return None;
    }
    let name = py_strip(&branch.stdout);
    let reference = git(target, &["show-ref", "--verify", "--quiet", name]);
    (reference.returncode == Some(1)).then_some(false)
}

/// The state templates absent from the working tree.
pub fn missing_templates(target: &Path) -> Vec<&'static str> {
    let absent = |relative: &&str| !os::py_exists(&below(target, relative));
    STATE_TEMPLATES.into_iter().filter(absent).collect()
}

// ---------------------------------------------------------------------------
// Path classification: copies of the Workflow's two classifiers
// ---------------------------------------------------------------------------

pub const PROTECTED: &str = "protected";
pub const EXCLUDED: &str = "excluded";
pub const UNCLASSIFIED: &str = "unclassified";

fn starts_with_one(path: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|p| path.starts_with(p.as_str()))
}

pub fn classify_plan_stage(path: &str, stage: &StageDeclarations) -> &'static str {
    if stage.protected_paths.contains(path) {
        PROTECTED
    } else if stage.excluded_paths.contains(path)
        || starts_with_one(path, &stage.excluded_prefixes)
        || AMBIENT_EXCLUDED_PATHS.contains(&path)
    {
        EXCLUDED
    } else {
        UNCLASSIFIED
    }
}

/// An exclusion never overrides an earlier protection.
pub fn classify_implementation_stage(path: &str, stage: &StageDeclarations) -> &'static str {
    if stage.protected_paths.contains(path) || starts_with_one(path, &stage.protected_prefixes) {
        PROTECTED
    } else {
        classify_plan_stage(path, stage)
    }
}

// ---------------------------------------------------------------------------
// Read-only destinations
// ---------------------------------------------------------------------------

/// A destination the read-only commands would write lies inside the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainmentError {
    pub message: String,
    /// `git`, `cache-inside`, `cache-entry`, `cache-link`, `tmp-environment` or `no-tmp`.
    pub kind: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlanError {
    Containment(ContainmentError),
    /// Any other Python exception.
    Python(WorkflowError),
}

impl From<WorkflowError> for PlanError {
    fn from(error: WorkflowError) -> Self {
        PlanError::Python(error)
    }
}

fn refused(kind: &'static str, message: String) -> PlanError {
    PlanError::Containment(ContainmentError { message, kind })
}

/// Where the read-only commands may write, decided before any write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destinations {
    pub snapshot_parent: PathBuf,
    pub cache_root: PathBuf,
    pub protected: Vec<PathBuf>,
}

/// The protected root `path` lies in (or is). Both are real paths.
fn inside<'a>(path: &Path, protected: &'a [PathBuf]) -> Option<&'a PathBuf> {
    protected.iter().find(|root| path.starts_with(root))
}

fn has_dot_git_above(target: &Path) -> Result<bool, WorkflowError> {
    let real = os::py_realpath(target)?;
    Ok(real.ancestors().any(|d| lexists(&d.join(".git"))))
}

/// The real paths of the work tree and of the actual and common Git directories. "Outside
/// every repository" is accepted only when Git ran, found none and no `.git` is above.
pub fn protected_set(target: &Path) -> Result<Vec<PathBuf>, PlanError> {
    let target = os::py_normalize(target);
    let shown = os::path_text(&target);
    let mut roots = vec![os::py_realpath(&target)?];
    for flag in ["--absolute-git-dir", "--git-common-dir"] {
        let Some(resolved) = git_path(&target, flag) else {
            if flag == "--git-common-dir"
                || has_dot_git_above(&target)?
                || git(&target, &["rev-parse", "--git-dir"]).returncode != Some(128)
            {
                let message = format!(
                    "could not check containment: `git rev-parse {flag}` failed in {shown}"
                );
                return Err(refused("git", message));
            }
            break;
        };
        if !is_dir(&resolved) {
            let resolved = os::path_text(&resolved);
            let message = format!(
                "could not check containment: `git rev-parse {flag}` printed {resolved}, which \
                 is not a directory"
            );
            return Err(refused("git", message));
        }
        roots.push(os::py_realpath(&resolved)?);
    }
    let mut unique: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !unique.contains(&root) {
            unique.push(root);
        }
    }
    Ok(unique)
}

/// A symlink found inside `directory` (walked, not followed).
fn walk_links(directory: &Path) -> Option<String> {
    let mut stack = vec![directory.to_path_buf()];
    while let Some(base) = stack.pop() {
        let Some((dirs, files)) = os::walk_scan(&base) else {
            continue;
        };
        for name in dirs.iter().chain(&files) {
            let path = base.join(name);
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()) {
                return Some(os::path_text(&path));
            }
        }
        stack.extend(dirs.iter().rev().map(|name| base.join(name)));
    }
    None
}

/// `tempfile`'s documented order after the environment.
const TEMP_ENVIRONMENT: [&str; 3] = ["TMPDIR", "TEMP", "TMP"];
const TEMP_FIXED: [&str; 3] = ["/tmp", "/var/tmp", "/usr/tmp"];

/// Decides, by path arithmetic alone, where the release cache and the temporary snapshot go,
/// or refuses. Creates, opens and probes nothing. `release_cache` is `--release-cache`;
/// `versions` are the releases the resolver will open under the cache.
pub fn plan_destinations(
    release_cache: Option<&OsStr>,
    environ: Environ,
    target: &Path,
    versions: &[String],
) -> Result<Destinations, PlanError> {
    let protected = protected_set(target)?;
    let root = os::py_realpath(&source::cache_root(release_cache.map(Path::new), environ)?)?;
    let shown = os::path_text(&root);
    if let Some(hit) = inside(&root, &protected) {
        let hit = os::path_text(hit);
        let message = format!(
            "the release cache {shown} lies inside {hit}: the repository is never written by \
             this command; choose another with --release-cache or $WORKFLOW_MANAGER_RELEASE_CACHE"
        );
        return Err(refused("cache-inside", message));
    }
    for version in versions {
        for leaf in [format!("{version}.lock"), version.clone()] {
            let leaf = below(&root, &leaf);
            let real = os::py_realpath(&leaf)?;
            if let Some(hit) = inside(&real, &protected) {
                let [leaf, real, hit] = [&leaf, &real, hit].map(|p| os::path_text(p));
                let message = format!(
                    "the release cache entry {leaf} resolves to {real}, inside {hit}: the \
                     repository is never written by this command"
                );
                return Err(refused("cache-entry", message));
            }
        }
        let entry = below(&root, version);
        if fs::symlink_metadata(&entry).is_ok_and(|m| m.is_dir()) {
            if let Some(link) = walk_links(&entry) {
                let entry = os::path_text(&entry);
                let message = format!(
                    "the release cache entry {entry} holds a link ({link}); remove the entry or \
                     choose another cache with --release-cache"
                );
                return Err(refused("cache-link", message));
            }
        }
    }

    let mut candidates: Vec<(OsString, bool)> = TEMP_ENVIRONMENT
        .iter()
        .filter_map(|name| environ(name).filter(|value| !value.is_empty()))
        .map(|value| (value, true))
        .collect();
    candidates.extend(TEMP_FIXED.map(|path| (path.into(), false)));
    if let Ok(current) = std::env::current_dir() {
        candidates.push((current.into_os_string(), false));
    }
    let mut parent = None;
    for (candidate, named) in candidates {
        // As given: `os.path.realpath` of the text, not of a `Path` of it.
        let real = os::py_realpath(Path::new(&candidate))?;
        let hit = inside(&real, &protected);
        if let (true, Some(hit)) = (named, hit) {
            let hit = os::path_text(hit);
            let candidate = surrogate_text(candidate.as_bytes());
            let message = format!(
                "a temporary directory named in the environment ({candidate}) lies inside \
                 {hit}; unset it or point it outside the repository"
            );
            return Err(refused("tmp-environment", message));
        }
        if parent.is_none() && hit.is_none() && is_dir(&real) && writable_and_searchable(&real)? {
            parent = Some(real);
        }
    }
    let Some(snapshot_parent) = parent else {
        let message = "no temporary directory outside the target".to_owned();
        return Err(refused("no-tmp", message));
    };
    Ok(Destinations {
        snapshot_parent,
        cache_root: root,
        protected,
    })
}

/// A `str` of the environment as given, not normalised as a path.
fn surrogate_text(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        for byte in chunk.invalid() {
            out.push_str(&format!("\\udc{byte:02x}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(pairs: &[(&str, &str)]) -> Environment {
        pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
    }

    #[test]
    fn the_c_locale_is_coerced_as_python_does_at_startup() {
        let coerced: [&[(&str, &str)]; 5] = [
            &[],
            &[("LANG", "C")],
            &[("LANG", "POSIX"), ("LC_ALL", "")],
            &[("LANG", "en_US.UTF-8"), ("LC_CTYPE", "C")],
            &[("PYTHONCOERCECLOCALE", "warn")],
        ];
        for given in coerced {
            let mut env = environment(given);
            coerce_c_locale(&mut env);
            assert_eq!(env[OsStr::new("LC_CTYPE")], "C.UTF-8", "{given:?}");
        }
        let kept: [&[(&str, &str)]; 4] = [
            &[("LC_ALL", "C")],
            &[("LANG", "C.UTF-8")],
            &[("LANG", "C"), ("PYTHONCOERCECLOCALE", "0")],
            &[("LC_CTYPE", "C.UTF-8"), ("LANG", "C")],
        ];
        for given in kept {
            let mut env = environment(given);
            coerce_c_locale(&mut env);
            assert_eq!(env, environment(given));
        }
    }

    #[test]
    fn a_program_that_runs_too_long_is_stopped() {
        let argv: Vec<OsString> = ["sh", "-c", "sleep 5"].map(Into::into).into();
        let env = environment(&[("PATH", "/nowhere:/bin")]);
        let started = Instant::now();
        let run = communicate(&argv, &env, None, Duration::from_millis(100));
        assert_eq!(run, None);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_signal_is_a_negative_status() {
        let argv: Vec<OsString> = ["sh", "-c", "kill -9 $$"].map(Into::into).into();
        let env = environment(&[("PATH", "/bin")]);
        let run = communicate(&argv, &env, None, Duration::from_secs(5));
        assert_eq!(run.map(|(code, ..)| code), Some(-9));
    }
}
