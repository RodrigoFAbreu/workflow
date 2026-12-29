//! Port of `controller/version.py`: which version a Controller tree has. Holds no version itself.
//!
//! `pyproject.toml` has either a static `[project].version`, which then is the version, or
//! `dynamic = ["version"]`, and then the highest `vMAJOR.MINOR.PATCH` tag reachable from the commit
//! is. An installed package is asked for its distribution metadata instead ([`package_version`]).
//!
//! Every error is the exception that Python raises, nearly always a `ValueError`.
//!
//! [`package_version`] reads the metadata directories itself, as CPython 3.14's
//! `importlib.metadata`, `email` and `csv` do for this one question. Its limits:
//! - `code_root` as a zip archive holds no distribution here; Python looks inside;
//! - the message body is not read, so a body that makes Python's `email` package fail (hundreds of
//!   nested `message/rfc822` parts) does not fail here;
//! - Python keeps a directory listing while the directory's mtime is unchanged; this reads it anew;
//! - only the standard finder is asked, not one that a program added to `sys.meta_path`.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::git::{
    subprocess_run, Captured, GitCommand, GitEnv, GitError, GitOutput, GitRunner, RunFailure,
    SubprocessCall,
};
use workflow_core::pyfmt::conv::py_int_from_str;
use workflow_core::pyfmt::os::{
    path_text, py_exists, py_join, py_name, py_normalize, py_realpath, read_text as py_read_text,
    scandir_names, ReadTextFail,
};
use workflow_core::pyfmt::{
    int_of_digits, is_decimal, is_space, py_lower, py_path_str, py_strip, splitlines,
};

use crate::gitrepo::subprocess::HostGit;
use crate::pytoml::{self, TomlError};
use crate::value::Value;

type Result<T, E = WorkflowError> = std::result::Result<T, E>;

/// The distribution this module identifies.
pub const DISTRIBUTION_NAME: &str = "workflow-controller";
/// The `RECORD` entry that proves that a distribution owns the package.
const OWNED_FILE: &str = "controller/__init__.py";
/// The version of a tag-derived checkout that reaches no release tag.
pub const NO_TAG_VERSION: &str = "0.0.0";

pub(crate) fn value_error(message: impl Into<String>) -> WorkflowError {
    WorkflowError::builtin("ValueError", message)
}

/// `SEMVER_RE.fullmatch(text)`. As in Python, `\d` takes any Unicode decimal digit, so only the
/// first digit of a number must be ASCII.
pub fn is_semver(text: &str) -> bool {
    let is_number = |part: &str| {
        let mut chars = part.chars();
        match chars.next() {
            Some('0') => chars.next().is_none(),
            Some('1'..='9') => chars.all(is_decimal),
            _ => false,
        }
    };
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3 && parts.into_iter().all(is_number)
}

fn require_semver(value: &Value, place: &str) -> Result<String> {
    match value {
        Value::Str(text) if is_semver(text) => Ok(text.clone()),
        _ => Err(value_error(format!(
            "{place} is {}, not MAJOR.MINOR.PATCH",
            value.py_repr()?
        ))),
    }
}

/// The `[project]` table, `None` when it is absent or not a table.
fn pyproject_project(text: &str, place: &str) -> Result<Option<Value>> {
    let data = pytoml::loads(text).map_err(|e| match e {
        TomlError::Decode(m) => value_error(format!("{place} is not valid TOML: {m}")),
        other => other.into(),
    })?;
    Ok(data
        .get("project")
        .filter(|project| matches!(project, Value::Dict(_)))
        .cloned())
}

/// The static `[project].version` in the text of a `pyproject.toml`, or `None` when it is dynamic
/// or absent. `place` names the text in errors, `pyproject.toml` by default in Python.
pub fn parse_static_version(text: &str, place: &str) -> Result<Option<String>> {
    let project = pyproject_project(text, place)?;
    project
        .as_ref()
        .and_then(|project| project.get("version"))
        .map(|version| require_semver(version, &format!("{place} [project].version")))
        .transpose()
}

/// Whether the text of a `pyproject.toml` lists `version` in `[project].dynamic`.
pub fn declares_dynamic_version(text: &str, place: &str) -> Result<bool> {
    let project = pyproject_project(text, place)?;
    let dynamic = project.as_ref().and_then(|project| project.get("dynamic"));
    Ok(match dynamic {
        Some(Value::List(names)) => names.contains(&Value::Str("version".to_owned())),
        _ => false,
    })
}

/// The exception of a failed `Path.read_text()`.
pub(crate) fn read_text_exception(path: &Path, fail: ReadTextFail) -> WorkflowError {
    match fail {
        ReadTextFail::Os(e) => e.exception(path),
        ReadTextFail::Decode(e) => WorkflowError::builtin("UnicodeDecodeError", e.to_string()),
    }
}

/// The static version that `<root>/pyproject.toml` declares, or `None` when it is dynamic or absent.
pub fn static_pyproject_version(root: &Path) -> Result<Option<String>> {
    let path = py_join(root, Path::new("pyproject.toml"));
    let place = path_text(&path);
    let text = py_read_text(&path).map_err(|fail| {
        let e = read_text_exception(&path, fail);
        if e.is_a("OSError") {
            value_error(format!("cannot read {place}: {}", e.message()))
        } else {
            e
        }
    })?;
    parse_static_version(&text, &place)
}

/// A finished `git` call in text mode.
pub(crate) struct GitText {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, check=False)`.
pub(crate) fn run_git(
    runner: &dyn GitRunner,
    root: &Path,
    args: &[&str],
) -> Result<GitText, GitError> {
    run_git_with(runner, root, args, None)
}

/// [`run_git`], with `input=input` when there is one.
pub(crate) fn run_git_with(
    runner: &dyn GitRunner,
    root: &Path,
    args: &[&str],
    input: Option<&str>,
) -> Result<GitText, GitError> {
    let input = input.map(|text| text.as_bytes().to_vec());
    let done = subprocess_run(runner, &call_of(root, args, input, true))?;
    let text = |captured| match captured {
        Captured::Text(text) => text,
        Captured::Bytes(_) => unreachable!("text mode"),
    };
    Ok(GitText {
        returncode: done.returncode,
        stdout: text(done.stdout),
        stderr: text(done.stderr),
    })
}

/// [`run_git_with`] without the text mode, which would end a line at a carriage return too: the exit
/// status and the standard output.
pub(crate) fn run_git_bytes(
    runner: &dyn GitRunner,
    root: &Path,
    args: &[&str],
    input: Option<Vec<u8>>,
) -> Result<(i64, Vec<u8>), GitError> {
    let done = subprocess_run(runner, &call_of(root, args, input, false))?;
    match done.stdout {
        Captured::Bytes(stdout) => Ok((done.returncode.into(), stdout)),
        Captured::Text(_) => unreachable!("not text mode"),
    }
}

fn call_of(root: &Path, args: &[&str], input: Option<Vec<u8>>, text: bool) -> SubprocessCall {
    let root = path_text(root);
    let argv = ["git", "-C", &root].into_iter().chain(args.iter().copied());
    SubprocessCall {
        argv: argv.map(ToOwned::to_owned).collect(),
        cwd: None,
        env: GitEnv::Inherit,
        input,
        text,
        check: false,
        timeout: None,
    }
}

/// Git without the caller's `GIT_*` variables: `GIT_DIR` would point it at another repository.
/// A name that is not UTF-8 stays; Git has no such variable.
struct WithoutGitVariables(HostGit);

impl GitRunner for WithoutGitVariables {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        let mut cmd = cmd.clone();
        cmd.env_remove.extend(
            std::env::vars_os()
                .filter(|(name, _)| name.as_bytes().starts_with(b"GIT_"))
                .filter_map(|(name, _)| name.into_string().ok()),
        );
        self.0.run(&cmd)
    }
}

fn git(root: &Path, args: &[&str]) -> Result<GitText> {
    run_git(&WithoutGitVariables(HostGit::default()), root, args).map_err(|e| match e {
        GitError::Spawn(e) => value_error(format!("cannot run git in {}: {e}", path_text(root))),
        e => crate::runtime::git_exception(&e),
    })
}

/// Whether `root` is the top level of a Git work tree.
fn is_work_tree_top(root: &Path) -> Result<bool> {
    let done = git(root, &["rev-parse", "--show-toplevel"])?;
    Ok(done.returncode == 0
        && py_realpath(Path::new(py_strip(&done.stdout)))? == py_realpath(root)?)
}

/// `(int(major), int(minor), int(patch))`, as canonical decimal texts.
fn version_key(version: &str) -> Result<Vec<String>> {
    let numbers = version.split('.');
    numbers
        .map(|number| int_of_digits(number).map_err(value_error))
        .collect()
}

fn compare_keys(a: &[String], b: &[String]) -> Ordering {
    let sizes = |key: &[String]| -> Vec<(usize, String)> {
        key.iter().map(|n| (n.len(), n.clone())).collect()
    };
    sizes(a).cmp(&sizes(b))
}

/// The highest `v<MAJOR.MINOR.PATCH>` tag reachable from `rev` (`HEAD` by default in Python) in the
/// Git work tree at `root`, without its `v`, or `0.0.0` when there is none. An unborn `HEAD`
/// reaches no tag; any other `rev` that names no commit is an error.
pub fn tag_version(root: &Path, rev: &str) -> Result<String> {
    let shown = path_text(root);
    if !is_work_tree_top(root)? {
        return Err(value_error(format!(
            "{shown} is not the top level of a Git work tree"
        )));
    }
    let commit = format!("{rev}^{{commit}}");
    let probe = git(root, &["rev-parse", "--verify", "--quiet", &commit])?;
    if probe.returncode != 0 {
        if rev == "HEAD" && probe.returncode == 1 && py_strip(&probe.stdout).is_empty() {
            return Ok(NO_TAG_VERSION.to_owned());
        }
        return Err(value_error(format!(
            "{rev} does not name a commit in {shown}: {}",
            py_strip(&probe.stderr)
        )));
    }
    let merged = format!("--merged={}", py_strip(&probe.stdout));
    let format = "--format=%(refname:strip=2)";
    let listed = git(root, &["for-each-ref", &merged, format, "refs/tags/"])?;
    if listed.returncode != 0 {
        return Err(value_error(format!(
            "cannot list the tags reachable from {rev} in {shown}: {}",
            py_strip(&listed.stderr)
        )));
    }
    let mut highest: Option<(Vec<String>, &str)> = None;
    // A tag name can hold every other separator.
    for name in listed.stdout.split('\n') {
        let Some(version) = name.strip_prefix('v').filter(|v| is_semver(v)) else {
            continue;
        };
        let key = version_key(version)?;
        // `max` keeps the first of equal keys.
        if highest
            .as_ref()
            .is_none_or(|(best, _)| compare_keys(&key, best) == Ordering::Greater)
        {
            highest = Some((key, version));
        }
    }
    Ok(highest
        .map_or(NO_TAG_VERSION, |(_, version)| version)
        .to_owned())
}

/// A source checkout's version: the static one, else the tag-derived one at `HEAD`.
pub fn source_version(code_root: &Path) -> Result<String> {
    match static_pyproject_version(code_root)? {
        Some(version) => Ok(version),
        None => tag_version(code_root, "HEAD"),
    }
}

/// The version of a build of `root` that is not a release: [`source_version`], or `0.0.0` when
/// `root` is not the top of a Git work tree or Git cannot run.
pub fn local_build_version(root: &Path) -> Result<String> {
    if let Some(version) = static_pyproject_version(root)? {
        return Ok(version);
    }
    match is_work_tree_top(root) {
        Ok(true) => tag_version(root, "HEAD"),
        Ok(false) => Ok(NO_TAG_VERSION.to_owned()),
        Err(e) if e.is_a("ValueError") => Ok(NO_TAG_VERSION.to_owned()),
        Err(e) => Err(e),
    }
}

/// `re.sub(r"[-_.]+", "-", name).lower()`.
fn normalise(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if !matches!(c, '-' | '_' | '.') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    py_lower(&out)
}

/// The `Version` of the one `workflow-controller` distribution installed in `code_root` itself
/// whose `RECORD` lists `controller/__init__.py`. The module's text has the limits.
pub fn package_version(code_root: &Path) -> Result<String> {
    let code_root = py_normalize(code_root);
    let mut owners = Vec::new();
    for dist in distributions(&code_root) {
        let name = dist.metadata("Name")?;
        if name.is_some_and(|name| normalise(&name) == DISTRIBUTION_NAME) && dist.owns_package()? {
            owners.push(dist);
        }
    }
    let shown = path_text(&code_root);
    let [owner] = owners.as_slice() else {
        return Err(value_error(format!(
            "{shown} holds {} {DISTRIBUTION_NAME} distributions whose RECORD lists {OWNED_FILE}, \
             not exactly one",
            owners.len()
        )));
    };
    require_semver(
        &owner.metadata("Version")?.map_or(Value::None, Value::Str),
        &format!("the {DISTRIBUTION_NAME} distribution metadata Version in {shown}"),
    )
}

// ---------------------------------------------------------------------------
// importlib.metadata
// ---------------------------------------------------------------------------

/// `PathDistribution`.
struct Distribution {
    /// The `*.dist-info` or `*.egg-info` directory; an old `*.egg-info` is one file.
    path: PathBuf,
    code_root: PathBuf,
}

/// `importlib.metadata.distributions(path=[code_root])`, in its order: by listing, but those with
/// one normalised name together, and an egg's own `EGG-INFO` last.
fn distributions(code_root: &Path) -> Vec<Distribution> {
    let base = py_lower(&py_name(code_root));
    let mut infos: Vec<(String, Vec<OsString>)> = Vec::new();
    let mut eggs = Vec::new();
    for child in scandir_names(code_root).unwrap_or_default() {
        let low = py_lower(&child.to_string_lossy());
        if low.ends_with(".dist-info") || low.ends_with(".egg-info") {
            let stem = &low[..low.len() - ".dist-info".len()];
            let name = normalise(stem.split('-').next().unwrap_or_default());
            match infos.iter_mut().find(|(known, _)| *known == name) {
                Some((_, children)) => children.push(child),
                None => infos.push((name, vec![child])),
            }
        } else if base.ends_with(".egg") && low == "egg-info" {
            eggs.push(child);
        }
    }
    let children = infos.into_iter().flat_map(|(_, children)| children);
    children
        .chain(eggs)
        .map(|child| Distribution {
            path: py_join(code_root, Path::new(&child)),
            code_root: code_root.to_owned(),
        })
        .collect()
}

impl Distribution {
    /// `read_text(filename)`: `None` for a file that is missing or may not be read.
    fn read_text(&self, filename: &str) -> Result<Option<String>> {
        let path = py_join(&self.path, Path::new(filename));
        let e = match py_read_text(&path) {
            Ok(text) => return Ok(Some(text)),
            Err(fail) => read_text_exception(&path, fail),
        };
        let absent = [
            "FileNotFoundError",
            "IsADirectoryError",
            "NotADirectoryError",
            "PermissionError",
        ];
        if absent.contains(&e.class()) {
            Ok(None)
        } else {
            Err(e)
        }
    }

    /// `metadata.get(field)`.
    fn metadata(&self, field: &str) -> Result<Option<String>> {
        for filename in ["METADATA", "PKG-INFO", ""] {
            if let Some(text) = self.read_text(filename)?.filter(|text| !text.is_empty()) {
                return Ok(header(&text, field));
            }
        }
        Ok(None)
    }

    /// Whether `files` has the package's `__init__.py`. Every row is read, since a bad one raises.
    fn owns_package(&self) -> Result<bool> {
        let mut owns = false;
        let mut row = |row: Vec<String>| -> Result<()> {
            owns |= self.lists_package(&row)?;
            Ok(())
        };
        let quoted = |name: &str| format!("\"{name}\"");
        if let Some(text) = self.read_text("RECORD")?.filter(|t| !t.is_empty()) {
            let lines = splitlines(&text, false);
            read_csv(lines.into_iter().map(|line| Ok(line.to_owned())), &mut row)?;
        } else if let Some(text) = self
            .read_text("installed-files.txt")?
            .filter(|t| !t.is_empty())
        {
            let lines = splitlines(&text, false);
            let relative = |name: &str| -> Result<String> {
                let file = py_realpath(&py_join(&self.path, Path::new(name)))?;
                Ok(quoted(&walk_up(&file, &py_realpath(&self.code_root)?)))
            };
            read_csv(lines.into_iter().map(relative), &mut row)?;
        } else if let Some(text) = self.read_text("SOURCES.txt")? {
            let lines = splitlines(&text, false);
            read_csv(lines.into_iter().map(|line| Ok(quoted(line))), &mut row)?;
        }
        Ok(owns)
    }

    /// `make_file(*row)`, then whether it is the package's `__init__.py` and exists.
    fn lists_package(&self, row: &[String]) -> Result<bool> {
        let call = "Distribution.files.<locals>.make_file()";
        let type_error = |m: String| Err(WorkflowError::builtin("TypeError", m));
        match row {
            [] => type_error(format!(
                "{call} missing 1 required positional argument: 'name'"
            )),
            [_, _, _, _, ..] => type_error(format!(
                "{call} takes from 1 to 3 positional arguments but {} were given",
                row.len()
            )),
            [name, rest @ ..] => {
                if let Some(size) = rest.get(1).filter(|size| !size.is_empty()) {
                    py_int_from_str(size)?;
                }
                Ok(py_path_str(name) == OWNED_FILE
                    && py_exists(&py_join(&self.code_root, Path::new(name))))
            }
        }
    }
}

/// `path.relative_to(base, walk_up=True).as_posix()` of two resolved paths.
fn walk_up(path: &Path, base: &Path) -> String {
    let (path, base) = (path_text(path), path_text(base));
    let parts = |text: &str| -> Vec<String> {
        text.split('/')
            .filter(|part| !part.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    };
    let (path, base) = (parts(&path), parts(&base));
    let common = path.iter().zip(&base).take_while(|(a, b)| a == b).count();
    let mut out = vec!["..".to_owned(); base.len() - common];
    out.extend_from_slice(&path[common..]);
    py_path_str(&out.join("/"))
}

/// `csv.reader(lines)`: `row` gets each record. A quoted field goes on in the next line.
fn read_csv(
    lines: impl Iterator<Item = Result<String>>,
    row: &mut dyn FnMut(Vec<String>) -> Result<()>,
) -> Result<()> {
    const FIELD_LIMIT: usize = 131_072;
    #[derive(PartialEq)]
    enum State {
        StartField,
        Field,
        Quoted,
        QuoteInQuoted,
    }
    let mut state = State::StartField;
    let (mut fields, mut field, mut size) = (Vec::new(), String::new(), 0);
    for line in lines {
        let line = line?;
        if line.is_empty() && state == State::StartField {
            row(Vec::new())?;
            continue;
        }
        for c in line.chars() {
            state = match (state, c) {
                (State::StartField, '"') => State::Quoted,
                (State::Quoted, '"') => State::QuoteInQuoted,
                (State::StartField | State::Field | State::QuoteInQuoted, ',') => {
                    fields.push(std::mem::take(&mut field));
                    size = 0;
                    State::StartField
                }
                (state, c) => {
                    if size >= FIELD_LIMIT {
                        return Err(WorkflowError::stdlib(
                            "Error",
                            format!("field larger than field limit ({FIELD_LIMIT})"),
                        ));
                    }
                    field.push(c);
                    size += 1;
                    match (state, c) {
                        (State::Quoted, _) | (State::QuoteInQuoted, '"') => State::Quoted,
                        _ => State::Field,
                    }
                }
            };
        }
        if state != State::Quoted {
            fields.push(std::mem::take(&mut field));
            size = 0;
            state = State::StartField;
            row(std::mem::take(&mut fields))?;
        }
    }
    if state == State::Quoted {
        fields.push(field);
        row(fields)?;
    }
    Ok(())
}

/// `email.message_from_string(text).get(field)`, then the re-indentation that `importlib.metadata`
/// does: the first header of that name, with its continuation lines.
fn header(text: &str, field: &str) -> Option<String> {
    let is_header = |line: &str| {
        line.starts_with("From ")
            || line.starts_with([' ', '\t'])
            || line
                .find(|c: char| !matches!(c, '!'..='9' | ';'..='~'))
                .is_some_and(|end| line[end..].starts_with(':'))
    };
    let mut value: Option<String> = None;
    // The text came through universal newlines, so only `\n` ends a line.
    for line in text
        .split_inclusive('\n')
        .take_while(|line| is_header(line))
    {
        if line.starts_with([' ', '\t']) {
            if let Some(value) = &mut value {
                value.push_str(line);
            }
            continue;
        }
        if value.is_some() {
            break;
        }
        if line.starts_with("From ") {
            continue; // the envelope line of a mailbox, or a misplaced one
        }
        let (name, rest) = line.split_once(':').unwrap_or_default();
        if name.eq_ignore_ascii_case(field) {
            value = Some(rest.to_owned());
        }
    }
    let value = value?;
    let value = value
        .trim_start_matches([' ', '\t', '\r', '\n'])
        .trim_end_matches(['\r', '\n']);
    Some(if value.contains('\n') {
        dedent(&format!("        {value}"))
    } else {
        value.to_owned()
    })
}

/// `textwrap.dedent(text)`.
fn dedent(text: &str) -> String {
    let is_blank = |line: &&str| line.chars().all(is_space);
    let lines = || text.split('\n');
    let filled = || lines().filter(|line| !is_blank(line));
    let first = filled().min().unwrap_or_default();
    let last = filled().max().unwrap_or_default();
    let margin = first
        .bytes()
        .zip(last.bytes())
        .take_while(|(a, b)| a == b && matches!(a, b' ' | b'\t'))
        .count();
    let cut: Vec<&str> = lines()
        .map(|line| if is_blank(&line) { "" } else { &line[margin..] })
        .collect();
    cut.join("\n")
}
