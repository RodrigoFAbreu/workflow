//! Port of `controller/gitrepo.py`: the target-repository Git boundary.
//!
//! Every Git call the Controller makes against a target repository's refs goes through this
//! module: reads, fetches, branch creation and switches, pushes, tags and the integration merge.
//! Each function takes the repository root and an optional [`Runner`]; `None` runs the real `git`.
//!
//! What it never does: force anything, `reset`, rebase, amend, delete a ref, or move a tag.
//! The one stated exception is [`landing_delete_ref`], which deletes only a ref under
//! `refs/controller/landing/`, the Controller's own namespace. A push is a plain refspec push,
//! for a branch only after a local fast-forward check against the freshly fetched remote ref, for
//! a tag only when the remote does not have it. A rejected push is re-read and reported, never
//! retried.
//!
//! The order of the calls, their arguments and the texts are Python's. In a refusal's text the
//! command is the first argument after `git -C <root>`, so a call that starts with an option
//! reads "git -c failed", as in Python.

mod environment;
pub(crate) mod subprocess;
pub(crate) mod target;
mod unseen;
mod view;

use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput, Timeout};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{oserror, py_join, py_normalize, py_parent};
use workflow_core::pyfmt::{int_of_digits, is_digit, is_space, py_repr_str, py_split_ws, py_strip};
use workflow_core::temp::{SystemTempRoot, TempRoot};
use workflow_core::wferr;

use crate::errors::{ControllerError, ErrorKind};
use crate::value::Value;

pub use environment::{git_environ, settle, Work, NO_REPLACE_OBJECTS, READ_CONFIG};
pub(crate) use environment::{policy_environ, program_environ, reaches_a_worker, script_environ};
pub use subprocess::{environ, inherited_environ, Environment};
use subprocess::{shown, Call, Input};
pub use unseen::{changed_paths, newly_ignored_paths, other_refs, unwatched_paths, without_tools};
pub use view::{run_in_clone, Basis, View};

/// Runs an argv and returns its exit status and output bytes, or the exception `subprocess.run`
/// raises. The seam for tests and for callers with an environment of their own.
pub type Runner<'a> = dyn Fn(&[OsString]) -> Result<GitOutput, GitError> + 'a;

/// What a function of this module raises.
#[derive(Clone, Debug)]
pub enum GitRepoError {
    /// A `GitOperationError`: the refusal, with its evidence.
    Refused(ControllerError),
    /// Any other Python exception that the module lets through, such as the `ValueError` for a
    /// NUL in an argument.
    Raised(wferr::Error),
}

impl fmt::Display for GitRepoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitRepoError::Refused(error) => error.fmt(f),
            GitRepoError::Raised(error) => f.write_str(&error.message()),
        }
    }
}

impl std::error::Error for GitRepoError {}

impl From<ControllerError> for GitRepoError {
    fn from(error: ControllerError) -> Self {
        GitRepoError::Refused(error)
    }
}

impl From<WorkflowError> for GitRepoError {
    fn from(error: WorkflowError) -> Self {
        GitRepoError::Raised(wferr::Error::Workflow(error))
    }
}

type Res<T> = Result<T, GitRepoError>;

/// The built-in default of the `timeouts.git_seconds` setting.
pub const DEFAULT_TIMEOUT_SECONDS: Timeout = Timeout::Int(600);

static PROCESS_TIMEOUT_SECONDS: RwLock<Option<Timeout>> = RwLock::new(None);

/// Sets the process-wide `timeouts.git_seconds`; `None` is [`DEFAULT_TIMEOUT_SECONDS`].
pub fn set_process_timeout_seconds(value: Option<Timeout>) {
    *PROCESS_TIMEOUT_SECONDS
        .write()
        .unwrap_or_else(PoisonError::into_inner) = value;
}

/// The git and `gh` timeout in force, read at call time.
pub fn timeout_seconds() -> Timeout {
    PROCESS_TIMEOUT_SECONDS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .unwrap_or(DEFAULT_TIMEOUT_SECONDS)
}

/// A runner that executes an argv for real, with standard input closed, `LC_ALL=C` and no
/// credential or terminal prompt. `env` replaces the environment of `gh` as the base.
/// `timeout` `None` is [`timeout_seconds`], read when the runner runs.
pub fn subprocess_runner(
    env: Option<Environment>,
    timeout: Option<Timeout>,
) -> impl Fn(&[OsString]) -> Result<GitOutput, GitError> + Send + Sync {
    let run = input_runner(env, timeout);
    move |argv| run(argv, None)
}

/// [`subprocess_runner`] for a command that may read data from its standard input.
pub(crate) fn input_runner(
    env: Option<Environment>,
    timeout: Option<Timeout>,
) -> impl Fn(&[OsString], Option<&[u8]>) -> Result<GitOutput, GitError> + Send + Sync {
    let mut base = env.unwrap_or_else(program_environ);
    for (name, value) in [
        ("LC_ALL", "C"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GH_PROMPT_DISABLED", "1"),
    ] {
        base.insert(name.into(), value.into());
    }
    move |argv, data| {
        subprocess::run(&Call {
            argv,
            env: &base,
            cwd: None,
            input: data.map_or(Input::Null, Input::Data),
            timeout: timeout.unwrap_or_else(timeout_seconds),
            is_the_users: false,
        })
    }
}

/// How a command is run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    /// It only reads.
    Read,
    /// It only reads, and its arguments start with [`QUIET_READ_OPTIONS`].
    Quiet,
    Change,
}

impl Mode {
    fn reads(is_quiet: bool) -> Self {
        if is_quiet {
            Mode::Quiet
        } else {
            Mode::Read
        }
    }
}

/// Runs an argv with the caller's runner, which has an environment of its own, else with the default
/// one and the environment of [`git_environ`].
fn call_runner(
    argv: &[OsString],
    runner: Option<&Runner>,
    mode: Mode,
) -> Result<GitOutput, GitError> {
    if let Some(runner) = runner {
        return runner(argv);
    }
    let work = match mode {
        Mode::Read | Mode::Quiet => Work::Read,
        Mode::Change => Work::Change,
    };
    subprocess_runner(Some(git_environ(work)), None)(argv)
}

/// `bytes.decode("utf-8", "replace")`.
fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// `_text(result.stderr).strip()`.
fn stripped(data: &[u8]) -> String {
    py_strip(&text(data)).to_owned()
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

fn strings(values: &[String]) -> Value {
    Value::List(values.iter().map(string).collect())
}

fn evidence_of(items: &[(&str, Value)]) -> Vec<(String, Value)> {
    items
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect()
}

/// `GitOperationError(message, evidence=...)`.
fn refused(message: impl Into<String>, evidence: &[(&str, Value)]) -> GitRepoError {
    ControllerError::new(ErrorKind::GitOperationError, message)
        .with_evidence(evidence_of(evidence))
        .into()
}

/// The refusal of a call that ran, or could not: its argv, exit status and stderr, then `extra`.
fn failure(
    message: impl Into<String>,
    argv: &[OsString],
    result: Option<&GitOutput>,
    extra: &[(&str, Value)],
) -> GitRepoError {
    let argv = argv.iter().map(|arg| string(shown(arg))).collect();
    let mut details = vec![("argv", Value::List(argv))];
    if let Some(result) = result {
        details.push(("exit_code", Value::int(result.status.into())));
        details.push(("stderr", string(stripped(&result.stderr))));
    }
    details.extend_from_slice(extra);
    refused(message, &details)
}

/// "git <command> failed (exit N): <stderr>".
pub(crate) fn failed(what: &str, argv: &[OsString], result: &GitOutput) -> GitRepoError {
    let message = format!(
        "git {what} failed (exit {}): {}",
        result.status,
        stripped(&result.stderr)
    );
    failure(message, argv, Some(result), &[])
}

/// Options of a read that must not run anything of the repository's own: `git
/// status` refreshes the index opportunistically, which fires a `post-index-change` hook, and a
/// `core.fsmonitor` program runs on a status. The value is empty, because Git before 2.36 takes `false` for
/// the name of a program.
pub const QUIET_READ_OPTIONS: &[&str] = &["-c", "core.fsmonitor="];

/// `git -C <root> <options> <args>`, and the refusal of a call that could not run: Python catches
/// `OSError` and `TimeoutExpired` there, and nothing else.
fn run_with(
    repo_root: &Path,
    options: &[&str],
    args: &[impl AsRef<OsStr>],
    runner: Option<&Runner>,
    mode: Mode,
) -> Res<(Vec<OsString>, GitOutput)> {
    let mut argv: Vec<OsString> = vec!["git".into(), "-C".into()];
    argv.push(py_normalize(repo_root).into());
    argv.extend(options.iter().map(OsString::from));
    argv.extend(args.iter().map(OsString::from));
    match call_runner(&argv, runner, mode) {
        Ok(result) => Ok((argv, result)),
        Err(error) => Err(could_not_run(&shown(args[0].as_ref()), &argv, error)),
    }
}

pub(crate) fn could_not_run(what: &str, argv: &[OsString], error: GitError) -> GitRepoError {
    match error {
        GitError::Spawn(_) | GitError::Timeout { .. } => failure(
            format!("git {what} could not run: {error}"),
            argv,
            None,
            &[],
        ),
        other => GitRepoError::Raised(wferr::Error::Git(other)),
    }
}

fn run(
    repo_root: &Path,
    args: &[&str],
    runner: Option<&Runner>,
    mode: Mode,
) -> Res<(Vec<OsString>, GitOutput)> {
    let options = match mode {
        Mode::Quiet => QUIET_READ_OPTIONS,
        Mode::Read | Mode::Change => &[],
    };
    run_with(repo_root, options, args, runner, mode)
}

/// The standard output of `git -C <repo_root> <args>`; any non-zero exit refuses.
pub(crate) fn git(
    repo_root: &Path,
    args: &[&str],
    runner: Option<&Runner>,
    mode: Mode,
) -> Res<String> {
    let (argv, result) = run(repo_root, args, runner, mode)?;
    if result.status != 0 {
        return Err(failed(args[0], &argv, &result));
    }
    Ok(text(&result.stdout))
}

/// Like [`git`], but exit 1 with nothing on either stream is "no such thing" (`None`).
fn probe(
    repo_root: &Path,
    args: &[&str],
    runner: Option<&Runner>,
    mode: Mode,
) -> Res<Option<String>> {
    probe_absent(repo_root, args, runner, 1, None, mode)
}

/// [`probe`] for another exit status, or for an error output that contains `absent_stderr`.
fn probe_absent(
    repo_root: &Path,
    args: &[&str],
    runner: Option<&Runner>,
    absent: i32,
    absent_stderr: Option<&str>,
    mode: Mode,
) -> Res<Option<String>> {
    let (argv, result) = run(repo_root, args, runner, mode)?;
    if result.status == 0 {
        return Ok(Some(text(&result.stdout)));
    }
    let stderr = text(&result.stderr);
    let expected = match absent_stderr {
        Some(part) => stderr.contains(part),
        None => py_strip(&stderr).is_empty(),
    };
    if result.status == absent && result.stdout.is_empty() && expected {
        return Ok(None);
    }
    Err(failed(args[0], &argv, &result))
}

/// The lines of `output`, ended by a line feed only: the name of a ref, a key of the configuration or a
/// trailer can hold any other separator.
fn lines(output: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = output.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

fn single_line(output: &str, argv_hint: &str) -> Res<String> {
    match lines(output)[..] {
        [line] if !line.is_empty() => Ok(line.to_owned()),
        _ => Err(refused(
            format!(
                "{argv_hint} returned unexpected output: {}",
                py_repr_str(output)
            ),
            &[("argv", string(argv_hint)), ("stdout", string(output))],
        )),
    }
}

/// `text[count:]`, in characters.
fn after(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or("", |(index, _)| &text[index..])
}

/// `text[:count]`, in characters.
fn first(text: &str, count: usize) -> &str {
    &text[..text.len() - after(text, count).len()]
}

/// `len(text)`.
fn length(text: &str) -> usize {
    text.chars().count()
}

/// `text.split("\0")` without its empty fields.
fn nul_fields(text: &str) -> Vec<String> {
    text.split('\0')
        .filter(|field| !field.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `re.fullmatch(r"[0-9a-f]{40,64}", text)`.
fn is_full_id(text: &str) -> bool {
    (40..=64).contains(&text.len()) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The full id of an object: `re.fullmatch(r"[0-9a-f]{40}(?:[0-9a-f]{24})?", text)`.
pub(crate) fn is_object_id(text: &str) -> bool {
    is_full_id(text) && matches!(text.len(), 40 | 64)
}

/// A Python dict with text keys: insertion order, and a repeated key keeps its first position
/// and takes the last value.
struct Dict<V> {
    items: Vec<(String, V)>,
    index: HashMap<String, usize>,
}

impl<V> Dict<V> {
    fn new() -> Self {
        Dict {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn set(&mut self, key: &str, value: V) {
        match self.index.get(key) {
            Some(&at) => self.items[at].1 = value,
            None => {
                self.index.insert(key.to_owned(), self.items.len());
                self.items.push((key.to_owned(), value));
            }
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.index.get(key).map(|&at| &self.items[at].1)
    }
}

// ---------------------------------------------------------------------------
// Reads.
// ---------------------------------------------------------------------------

/// `branch` is the short name of the branch `HEAD` is attached to, or `None` when detached.
/// `commit` is `None` on an unborn branch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HeadState {
    pub branch: Option<String>,
    pub commit: Option<String>,
}

impl HeadState {
    pub fn detached(&self) -> bool {
        self.branch.is_none()
    }
}

pub fn head_state(
    repo_root: &Path,
    runner: Option<&Runner>,
    no_optional_locks: bool,
) -> Res<HeadState> {
    let symbolic = probe(
        repo_root,
        &["symbolic-ref", "-q", "HEAD"],
        runner,
        Mode::reads(no_optional_locks),
    )?;
    let mut branch = None;
    if let Some(symbolic) = symbolic {
        let full = single_line(&symbolic, "git symbolic-ref HEAD")?;
        let Some(name) = full.strip_prefix("refs/heads/") else {
            return Err(refused(
                format!("HEAD points at {full}, not a branch"),
                &[("symbolic_ref", string(&full))],
            ));
        };
        branch = Some(name.to_owned());
    }
    Ok(HeadState {
        branch,
        commit: ref_commit(repo_root, "HEAD", runner, no_optional_locks)?,
    })
}

/// The commit `name` resolves to (peeling tags), or `None` when no such ref exists.
pub fn ref_commit(
    repo_root: &Path,
    name: &str,
    runner: Option<&Runner>,
    no_optional_locks: bool,
) -> Res<Option<String>> {
    let revision = format!("{name}^{{commit}}");
    let args = ["rev-parse", "-q", "--verify", "--end-of-options", &revision];
    match probe(repo_root, &args, runner, Mode::reads(no_optional_locks))? {
        None => Ok(None),
        Some(out) => single_line(&out, &format!("git rev-parse {name}")).map(Some),
    }
}

/// Refuses when `name` exists and names an object that this repository cannot read. Nothing happens for a
/// ref that does not exist.
pub fn check_ref_object(
    repo_root: &Path,
    name: &str,
    what: &str,
    runner: Option<&Runner>,
) -> Res<()> {
    let args = ["rev-parse", "-q", "--verify", "--end-of-options", name];
    let Some(out) = probe(repo_root, &args, runner, Mode::Quiet)? else {
        return Ok(());
    };
    let oid = single_line(&out, &format!("git rev-parse {name}"))?;
    let (argv, result) = run(repo_root, &["cat-file", "-e", &oid], runner, Mode::Quiet)?;
    if result.status != 0 {
        let message = format!("the commit {oid} of {what} cannot be read");
        return Err(failure(message, &argv, Some(&result), &[]));
    }
    Ok(())
}

/// The commit the local tag `tag` points at (peeled), or `None`.
pub fn tag_commit(repo_root: &Path, tag: &str, runner: Option<&Runner>) -> Res<Option<String>> {
    ref_commit(repo_root, &format!("refs/tags/{tag}"), runner, false)
}

/// The answer of `git merge-base --is-ancestor`, or the refusal when it gave none.
fn ancestor_answer(
    ancestor: &str,
    descendant: &str,
    argv: &[OsString],
    result: &GitOutput,
) -> Res<bool> {
    if matches!(result.status, 0 | 1) && result.stderr.is_empty() {
        return Ok(result.status == 0);
    }
    let message = format!("cannot decide whether {ancestor} is an ancestor of {descendant}");
    Err(failure(message, argv, Some(result), &[]))
}

/// Whether `ancestor` is an ancestor of (or equal to) `descendant`.
pub fn is_ancestor(
    repo_root: &Path,
    ancestor: &str,
    descendant: &str,
    runner: Option<&Runner>,
) -> Res<bool> {
    let args = ["merge-base", "--is-ancestor", ancestor, descendant];
    let (argv, result) = run(repo_root, &args, runner, Mode::Read)?;
    ancestor_answer(ancestor, descendant, &argv, &result)
}

/// `int(text)`. Git counts fit; a number that does not is the largest one (Python has no limit).
fn number(text: &str) -> Res<u64> {
    let digits =
        int_of_digits(text).map_err(|message| WorkflowError::builtin("ValueError", message))?;
    Ok(digits.parse().unwrap_or(u64::MAX))
}

/// `(ahead, behind)`: commits reachable from `a` but not `b`, and from `b` but not `a`.
pub fn ahead_behind(
    repo_root: &Path,
    a: &str,
    b: &str,
    runner: Option<&Runner>,
) -> Res<(u64, u64)> {
    let range = format!("{a}...{b}");
    let args = ["rev-list", "--left-right", "--count", &range];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let line = single_line(&out, "git rev-list --count")?;
    match py_split_ws(&line)[..] {
        [ahead, behind] if ahead.chars().chain(behind.chars()).all(is_digit) => {
            Ok((number(ahead)?, number(behind)?))
        }
        _ => Err(refused(
            format!("git rev-list --count returned {}", py_repr_str(&out)),
            &[("stdout", string(&out))],
        )),
    }
}

/// The best common ancestor of `a` and `b`, or `None` when they share no history.
pub fn merge_base(
    repo_root: &Path,
    a: &str,
    b: &str,
    runner: Option<&Runner>,
) -> Res<Option<String>> {
    match probe(repo_root, &["merge-base", a, b], runner, Mode::Read)? {
        None => Ok(None),
        Some(out) => single_line(&out, "git merge-base").map(Some),
    }
}

/// The commits of `a..b` along `b`'s first-parent chain, oldest first.
pub fn first_parent_log(
    repo_root: &Path,
    a: &str,
    b: &str,
    runner: Option<&Runner>,
) -> Res<Vec<String>> {
    let range = format!("{a}..{b}");
    let args = ["rev-list", "--first-parent", "--reverse", &range];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    Ok(py_split_ws(&out).into_iter().map(str::to_owned).collect())
}

/// `(commit, subject)` for each commit of `base..commit` along `commit`'s first-parent chain (all
/// of that chain when `base` is `None`), oldest first. The subject is Git's own (`%s`).
pub fn first_parent_subjects(
    repo_root: &Path,
    base: Option<&str>,
    commit: &str,
    runner: Option<&Runner>,
) -> Res<Vec<(String, String)>> {
    let revisions = base.map_or_else(|| commit.to_owned(), |base| format!("{base}..{commit}"));
    let args = [
        "rev-list",
        "--first-parent",
        "--reverse",
        "--format=%H%x00%s",
        "--end-of-options",
        &revisions,
    ];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let mut lines: Vec<&str> = out.split('\n').collect();
    lines.pop_if(|line| line.is_empty());
    if !lines.len().is_multiple_of(2) {
        return Err(refused(
            format!(
                "git rev-list returned an odd listing: {}",
                py_repr_str(&out)
            ),
            &[("stdout", string(&out))],
        ));
    }
    let mut pairs = Vec::with_capacity(lines.len() / 2);
    for [header, record] in lines.as_chunks().0 {
        match record.split_once('\0') {
            Some((sha, subject))
                if header.strip_prefix("commit ") == Some(sha)
                    && matches!(length(sha), 40 | 64) =>
            {
                pairs.push((sha.to_owned(), subject.to_owned()));
            }
            _ => {
                return Err(refused(
                    format!(
                        "git rev-list returned an unexpected record: {} {}",
                        py_repr_str(header),
                        py_repr_str(record)
                    ),
                    &[("stdout", string(&out))],
                ))
            }
        }
    }
    Ok(pairs)
}

/// `git status --porcelain --untracked-files=no -z` as `(entry, source)` per changed tracked
/// path; `source` is the rename or copy source that Git reports as its own field.
fn status_records(
    repo_root: &Path,
    runner: Option<&Runner>,
    mode: Mode,
) -> Res<Vec<(String, Option<String>)>> {
    let args = ["status", "--porcelain", "--untracked-files=no", "-z"];
    let out = git(repo_root, &args, runner, mode)?;
    let mut records = Vec::new();
    let mut fields = out.split('\0');
    while let Some(entry) = fields.next() {
        if entry.is_empty() {
            continue;
        }
        let renamed = first(entry, 2).contains(['R', 'C']);
        let source = renamed.then(|| fields.next().unwrap_or("").to_owned());
        records.push((entry.to_owned(), source));
    }
    Ok(records)
}

/// `git status --porcelain --untracked-files=no` entries, one per changed tracked path; empty for
/// a clean tracked tree. With `no_optional_locks` the arguments also say that `core.fsmonitor` is off,
/// for a runner of the caller.
pub fn tracked_changes(
    repo_root: &Path,
    runner: Option<&Runner>,
    no_optional_locks: bool,
) -> Res<Vec<String>> {
    let records = status_records(repo_root, runner, Mode::reads(no_optional_locks))?;
    Ok(records.into_iter().map(|(entry, _)| entry).collect())
}

/// Every path a changed tracked entry touches, sorted: its path, and for a rename or copy its
/// source as well.
pub fn tracked_change_paths(
    repo_root: &Path,
    runner: Option<&Runner>,
    no_optional_locks: bool,
) -> Res<Vec<String>> {
    let mut found = BTreeSet::new();
    for (entry, source) in status_records(repo_root, runner, Mode::reads(no_optional_locks))? {
        found.insert(status_path(&entry).to_owned());
        found.extend(source.filter(|source| !source.is_empty()));
    }
    Ok(found.into_iter().collect())
}

/// The untracked, non-ignored paths, which [`tracked_changes`] does not see.
pub fn untracked_files(
    repo_root: &Path,
    runner: Option<&Runner>,
    no_optional_locks: bool,
) -> Res<Vec<String>> {
    let args = ["ls-files", "--others", "--exclude-standard", "-z"];
    git(repo_root, &args, runner, Mode::reads(no_optional_locks)).map(|out| nul_fields(&out))
}

/// The path of a `git status --porcelain` entry (the two status letters and a space come first).
pub fn status_path(entry: &str) -> &str {
    after(entry, 3)
}

/// The paths the index holds as intent-to-add (`git add -N`), sorted.
pub fn intent_to_add_paths(
    repo_root: &Path,
    runner: Option<&Runner>,
    no_optional_locks: bool,
) -> Res<Vec<String>> {
    let mut paths: Vec<String> = status_records(repo_root, runner, Mode::reads(no_optional_locks))?
        .iter()
        .filter(|(entry, _)| first(entry, 2) == " A")
        .map(|(entry, _)| status_path(entry).to_owned())
        .collect();
    paths.sort();
    Ok(paths)
}

/// `args`, then each path as a `:(literal)` pathspec.
fn with_literals(args: &[&str], paths: &[String]) -> Vec<String> {
    let literals = paths.iter().map(|path| format!(":(literal){path}"));
    args.iter()
        .map(|arg| (*arg).to_owned())
        .chain(literals)
        .collect()
}

fn as_strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// `git add -N` for exactly `paths` (each a literal pathspec); nothing for an empty list.
pub fn add_intent_to_add(repo_root: &Path, paths: &[String], runner: Option<&Runner>) -> Res<()> {
    if !paths.is_empty() {
        let args = with_literals(&["add", "-N", "--"], paths);
        git(repo_root, &as_strs(&args), runner, Mode::Change)?;
    }
    Ok(())
}

/// What [`tracked_change_digests`] records for the worktree fields of a path deleted from the
/// worktree.
pub const DELETED_MARKER: &str = "deleted";

/// One index entry: mode, blob, stage.
type Staged = (String, String, String);

/// `git ls-files --stage -z` for `paths`: the index entries of each path.
fn staged_identities(
    repo_root: &Path,
    paths: &[String],
    runner: Option<&Runner>,
) -> Res<HashMap<String, Vec<Staged>>> {
    let mut found: HashMap<String, Vec<Staged>> = HashMap::new();
    if paths.is_empty() {
        return Ok(found);
    }
    let args = with_literals(&["ls-files", "--stage", "-z", "--"], paths);
    let out = git(repo_root, &as_strs(&args), runner, Mode::Read)?;
    for item in out.split('\0') {
        let Some((head, path)) = item.split_once('\t') else {
            continue;
        };
        if let [mode, blob, stage] = py_split_ws(head)[..] {
            found.entry(path.to_owned()).or_default().push((
                mode.to_owned(),
                blob.to_owned(),
                stage.to_owned(),
            ));
        }
    }
    Ok(found)
}

const UNMERGED_STATUSES: &[&str] = &["DD", "AU", "UD", "UA", "DU", "AA", "UU"];

/// The worktree fields `(digest, executable)` of a path, or `None` when it cannot be compared.
fn worktree_fields(target: &Path) -> Option<(Value, Value)> {
    let info = match std::fs::symlink_metadata(target) {
        Ok(info) => info,
        Err(error) if error.raw_os_error() == Some(2) => {
            return Some((string(DELETED_MARKER), string(DELETED_MARKER)))
        }
        Err(_) => return None,
    };
    if !info.file_type().is_file() {
        return None;
    }
    let digest = sha256_hex(&std::fs::read(target).ok()?);
    Some((string(digest), Value::Bool(info.mode() & 0o100 != 0)))
}

/// A content-sensitive snapshot of every changed tracked path, a dict keyed by path: the status
/// entry, the sha256 of the worktree bytes, the owner's executable bit and the staged identity
/// (index mode and blob id). A deleted path carries [`DELETED_MARKER`] for the worktree fields. A
/// path the snapshot cannot distinguish is `{"entry": ..., "comparable": false}`, so a caller
/// fails closed for it: a symlink, a directory or submodule, a path that cannot be read, one whose
/// name (or rename source) did not decode losslessly, one with an unmerged or a second index
/// entry, or one that should have an index entry which the lookup did not return.
pub fn tracked_change_digests(repo_root: &Path, runner: Option<&Runner>) -> Res<Value> {
    // Two names that decode to the same text are one path here: the last entry stands for it.
    let mut entries: Dict<String> = Dict::new();
    let mut sources: HashMap<String, String> = HashMap::new();
    for (entry, source) in status_records(repo_root, runner, Mode::Read)? {
        let path = status_path(&entry).to_owned();
        if let Some(source) = source {
            sources.insert(path.clone(), source);
        }
        entries.set(&path, entry);
    }
    let paths: Vec<String> = entries.items.iter().map(|(path, _)| path.clone()).collect();
    let staged = staged_identities(repo_root, &paths, runner)?;
    let mut snapshot = Vec::with_capacity(paths.len());
    for (path, entry) in entries.items {
        let stages = staged.get(&path).map_or(&[][..], Vec::as_slice);
        let source = sources.get(&path);
        let record = comparable_record(repo_root, &path, &entry, stages, source);
        let record = record.unwrap_or_else(|| {
            // The rename or copy source is part of the change's identity.
            let mut record = vec![
                ("entry", string(&entry)),
                ("comparable", Value::Bool(false)),
            ];
            record.extend(source.map(|source| ("source", string(source))));
            record
        });
        snapshot.push((path, Value::Dict(evidence_of(&record))));
    }
    Ok(Value::Dict(snapshot))
}

fn comparable_record(
    repo_root: &Path,
    path: &str,
    entry: &str,
    stages: &[Staged],
    source: Option<&String>,
) -> Option<Vec<(&'static str, Value)>> {
    if path.contains('\u{fffd}') || source.is_some_and(|source| source.contains('\u{fffd}')) {
        // Decoding replaced bytes of the name, so the lookups could describe another file.
        return None;
    }
    // An index entry the lookup did not return is a miss, not "no entry": only a path deleted
    // from the index has none. `DD` and `DU` start with `D` but are unmerged.
    let missed = stages.is_empty()
        && (!entry.starts_with('D') || UNMERGED_STATUSES.contains(&first(entry, 2)));
    if missed || stages.len() > 1 || stages.iter().any(|(_, _, stage)| stage != "0") {
        return None;
    }
    let staged = stages.first().map_or(Value::None, |(mode, blob, _)| {
        string(format!("{mode} {blob}"))
    });
    let mut record = vec![
        ("entry", string(entry)),
        ("comparable", Value::Bool(true)),
        ("staged", staged),
    ];
    record.extend(source.map(|source| ("source", string(source))));
    let (digest, executable) = worktree_fields(&py_join(repo_root, Path::new(path)))?;
    record.extend([("digest", digest), ("executable", executable)]);
    Some(record)
}

/// `commit`'s parents, in order.
pub fn commit_parents(repo_root: &Path, commit: &str, runner: Option<&Runner>) -> Res<Vec<String>> {
    let args = [
        "rev-list",
        "--parents",
        "-n",
        "1",
        "--end-of-options",
        commit,
    ];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let line = single_line(&out, "git rev-list --parents")?;
    let fields = py_split_ws(&line).into_iter().skip(1);
    Ok(fields.map(str::to_owned).collect())
}

/// The tree object of `commit`.
pub fn tree_of(repo_root: &Path, commit: &str, runner: Option<&Runner>) -> Res<String> {
    let revision = format!("{commit}^{{tree}}");
    let args = ["rev-parse", "--verify", "--end-of-options", &revision];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    single_line(&out, "git rev-parse ^{tree}")
}

/// Git's subject of `commit` (`%s`).
pub fn commit_subject(repo_root: &Path, commit: &str, runner: Option<&Runner>) -> Res<String> {
    let args = ["show", "-s", "--format=%s", "--end-of-options", commit];
    let mut out = git(repo_root, &args, runner, Mode::Read)?;
    if out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

/// `commit`'s author name, author email, raw author date and full message, in one string: equal
/// for two commits exactly when all four are.
pub fn commit_identity(repo_root: &Path, commit: &str, runner: Option<&Runner>) -> Res<String> {
    let args = [
        "show",
        "-s",
        "--date=raw",
        "--format=%an%x00%ae%x00%ad%x00%B",
        "--end-of-options",
        commit,
    ];
    git(repo_root, &args, runner, Mode::Read)
}

/// `^git version ([0-9]+)\.([0-9]+)(?:\.([0-9]+))?`, the missing patch as 0.
fn parse_git_version(out: &str) -> Option<[&str; 3]> {
    fn digits(text: &str) -> Option<(&str, &str)> {
        let end = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        (end > 0).then(|| text.split_at(end))
    }
    let (major, rest) = digits(out.strip_prefix("git version ")?)?;
    let (minor, rest) = digits(rest.strip_prefix('.')?)?;
    let patch = rest.strip_prefix('.').and_then(digits);
    Some([major, minor, patch.map_or("0", |(patch, _)| patch)])
}

/// The running Git's `(major, minor, patch)`; unparsable output refuses.
pub fn git_version(repo_root: &Path, runner: Option<&Runner>) -> Res<(u64, u64, u64)> {
    let out = git(repo_root, &["version"], runner, Mode::Read)?;
    let Some([major, minor, patch]) = parse_git_version(&out) else {
        return Err(refused(
            format!("git version returned {}", py_repr_str(&out)),
            &[("stdout", string(&out))],
        ));
    };
    Ok((number(major)?, number(minor)?, number(patch)?))
}

/// Every configured `merge.<name>.driver` key, from every scope.
pub fn merge_drivers(repo_root: &Path, runner: Option<&Runner>) -> Res<Vec<String>> {
    let args = ["config", "--get-regexp", r"^merge\..*\.driver$"];
    let out = probe(repo_root, &args, runner, Mode::Read)?.unwrap_or_default();
    let lines = lines(&out).into_iter();
    Ok(lines
        .filter(|line| !line.is_empty())
        .map(|line| line.split(' ').next().unwrap_or(line).to_owned())
        .collect())
}

/// `git merge-tree --write-tree a b`: the merged tree, or `None` on a conflict (exit 1). It writes
/// only unreferenced objects. Any other exit, or unparsable output, refuses.
pub fn merge_tree(
    repo_root: &Path,
    a: &str,
    b: &str,
    runner: Option<&Runner>,
) -> Res<Option<String>> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--no-messages",
        "--end-of-options",
        a,
        b,
    ];
    let (argv, result) = run(repo_root, &args, runner, Mode::Read)?;
    let (out, stderr) = (text(&result.stdout), stripped(&result.stderr));
    let lines = lines(&out);
    let tree = lines.first().copied().unwrap_or("");
    let shaped = is_object_id(tree) && stderr.is_empty();
    // A conflict is exit 1 with the merged tree and the conflicted paths; an unmergeable argument
    // is exit 1 too, with only a message.
    if result.status == 1 && shaped && lines.len() > 1 {
        return Ok(None);
    }
    if result.status != 0 || !shaped || lines.len() != 1 {
        let shown = if stderr.is_empty() {
            py_strip(&out)
        } else {
            &stderr
        };
        let message = format!(
            "git merge-tree failed (exit {}): {}",
            result.status,
            py_repr_str(shown)
        );
        let extra = [("stdout", string(&out))];
        return Err(failure(message, &argv, Some(&result), &extra));
    }
    Ok(Some(tree.to_owned()))
}

/// The absolute Git common directory, shared by every linked worktree.
pub fn common_dir(repo_root: &Path, runner: Option<&Runner>) -> Res<PathBuf> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let line = single_line(&out, "git rev-parse --git-common-dir")?;
    Ok(py_normalize(Path::new(&line)))
}

/// Whether `HEAD`'s committed tree lists `path`. An unborn `HEAD` (exit 128, confirmed by two more
/// reads) lists nothing. Any other outcome refuses.
pub fn head_tree_has(repo_root: &Path, path: &str, runner: Option<&Runner>) -> Res<bool> {
    let args = ["ls-tree", "-z", "HEAD", "--", path];
    let (argv, result) = run(repo_root, &args, runner, Mode::Read)?;
    if result.status == 0 {
        return Ok(!result.stdout.is_empty());
    }
    if result.status == 128 {
        let args = ["rev-parse", "--verify", "-q", "HEAD"];
        let (_, verify) = run(repo_root, &args, runner, Mode::Read)?;
        let (_, symbolic) = run(
            repo_root,
            &["symbolic-ref", "-q", "HEAD"],
            runner,
            Mode::Read,
        )?;
        if verify.status == 1 && verify.stdout.is_empty() && symbolic.status == 0 {
            return Ok(false);
        }
    }
    let message = format!(
        "cannot list {path} at HEAD (exit {}): {}",
        result.status,
        stripped(&result.stderr)
    );
    Err(failure(message, &argv, Some(&result), &[]))
}

/// `remote`'s fetch URL, or `None` when no such remote exists.
pub fn remote_url(repo_root: &Path, remote: &str, runner: Option<&Runner>) -> Res<Option<String>> {
    let args = ["remote", "get-url", "--", remote];
    match probe_absent(
        repo_root,
        &args,
        runner,
        2,
        Some("No such remote"),
        Mode::Read,
    )? {
        None => Ok(None),
        Some(out) => single_line(&out, "git remote get-url").map(Some),
    }
}

/// `(full ref name, commit)` for each of `refs` the remote has, in the remote's order, an
/// annotated tag peeled to its commit. Contacts the remote; never updates a local ref.
pub fn ls_remote(
    repo_root: &Path,
    remote: &str,
    refs: &[String],
    runner: Option<&Runner>,
) -> Res<Vec<(String, String)>> {
    // Python checks a set: of several bad names, any one can be the one it reports.
    if let Some(name) = refs.iter().find(|name| !name.starts_with("refs/")) {
        return Err(refused(
            format!("ls_remote needs full ref names, got {}", py_repr_str(name)),
            &[("ref", string(name))],
        ));
    }
    let wanted: BTreeSet<&String> = refs.iter().collect();
    let mut args: Vec<String> = ["ls-remote", "--", remote].map(str::to_owned).into();
    for name in &wanted {
        // A pattern does not match its own peeled `^{}` line; ask for both.
        args.extend([(*name).clone(), format!("{name}^{{}}")]);
    }
    let out = git(repo_root, &as_strs(&args), runner, Mode::Read)?;
    // Pattern matching is by trailing path components; keep exact names only.
    let mut listing = peeled_listing(&out)?;
    listing.retain(|(name, _)| wanted.contains(name));
    Ok(listing)
}

/// `(tag short name, commit)` for every tag `remote` has, an annotated tag peeled to its commit.
/// Contacts the remote; never updates a local ref.
pub fn ls_remote_tags(
    repo_root: &Path,
    remote: &str,
    runner: Option<&Runner>,
) -> Res<Vec<(String, String)>> {
    let args = ["ls-remote", "--tags", "--", remote];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let mut tags = Vec::new();
    for (name, oid) in peeled_listing(&out)? {
        let Some(tag) = name.strip_prefix("refs/tags/") else {
            return Err(refused(
                format!("git ls-remote --tags returned {}", py_repr_str(&name)),
                &[("stdout", string(&out))],
            ));
        };
        tags.push((tag.to_owned(), oid));
    }
    Ok(tags)
}

/// `git ls-remote` output as `(ref, oid)`, each `^{}` line replacing its ref's own object.
fn peeled_listing(out: &str) -> Res<Vec<(String, String)>> {
    let mut direct: Dict<String> = Dict::new();
    let mut peeled: HashMap<&str, &str> = HashMap::new();
    for line in lines(out) {
        match line.split_once('\t') {
            Some((oid, name)) if matches!(length(oid), 40 | 64) => match name.strip_suffix("^{}") {
                Some(name) => {
                    peeled.insert(name, oid);
                }
                None => direct.set(name, oid.to_owned()),
            },
            _ => {
                return Err(refused(
                    format!(
                        "git ls-remote returned an unexpected line: {}",
                        py_repr_str(line)
                    ),
                    &[("stdout", string(out))],
                ))
            }
        }
    }
    let mut listing = direct.items;
    for (name, oid) in &mut listing {
        if let Some(commit) = peeled.get(name.as_str()) {
            *oid = (*commit).to_owned();
        }
    }
    Ok(listing)
}

/// The bytes of `path` in `rev`'s tree, or `None` when that tree has no such file. An unknown
/// `rev`, or an entry that is not a regular file, refuses.
pub fn show(
    repo_root: &Path,
    rev: &str,
    path: &str,
    runner: Option<&Runner>,
) -> Res<Option<Vec<u8>>> {
    let args = ["ls-tree", "-z", "--end-of-options", rev, "--", path];
    let listing = git(repo_root, &args, runner, Mode::Read)?;
    if listing.is_empty() {
        return Ok(None);
    }
    let entries = nul_fields(&listing);
    let Some(entry) = entries.first() else {
        return Err(WorkflowError::builtin("IndexError", "list index out of range").into());
    };
    let (meta, name) = entry.split_once('\t').unwrap_or((entry, ""));
    let fields = py_split_ws(meta);
    let (mode, kind, oid) = match fields[..] {
        [mode, kind, oid] if entries.len() == 1 && name == path => (mode, kind, oid),
        _ => {
            return Err(refused(
                format!("git ls-tree returned an unexpected listing for {path} at {rev}"),
                &[
                    ("stdout", string(&listing)),
                    ("rev", string(rev)),
                    ("path", string(path)),
                ],
            ))
        }
    };
    if kind != "blob" || !matches!(mode, "100644" | "100755") {
        return Err(refused(
            format!("{path} at {rev} is a {kind} with mode {mode}, not a regular file"),
            &[
                ("rev", string(rev)),
                ("path", string(path)),
                ("mode", string(mode)),
                ("kind", string(kind)),
            ],
        ));
    }
    let (argv, result) = run(repo_root, &["cat-file", "blob", oid], runner, Mode::Read)?;
    if result.status != 0 {
        let message = format!("cannot read {path} ({oid}) at {rev}");
        return Err(failure(message, &argv, Some(&result), &[]));
    }
    Ok(Some(result.stdout))
}

/// The `(key, value)` trailers of `commit`'s message, in order: the same last-paragraph rule `git
/// interpret-trailers --parse` uses.
pub fn commit_trailers(
    repo_root: &Path,
    commit: &str,
    runner: Option<&Runner>,
) -> Res<Vec<(String, String)>> {
    let format = "--format=%(trailers:only=true,unfold=true)";
    let args = ["show", "-s", format, "--end-of-options", commit];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let mut trailers = Vec::new();
    for line in lines(&out) {
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(refused(
                format!("unexpected trailer line {} in {commit}", py_repr_str(line)),
                &[("commit", string(commit)), ("stdout", string(&out))],
            ));
        };
        trailers.push((py_strip(key).to_owned(), py_strip(value).to_owned()));
    }
    Ok(trailers)
}

/// The message of a raw commit or tag object: the bytes after the header's first blank line
/// (empty when there is none).
fn object_message(raw: &[u8]) -> Vec<u8> {
    let blank = raw.windows(2).position(|pair| pair == b"\n\n");
    blank.map_or_else(Vec::new, |at| raw[at + 2..].to_vec())
}

/// `git cat-file <kind> <rev>`, its message part, with `evidence` in the refusal.
fn read_object_message(
    repo_root: &Path,
    kind: &str,
    rev: &str,
    runner: Option<&Runner>,
    evidence: &[(&str, Value)],
) -> Res<Vec<u8>> {
    let (argv, result) = run(repo_root, &["cat-file", kind, rev], runner, Mode::Read)?;
    if result.status != 0 {
        let message = format!(
            "git cat-file {kind} {rev} failed (exit {}): {}",
            result.status,
            stripped(&result.stderr)
        );
        return Err(failure(message, &argv, Some(&result), evidence));
    }
    Ok(object_message(&result.stdout))
}

/// `commit`'s full message as bytes, exactly as stored. No encoding is assumed.
pub fn commit_message(repo_root: &Path, commit: &str, runner: Option<&Runner>) -> Res<Vec<u8>> {
    let evidence = [("commit", string(commit))];
    read_object_message(repo_root, "commit", commit, runner, &evidence)
}

/// The message of the annotated tag object `refs/tags/<tag>` as bytes, exactly as stored. `None`
/// when the ref names no tag object (a lightweight tag); a failed read, an absent tag included,
/// refuses.
pub fn tag_message(repo_root: &Path, tag: &str, runner: Option<&Runner>) -> Res<Option<Vec<u8>>> {
    let evidence = [("tag", string(tag))];
    tag_object_message(repo_root, &format!("refs/tags/{tag}"), runner, &evidence)
}

/// The message of `remote`'s tag `tag`, whatever the local `refs/tags/<tag>` holds: the object
/// `ls-remote` names is fetched with no destination and no `FETCH_HEAD`, so no local ref changes,
/// and read by its id. `None` for a lightweight tag; an absent tag, or a failed fetch or read,
/// refuses.
pub fn remote_tag_message(
    repo_root: &Path,
    remote: &str,
    tag: &str,
    runner: Option<&Runner>,
) -> Res<Option<Vec<u8>>> {
    let name = format!("refs/tags/{tag}");
    let out = git(
        repo_root,
        &["ls-remote", "--", remote, &name],
        runner,
        Mode::Read,
    )?;
    let direct: Vec<&str> = lines(&out)
        .into_iter()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(_, found)| *found == name)
        .map(|(oid, _)| oid)
        .collect();
    let [oid] = direct[..] else {
        return Err(refused(
            format!("{remote} has no single tag {tag} to read"),
            &[
                ("tag", string(tag)),
                ("remote", string(remote)),
                ("stdout", string(&out)),
            ],
        ));
    };
    let args = [
        "fetch",
        "--no-tags",
        "--no-write-fetch-head",
        "--",
        remote,
        &name,
    ];
    git(repo_root, &args, runner, Mode::Change)?;
    let evidence = [("tag", string(tag)), ("remote", string(remote))];
    tag_object_message(repo_root, oid, runner, &evidence)
}

fn tag_object_message(
    repo_root: &Path,
    rev: &str,
    runner: Option<&Runner>,
    evidence: &[(&str, Value)],
) -> Res<Option<Vec<u8>>> {
    let out = git(repo_root, &["cat-file", "-t", rev], runner, Mode::Read)?;
    if single_line(&out, &format!("git cat-file -t {rev}"))? != "tag" {
        return Ok(None);
    }
    read_object_message(repo_root, "tag", rev, runner, evidence).map(Some)
}

/// `tempfile.TemporaryDirectory(prefix=...)`; the directory is removed on drop.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        // Python would raise here. Git writes nothing in it, so only an outside change fails.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What `git interpret-trailers --parse` prints for a blank line followed by `paragraph`: empty
/// when the paragraph is no trailer block.
///
/// No Git configuration is read, since `trailer.separators` and `trailer.<token>.*` change what
/// parses: the caller's settings do not reach Git, the system and global files are disabled, and Git
/// runs in a private empty directory whose parent is a ceiling.
pub fn parse_trailers(paragraph: &str) -> Res<String> {
    let mut env = environ();
    env.retain(|name, _| !name.as_encoded_bytes().starts_with(b"GIT_"));
    settle(&mut env, Work::Read);
    let scratch = SystemTempRoot
        .make_dir("trailer-parse-")
        .map_err(|error| temp_error(&error))?;
    let scratch = Scratch(scratch);
    for (name, value) in [
        ("LC_ALL", "C".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        (
            "GIT_CEILING_DIRECTORIES",
            py_parent(&scratch.0).into_os_string(),
        ),
    ] {
        env.insert(name.into(), value);
    }
    let argv: Vec<OsString> = ["git", "interpret-trailers", "--parse"]
        .map(Into::into)
        .into();
    let result = subprocess::run(&Call {
        argv: &argv,
        env: &env,
        cwd: Some(&scratch.0),
        input: Input::Data(format!("\n{paragraph}\n").as_bytes()),
        timeout: timeout_seconds(),
        is_the_users: false,
    })
    .map_err(|error| could_not_run("interpret-trailers", &argv, error))?;
    if result.status != 0 {
        return Err(failed("interpret-trailers", &argv, &result));
    }
    Ok(text(&result.stdout))
}

/// The `OSError` of `tempfile.mkdtemp`.
pub(crate) fn temp_error(error: &std::io::Error) -> WorkflowError {
    match error.raw_os_error() {
        Some(_) => oserror(error, None, None),
        // `FileNotFoundError(ENOENT, "No usable temporary directory found in [...]")`.
        None => WorkflowError::builtin("FileNotFoundError", format!("[Errno 2] {error}")),
    }
}

/// `(worktree path, branch short name, or None when detached)` for every worktree of the
/// repository (the main one included; a bare main repository is omitted). Read-only.
pub fn worktree_branches(
    repo_root: &Path,
    runner: Option<&Runner>,
) -> Res<Vec<(String, Option<String>)>> {
    let args = ["worktree", "list", "--porcelain", "-z"];
    let out = git(repo_root, &args, runner, Mode::Read)?;
    let mut result: Dict<Option<String>> = Dict::new();
    let mut record: Dict<Value> = Dict::new();
    // The end of the output closes the last record, as an empty field does.
    for field in out.split('\0').chain([""]) {
        if !field.is_empty() {
            let (key, value) = field.split_once(' ').unwrap_or((field, ""));
            record.set(key, string(value));
            continue;
        }
        if record.items.is_empty() {
            continue;
        }
        let closed = std::mem::replace(&mut record, Dict::new());
        let value = |key: &str| match closed.get(key) {
            Some(Value::Str(value)) => Some(value.as_str()),
            _ => None,
        };
        let Some(path) = value("worktree") else {
            let shown = Value::Dict(closed.items).py_repr()?;
            return Err(refused(
                format!("git worktree list returned a record without a path: {shown}"),
                &[("stdout", string(&out))],
            ));
        };
        if value("bare").is_some() {
            continue;
        }
        let branch = match value("branch") {
            None => None,
            Some(full) => match full.strip_prefix("refs/heads/") {
                Some(name) => Some(name.to_owned()),
                None => {
                    return Err(refused(
                        format!("worktree {path} is on {full}"),
                        &[("stdout", string(&out))],
                    ))
                }
            },
        };
        result.set(path, branch);
    }
    Ok(result.items)
}

// ---------------------------------------------------------------------------
// Fetch.
// ---------------------------------------------------------------------------

fn check_fetch_refspec(remote: &str, refspec: &str) -> Res<()> {
    let tracking = format!("refs/remotes/{remote}/");
    if let Some((src, dst)) = refspec.split_once(':') {
        // A leading `+` (a forced update) fails the first test too.
        if src.starts_with("refs/")
            && (dst.starts_with(&tracking) || (src == "refs/tags/*" && dst == "refs/tags/*"))
        {
            return Ok(());
        }
    }
    Err(refused(
        format!(
            "refusing fetch refspec {}: only a non-forced refspec into refs/remotes/{remote}/, or \
             refs/tags/*:refs/tags/*, is allowed",
            py_repr_str(refspec)
        ),
        &[("refspec", string(refspec)), ("remote", string(remote))],
    ))
}

/// Fetch explicit `refspecs` from `remote`: each into `refs/remotes/<remote>/...`, or the one tag
/// refspec `refs/tags/*:refs/tags/*`, which fails rather than overwrites when a local tag differs.
/// Never `--force`, never `--prune`, never onto a local branch.
pub fn fetch(
    repo_root: &Path,
    remote: &str,
    refspecs: &[String],
    runner: Option<&Runner>,
) -> Res<()> {
    if refspecs.is_empty() {
        return Err(refused(
            "fetch needs at least one refspec",
            &[("remote", string(remote))],
        ));
    }
    for refspec in refspecs {
        check_fetch_refspec(remote, refspec)?;
    }
    let mut args = vec!["fetch", "--no-tags", "--no-write-fetch-head", "--", remote];
    args.extend(refspecs.iter().map(String::as_str));
    git(repo_root, &args, runner, Mode::Change).map(drop)
}

/// Fetch `branch` into `refs/remotes/<remote>/<branch>` and return the commit it now names.
pub fn fetch_branch(
    repo_root: &Path,
    remote: &str,
    branch: &str,
    runner: Option<&Runner>,
) -> Res<String> {
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let refspec = format!("refs/heads/{branch}:{tracking}");
    fetch(repo_root, remote, &[refspec], runner)?;
    ref_commit(repo_root, &tracking, runner, false)?.ok_or_else(|| {
        refused(
            format!("{tracking} is missing right after fetching it"),
            &[("ref", string(&tracking))],
        )
    })
}

// ---------------------------------------------------------------------------
// Branches.
// ---------------------------------------------------------------------------

fn require_clean(repo_root: &Path, action: &str, runner: Option<&Runner>) -> Res<()> {
    let changes = tracked_changes(repo_root, runner, false)?;
    if changes.is_empty() {
        return Ok(());
    }
    Err(refused(
        format!("refusing to {action}: the tracked tree has changes"),
        &[("tracked_changes", strings(&changes))],
    ))
}

/// `git switch -c <branch>` at `HEAD`, carrying the working tree. Refuses when the branch already
/// exists.
pub fn create_and_switch(repo_root: &Path, branch: &str, runner: Option<&Runner>) -> Res<()> {
    if ref_commit(repo_root, &format!("refs/heads/{branch}"), runner, false)?.is_some() {
        return Err(refused(
            format!("refusing to create {branch}: it already exists"),
            &[("branch", string(branch))],
        ));
    }
    git(repo_root, &["switch", "-c", branch], runner, Mode::Change).map(drop)
}

/// `git switch <branch>` where `branch` points at `HEAD`'s own commit (adopting a
/// crash-interrupted bind, I4): the tree does not change, so the working tree is carried over.
/// Refuses unless the branch exists at exactly `HEAD`.
pub fn switch_at_head(repo_root: &Path, branch: &str, runner: Option<&Runner>) -> Res<()> {
    let head = head_state(repo_root, runner, false)?.commit;
    let target = ref_commit(repo_root, &format!("refs/heads/{branch}"), runner, false)?;
    if head.is_none() || target != head {
        let shown = |commit: &Option<String>| commit.clone().unwrap_or_else(|| "None".to_owned());
        return Err(refused(
            format!(
                "refusing to switch to {branch}: it is at {}, not at HEAD ({})",
                shown(&target),
                shown(&head)
            ),
            &[
                ("branch", string(branch)),
                ("branch_commit", optional(target.as_deref())),
                ("head", optional(head.as_deref())),
            ],
        ));
    }
    git(
        repo_root,
        &["switch", "--no-guess", branch],
        runner,
        Mode::Change,
    )
    .map(drop)
}

/// `git switch <branch>` (close-out only). Requires a clean tracked tree; never discards changes.
pub fn switch(repo_root: &Path, branch: &str, runner: Option<&Runner>) -> Res<()> {
    require_clean(repo_root, &format!("switch to {branch}"), runner)?;
    git(
        repo_root,
        &["switch", "--no-guess", branch],
        runner,
        Mode::Change,
    )
    .map(drop)
}

/// Fast-forward `branch` (which must be checked out) to `onto` (`merge --ff-only`) and return the
/// new tip. Refuses anything that is not a fast-forward.
pub fn fast_forward(
    repo_root: &Path,
    branch: &str,
    onto: &str,
    runner: Option<&Runner>,
) -> Res<Option<String>> {
    let state = head_state(repo_root, runner, false)?;
    if state.branch.as_deref() != Some(branch) {
        let on = state.branch.as_deref().filter(|name| !name.is_empty());
        return Err(refused(
            format!(
                "refusing to fast-forward {branch}: HEAD is on {}",
                on.unwrap_or("a detached commit")
            ),
            &[
                ("branch", string(branch)),
                ("head_branch", optional(state.branch.as_deref())),
            ],
        ));
    }
    let args = ["merge", "--ff-only", "--no-edit", onto];
    git(repo_root, &args, runner, Mode::Change)?;
    Ok(head_state(repo_root, runner, false)?.commit)
}

/// `git config <args>`'s output, or `None` when no key matches (exit 1, nothing on either stream).
pub fn config_probe(
    repo_root: &Path,
    args: &[&str],
    runner: Option<&Runner>,
) -> Res<Option<String>> {
    let args: Vec<&str> = [&["config"], args].concat();
    probe(repo_root, &args, runner, Mode::Quiet)
}

/// `git checkout -q -B <branch> <base>` with hooks, automatic gc and maintenance off. Only ever
/// called on the Codex worker's private clone, which the Controller has just made, never
/// on a target repository.
pub fn checkout_branch_at(
    repo_root: &Path,
    branch: &str,
    base: &str,
    runner: Option<&Runner>,
) -> Res<()> {
    let args = [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "checkout",
        "-q",
        "-B",
        branch,
        base,
        "--",
    ];
    git(repo_root, &args, runner, Mode::Change).map(drop)
}

// ---------------------------------------------------------------------------
// The Codex worker's landing: every write runs no hook and no automatic maintenance.
// ---------------------------------------------------------------------------

/// The one hardened option set of the landing's fetch, merge and ref delete (and its status
/// reads): file hooks, an fsmonitor program, automatic gc and maintenance and the config hooks of
/// every event in Python's `LANDING_HOOK_EVENTS` are off.
pub const LANDING_CONFIG: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "hook.reference-transaction.enabled=false",
    "-c",
    "hook.post-index-change.enabled=false",
    "-c",
    "hook.post-merge.enabled=false",
    "-c",
    "hook.pre-merge-commit.enabled=false",
    "-c",
    "hook.post-checkout.enabled=false",
    "-c",
    "hook.post-commit.enabled=false",
    "-c",
    "hook.post-rewrite.enabled=false",
    "-c",
    "hook.pre-auto-gc.enabled=false",
];

/// What the landing's fetch adds: a crafted object or a non-file transport is refused by Git.
pub const LANDING_FETCH_CONFIG: &[&str] = &[
    "-c",
    "fetch.fsckObjects=true",
    "-c",
    "transfer.fsckObjects=true",
    "-c",
    "protocol.allow=never",
    "-c",
    "protocol.file.allow=always",
];

pub const LANDING_REF_PREFIX: &str = "refs/controller/landing/";

/// A pattern that ends in `$` also matches before one final newline, as in Python.
fn without_final_newline(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]*$`.
fn is_landing_job_id(text: &str) -> bool {
    let text = without_final_newline(text).as_bytes();
    text.first().is_some_and(u8::is_ascii_alphanumeric)
        && text
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `^[^\s~^:?*\[\\]+$`.
fn is_landing_branch(text: &str) -> bool {
    let text = without_final_newline(text);
    !text.is_empty()
        && !text
            .chars()
            .any(|c| is_space(c) || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}

fn landing_ref(job_id: &str) -> Res<String> {
    if !is_landing_job_id(job_id)
        || job_id.contains("..")
        || job_id.ends_with(".lock")
        || job_id.ends_with('.')
    {
        return Err(refused(
            format!("refusing landing ref for job id {}", py_repr_str(job_id)),
            &[("job_id", string(job_id))],
        ));
    }
    Ok(format!("{LANDING_REF_PREFIX}{job_id}"))
}

/// Only `refs/heads/<name>:refs/controller/landing/<id>`: no `+`, no wildcard, no other source or
/// destination.
pub fn check_landing_refspec(refspec: &str) -> Res<()> {
    let (src, dst) = refspec.split_once(':').unwrap_or((refspec, ""));
    // The two prefixes also exclude a leading `+`, and the two patterns a second `:`.
    let ok = !refspec.contains('*')
        && src
            .strip_prefix("refs/heads/")
            .is_some_and(|name| is_landing_branch(name) && !name.contains(".."))
        && dst
            .strip_prefix(LANDING_REF_PREFIX)
            .is_some_and(is_landing_job_id);
    if ok {
        return Ok(());
    }
    Err(refused(
        format!(
            "refusing landing refspec {}: only refs/heads/<name>:{LANDING_REF_PREFIX}<job id> is \
             allowed",
            py_repr_str(refspec)
        ),
        &[("refspec", string(refspec))],
    ))
}

/// The one private runner of the landing's writes: `git -C <root>` with [`LANDING_CONFIG`].
fn landing_git(
    repo_root: &Path,
    args: &[impl AsRef<OsStr>],
    runner: Option<&Runner>,
    fetch: bool,
) -> Res<()> {
    let added = if fetch { LANDING_FETCH_CONFIG } else { &[] };
    let options = [LANDING_CONFIG, added].concat();
    let (argv, result) = run_with(repo_root, &options, args, runner, Mode::Change)?;
    if result.status != 0 {
        return Err(failed(&shown(args[0].as_ref()), &argv, &result));
    }
    Ok(())
}

/// Fetch the clone's `refs/heads/<branch>` into `refs/controller/landing/<job id>` of `repo_root`.
pub fn landing_fetch(
    repo_root: &Path,
    path: &Path,
    branch: &str,
    job_id: &str,
    runner: Option<&Runner>,
) -> Res<()> {
    let refspec = format!("refs/heads/{branch}:{}", landing_ref(job_id)?);
    check_landing_refspec(&refspec)?;
    let path = py_normalize(path);
    let options = [
        "fetch",
        "--no-tags",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
        "--",
    ];
    let mut args: Vec<&OsStr> = options.map(OsStr::new).into();
    args.extend([path.as_os_str(), OsStr::new(&refspec)]);
    landing_git(repo_root, &args, runner, true)
}

/// `git merge --ff-only --no-overwrite-ignore <sha>`: Git refuses (exit 1) when the range adds a
/// path that is an ignored file of this repository.
pub fn landing_merge(repo_root: &Path, sha: &str, runner: Option<&Runner>) -> Res<()> {
    if !is_full_id(sha) {
        return Err(refused(
            format!(
                "refusing to merge {}: not a full commit id",
                py_repr_str(sha)
            ),
            &[("commit", string(sha))],
        ));
    }
    let args = [
        "merge",
        "--ff-only",
        "--no-overwrite-ignore",
        "--no-edit",
        sha,
    ];
    landing_git(repo_root, &args, runner, false)
}

/// Delete `refs/controller/landing/<job id>`: the stated, narrow exception to "never deletes a
/// ref".
pub fn landing_delete_ref(repo_root: &Path, job_id: &str, runner: Option<&Runner>) -> Res<()> {
    let name = landing_ref(job_id)?;
    landing_git(repo_root, &["update-ref", "-d", &name], runner, false)
}

/// Reads of the Codex worker's clone, where the worker could have written
/// `.git/objects/info/commit-graph`, read parents from the objects.
pub const NO_COMMIT_GRAPH: &[&str] = &["-c", "core.commitGraph=false"];

/// [`git`] with [`NO_COMMIT_GRAPH`] and the quiet options.
fn clone_git(repo_root: &Path, args: &[&str], runner: Option<&Runner>) -> Res<String> {
    git(
        repo_root,
        &[NO_COMMIT_GRAPH, args].concat(),
        runner,
        Mode::Quiet,
    )
}

fn require_full_id(rev: &str) -> Res<()> {
    if is_full_id(rev) {
        return Ok(());
    }
    Err(refused(
        format!(
            "refusing to diff {}: not a full commit id",
            py_repr_str(rev)
        ),
        &[("commit", string(rev))],
    ))
}

/// `text.split("\0")` without the empty field after the last NUL.
fn terminated_fields(text: &str) -> Vec<&str> {
    let mut fields: Vec<&str> = text.split('\0').collect();
    fields.pop_if(|field| field.is_empty());
    fields
}

/// `(status letter, path)` for `git diff --name-status -z --no-renames <base> [<tip>] --`, in
/// Git's order. Without `tip` the commit is compared with the working tree. `base` and `tip` must
/// be full commit ids.
pub fn diff_name_status(
    repo_root: &Path,
    base: &str,
    tip: Option<&str>,
    runner: Option<&Runner>,
) -> Res<Vec<(String, String)>> {
    for rev in [Some(base), tip].into_iter().flatten() {
        require_full_id(rev)?;
    }
    let mut args = vec![
        "diff",
        "--name-status",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        base,
    ];
    args.extend(tip);
    args.push("--");
    let out = clone_git(repo_root, &args, runner)?;
    let fields = terminated_fields(&out);
    if !fields.len().is_multiple_of(2) {
        return Err(refused(
            format!(
                "git diff returned an unexpected record: {}",
                py_repr_str(&out)
            ),
            &[("stdout", string(&out))],
        ));
    }
    Ok(fields
        .as_chunks()
        .0
        .iter()
        .map(|[status, path]| ((*status).to_owned(), (*path).to_owned()))
        .collect())
}

/// Every ref of `repo_root` (`for-each-ref`), full names, sorted.
pub fn clone_refs(repo_root: &Path, runner: Option<&Runner>) -> Res<Vec<String>> {
    let args = ["for-each-ref", "--format=%(refname)"];
    let out = clone_git(repo_root, &args, runner)?;
    // A name can hold what other lines end with.
    let mut names: Vec<String> = out
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort();
    Ok(names)
}

/// The ref `HEAD` is a symbolic ref to, or `None` for a detached `HEAD`.
pub fn head_symref(repo_root: &Path, runner: Option<&Runner>) -> Res<Option<String>> {
    match probe(
        repo_root,
        &["symbolic-ref", "-q", "HEAD"],
        runner,
        Mode::Quiet,
    )? {
        None => Ok(None),
        Some(out) => single_line(&out, "git symbolic-ref HEAD").map(Some),
    }
}

/// Whether `base` is an ancestor of `tip` and not `tip` itself, read with the commit graph off.
pub fn strict_descendant(
    repo_root: &Path,
    base: &str,
    tip: &str,
    runner: Option<&Runner>,
) -> Res<bool> {
    if base == tip {
        return Ok(false);
    }
    let args = [NO_COMMIT_GRAPH, &["merge-base", "--is-ancestor", base, tip]].concat();
    let (argv, result) = run(repo_root, &args, runner, Mode::Quiet)?;
    ancestor_answer(base, tip, &argv, &result)
}

/// `(commit, parents)` for `base..tip`, oldest first, at most `limit` commits, read with the
/// commit graph off.
pub fn range_commits(
    repo_root: &Path,
    base: &str,
    tip: &str,
    limit: i64,
    runner: Option<&Runner>,
) -> Res<Vec<(String, Vec<String>)>> {
    let (count, range) = (format!("--max-count={limit}"), format!("{base}..{tip}"));
    let args = [
        "rev-list",
        "--parents",
        "--reverse",
        &count,
        "--end-of-options",
        &range,
    ];
    let out = clone_git(repo_root, &args, runner)?;
    let mut commits = Vec::new();
    for line in lines(&out) {
        if let Some((commit, parents)) = py_split_ws(line).split_first() {
            let parents = parents.iter().map(|parent| (*parent).to_owned()).collect();
            commits.push(((*commit).to_owned(), parents));
        }
    }
    Ok(commits)
}

/// `git diff-tree -r -z --raw` between two commits, with every configured difference off.
fn raw_diff(repo_root: &Path, old: &str, new: &str, runner: Option<&Runner>) -> Res<String> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--no-textconv",
        "--no-ext-diff",
        "--ignore-submodules=none",
        old,
        new,
        "--",
    ];
    clone_git(repo_root, &args, runner)
}

/// Whether `commit`'s own diff against `parent` has a `.gitmodules` change or a gitlink (mode
/// 160000). `--ignore-submodules=none` is explicit: without it `diff-tree` honours an `ignore =
/// all` in the `.gitmodules` of the repository it reads.
pub fn commit_touches_submodule(
    repo_root: &Path,
    commit: &str,
    parent: &str,
    runner: Option<&Runner>,
) -> Res<bool> {
    let out = raw_diff(repo_root, parent, commit, runner)?;
    let fields: Vec<&str> = out.split('\0').collect();
    // `:<old mode> <new mode> <old sha> <new sha> <status>` NUL `<path>` NUL ...
    for [meta, path] in fields.as_chunks().0 {
        let Some(meta) = meta.strip_prefix(':') else {
            break;
        };
        if py_split_ws(meta)
            .iter()
            .take(2)
            .any(|mode| *mode == "160000")
            || *path == ".gitmodules"
            || path.ends_with("/.gitmodules")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// One record of [`diff_raw`]: old mode, new mode, status letter, path.
pub type RawChange = (String, String, String, String);

/// The net change of `base` to `tip` in Git's order, read with the commit graph off. A missing
/// side is mode `000000`; a rename is a deletion and an addition. `base` and `tip` must be full
/// commit ids.
pub fn diff_raw(
    repo_root: &Path,
    base: &str,
    tip: &str,
    runner: Option<&Runner>,
) -> Res<Vec<RawChange>> {
    for rev in [base, tip] {
        require_full_id(rev)?;
    }
    let out = raw_diff(repo_root, base, tip, runner)?;
    let mut changes = Vec::new();
    for record in terminated_fields(&out).chunks(2) {
        let meta = record[0].strip_prefix(':').map(py_split_ws);
        match (meta.as_deref(), record.get(1)) {
            (Some([old, new, _, _, status]), Some(path)) => changes.push((
                (*old).to_owned(),
                (*new).to_owned(),
                first(status, 1).to_owned(),
                (*path).to_owned(),
            )),
            _ => {
                return Err(refused(
                    format!(
                        "git diff-tree returned an unexpected record: {}",
                        py_repr_str(record[0])
                    ),
                    &[("stdout", string(&out))],
                ))
            }
        }
    }
    Ok(changes)
}

/// `(tracked, untracked)`: how many tracked paths differ from `HEAD` (staged or in the work tree,
/// a rename read as its two sides) and how many untracked, non-ignored paths there are, with
/// `config` (`-c` options) ahead of the command. An unreadable record, or any failure, refuses.
pub fn status_counts(
    repo_root: &Path,
    config: &[String],
    runner: Option<&Runner>,
) -> Res<(usize, usize)> {
    let mut args = as_strs(config);
    args.extend([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
    ]);
    let out = git(repo_root, &args, runner, Mode::Quiet)?;
    let (mut tracked, mut untracked) = (0, 0);
    for entry in out.split('\0').filter(|entry| !entry.is_empty()) {
        if status_path(entry).is_empty() || !after(entry, 2).starts_with(' ') {
            return Err(refused(
                format!(
                    "git status returned an unexpected record: {}",
                    py_repr_str(entry)
                ),
                &[("stdout", string(&out))],
            ));
        }
        match first(entry, 2) {
            "??" => untracked += 1,
            "!!" => {}
            _ => tracked += 1,
        }
    }
    Ok((tracked, untracked))
}

/// Push the local `branch` to the same name on `remote` as a fast-forward, returning the pushed
/// commit. The remote ref is fetched first; unless it is absent or an ancestor of the local tip
/// the push is refused locally, without contacting the remote again. The push itself is a plain
/// refspec: no `+`, no `--force*`.
pub fn push_branch(
    repo_root: &Path,
    remote: &str,
    branch: &str,
    runner: Option<&Runner>,
) -> Res<String> {
    let name = format!("refs/heads/{branch}");
    let Some(local) = ref_commit(repo_root, &name, runner, false)? else {
        return Err(refused(
            format!("refusing to push {branch}: no such local branch"),
            &[("branch", string(branch))],
        ));
    };
    if !ls_remote(repo_root, remote, std::slice::from_ref(&name), runner)?.is_empty() {
        let remote_commit = fetch_branch(repo_root, remote, branch, runner)?;
        if !is_ancestor(repo_root, &remote_commit, &local, runner)? {
            return Err(refused(
                format!(
                    "refusing to push {branch}: {remote}'s {branch} ({remote_commit}) is not an \
                     ancestor of the local tip ({local})"
                ),
                &[
                    ("branch", string(branch)),
                    ("remote", string(remote)),
                    ("remote_commit", string(remote_commit)),
                    ("local_commit", string(local)),
                    ("reason", string("not_fast_forward")),
                ],
            ));
        }
    }
    let refspec = format!("{name}:{name}");
    let args = ["push", "--porcelain", "--", remote, &refspec];
    git(repo_root, &args, runner, Mode::Change)?;
    Ok(local)
}

// ---------------------------------------------------------------------------
// Tags.
// ---------------------------------------------------------------------------

/// Create the annotated tag `tag` at `commit`, as `tagger` (`(name, email)`) when given, else the
/// configured identity. Refuses when a local tag of that name exists, at any commit.
///
/// The message is stored verbatim, with a final newline added when it lacks one. The tag is never
/// signed, so its stored message is exactly that text.
pub fn create_annotated_tag(
    repo_root: &Path,
    tag: &str,
    commit: &str,
    message: &str,
    tagger: Option<(&str, &str)>,
    runner: Option<&Runner>,
) -> Res<()> {
    if let Some(existing) = tag_commit(repo_root, tag, runner)? {
        return Err(refused(
            format!("refusing to create tag {tag}: it already exists at {existing}"),
            &[
                ("tag", string(tag)),
                ("local_commit", string(existing)),
                ("reason", string("exists")),
            ],
        ));
    }
    let identity = tagger.map(|(name, email)| {
        let (name, email) = (format!("user.name={name}"), format!("user.email={email}"));
        ["-c".to_owned(), name, "-c".to_owned(), email]
    });
    let mut args = as_strs(identity.as_ref().map_or(&[], <[String; 4]>::as_slice));
    let end = if message.ends_with('\n') { "" } else { "\n" };
    let stored = format!("{message}{end}");
    args.extend([
        "tag",
        "-a",
        "--no-sign",
        "--cleanup=verbatim",
        "-m",
        &stored,
        "--",
        tag,
        commit,
    ]);
    git(repo_root, &args, runner, Mode::Change).map(drop)
}

/// The commit `remote`'s tag `tag` points at (peeled), or `None`.
pub fn remote_tag_commit(
    repo_root: &Path,
    remote: &str,
    tag: &str,
    runner: Option<&Runner>,
) -> Res<Option<String>> {
    let found = ls_remote(repo_root, remote, &[format!("refs/tags/{tag}")], runner)?;
    Ok(found.into_iter().next().map(|(_, commit)| commit))
}

/// Push the local tag `tag` to `remote` as a new ref (no `+`) and return its commit. Refuses when
/// the remote already has the tag, at any commit: `reason` is `exists`, with `remote_commit`. A
/// rejected push is re-read and reported, never retried.
pub fn push_tag(repo_root: &Path, remote: &str, tag: &str, runner: Option<&Runner>) -> Res<String> {
    let Some(local) = tag_commit(repo_root, tag, runner)? else {
        return Err(refused(
            format!("refusing to push tag {tag}: no such local tag"),
            &[("tag", string(tag))],
        ));
    };
    if let Some(existing) = remote_tag_commit(repo_root, remote, tag, runner)? {
        return Err(refused(
            format!("refusing to push tag {tag}: {remote} already has it at {existing}"),
            &[
                ("tag", string(tag)),
                ("remote", string(remote)),
                ("remote_commit", string(existing)),
                ("local_commit", string(local)),
                ("reason", string("exists")),
            ],
        ));
    }
    let refspec = format!("refs/tags/{tag}:refs/tags/{tag}");
    let args = ["push", "--porcelain", "--", remote, &refspec];
    let (argv, result) = run(repo_root, &args, runner, Mode::Change)?;
    if result.status != 0 {
        let after = remote_tag_commit(repo_root, remote, tag, runner)?;
        let (place, reason) = match &after {
            Some(commit) => (format!("at {commit}"), "exists"),
            None => ("absent".to_owned(), "rejected"),
        };
        return Err(failure(
            format!("pushing tag {tag} to {remote} was rejected; the remote now has it {place}"),
            &argv,
            Some(&result),
            &[
                ("tag", string(tag)),
                ("remote", string(remote)),
                ("remote_commit", optional(after.as_deref())),
                ("local_commit", string(local)),
                ("reason", string(reason)),
            ],
        ));
    }
    Ok(local)
}

// ---------------------------------------------------------------------------
// The integration primitive.
// ---------------------------------------------------------------------------

/// Merge `<remote>/<trunk>` into the current branch with a history-preserving merge commit
/// (`--no-ff`, first parent the branch) and return it. Requires a clean tracked tree. On conflict,
/// aborts the merge, leaving the tree as it was, and refuses naming the conflicting paths.
///
/// Wired into no lifecycle path, as in Python.
pub fn merge_trunk(
    repo_root: &Path,
    remote: &str,
    trunk: &str,
    runner: Option<&Runner>,
) -> Res<Option<String>> {
    require_clean(repo_root, &format!("merge {remote}/{trunk}"), runner)?;
    let target = format!("refs/remotes/{remote}/{trunk}");
    let args = ["merge", "--no-ff", "--no-edit", &target];
    let (argv, result) = run(repo_root, &args, runner, Mode::Change)?;
    if result.status == 0 {
        return Ok(head_state(repo_root, runner, false)?.commit);
    }
    let args = ["diff", "--name-only", "--diff-filter=U", "-z"];
    let paths = nul_fields(&git(repo_root, &args, runner, Mode::Read)?);
    let args = ["rev-parse", "-q", "--verify", "MERGE_HEAD"];
    let in_merge = probe(repo_root, &args, runner, Mode::Read)?.is_some();
    if in_merge {
        git(repo_root, &["merge", "--abort"], runner, Mode::Change)?;
    }
    let mut message = format!("merging {remote}/{trunk} failed");
    if !paths.is_empty() {
        let paths = paths.join(", ");
        message.push_str(&format!(
            " with conflicts in {paths}; the merge was aborted"
        ));
    }
    let extra = [
        ("conflicts", strings(&paths)),
        ("aborted", Value::Bool(in_merge)),
    ];
    Err(failure(message, &argv, Some(&result), &extra))
}
