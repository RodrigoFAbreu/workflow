//! `workflow_forge.py`: the Workflow's one fixed GitHub query (`gh pr list`) and the single
//! parser of its output (workflow-2.8.0, D-GP-Trust, D-GP-Invalidation). Each function names
//! its Python original and line.
//!
//! Seams (see `docs/FORGE.md`):
//! - git runs through the [`GitRunner`] seam with `_git`'s exact call: `git <args>`, `cwd` a
//!   `Path`, the inherited environment, text mode, no `check`;
//! - `gh` runs through [`GhRunner`] (Python's `run(argv, timeout) -> stdout` parameter);
//!   [`DefaultRun`] is `_default_run`, the production runner;
//! - `resolve` is the optional hook that replaces [`resolve_gh`];
//! - `PATH` and `TMPDIR` are read through [`Environ`] and `tempfile.gettempdir()` through
//!   [`TempRoot`], so tests choose them.
//!
//! `parse_forge_raw` reads external data (gh's JSON, or the copy an orchestrator reports):
//! wrong-typed values follow Python's exact behaviour, its `TypeError`s included (D-011).

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::errors::WorkflowError;
use crate::git::{
    self, read_all, start_thread, CwdRepr, GitEnv, GitError, GitRunner, Job, PipeThread,
    SubprocessCall, Timeout,
};
use crate::git_environment;
use crate::programs::{repository_folders, trusted_path, HostPrograms};
use crate::pyfmt::datetime::{fromisoformat, Parsed, FIRST_INSTANT, LAST_INSTANT};
use crate::pyfmt::ops::{py_gt, py_sorted, PySet};
use crate::pyfmt::os::{oserror_class, path_text, py_realpath, strerror};
use crate::pyfmt::{
    decode_text_mode, py_repr_str, py_repr_value, py_str_value, py_strip, py_truthy, py_type_name,
    py_upper, splitlines,
};
use crate::pyjson::{loads, LoadsError};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// `FORGE_PR_LIST_LIMIT` (line 29).
pub const FORGE_PR_LIST_LIMIT: usize = 200;
/// `FORGE_REVIEW_PAGE_LIMIT` (line 32): `gh pr list` returns at most the first 100 reviews of
/// a pull request, so a record holding 100 or more may omit the newest.
pub const FORGE_REVIEW_PAGE_LIMIT: usize = 100;
/// `FORGE_QUERY_NAME` (line 33).
pub const FORGE_QUERY_NAME: &str = "pr-list-v1";
/// `FORGE_TIMEOUT_SECONDS` (line 34).
pub const FORGE_TIMEOUT_SECONDS: u64 = 30;
/// `_JSON_FIELDS` (line 35).
pub const JSON_FIELDS: &str =
    "number,url,state,headRefOid,reviewDecision,reviews,statusCheckRollup";
const FAILED_CONCLUSIONS: &[&str] = &[
    "FAILURE",
    "TIMED_OUT",
    "CANCELLED",
    "ACTION_REQUIRED",
    "STARTUP_FAILURE",
    "STALE",
];
const PENDING_STATUSES: &[&str] = &["QUEUED", "IN_PROGRESS", "WAITING", "PENDING", "REQUESTED"];
const DECISIONS: &[&str] = &["APPROVED", "CHANGES_REQUESTED", "REVIEW_REQUIRED"];
/// `_COUNTED_ASSOCIATIONS["User"]`: the review authors that count on a user-owned repository.
const USER_REPO_ASSOCIATIONS: &[&str] = &["OWNER", "COLLABORATOR", "MEMBER"];
/// `_OWNER_ONLY`: the review authors that count on any other or an unknown owner type.
const OWNER_ONLY: &[&str] = &["OWNER"];
/// `os.confstr("CS_PATH")` of glibc on Linux: what `shutil.which` searches when `PATH` is unset.
pub use crate::pyfmt::shutil::CS_PATH;

fn forge(class: &str, message: impl Into<String>) -> Error {
    Error::workflow(class, message)
}

fn unavailable(message: impl Into<String>) -> Error {
    forge("ForgeUnavailableError", message)
}

fn undecidable(message: impl Into<String>) -> Error {
    forge("ForgeUndecidableError", message)
}

fn unparseable(message: impl Into<String>) -> Error {
    forge("ForgeUnparseableError", message)
}

/// `isinstance(exc, ForgeError)`.
pub fn is_forge_error(e: &Error) -> bool {
    matches!(e, Error::Workflow(w) if w.is_a("ForgeError"))
}

// ------------------------------------------------------------------ the environment seams

/// `os.environ.get(name)`: the process environment, or a test's map.
pub trait Environ {
    fn get(&self, name: &str) -> Option<OsString>;
}

/// The real process environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemEnviron;

impl Environ for SystemEnviron {
    fn get(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }
}

/// A fixed environment for tests.
#[derive(Debug, Default, Clone)]
pub struct MapEnviron(pub Vec<(String, OsString)>);

impl Environ for MapEnviron {
    fn get(&self, name: &str) -> Option<OsString> {
        self.0
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }
}

/// The seams the forge functions read: git, `tempfile.gettempdir()` and `os.environ`.
pub struct Forge<'a> {
    pub git: &'a dyn GitRunner,
    pub temp: &'a dyn TempRoot,
    pub environ: &'a dyn Environ,
}

/// `{path, sha256}` of a resolved `gh` (`resolve_gh`'s dict).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhLocation {
    pub path: String,
    pub sha256: String,
}

/// The `resolve` parameter of `query_forge_pr_facts`.
pub type Resolve<'r> = &'r dyn Fn(&Path) -> R<GhLocation>;

/// The `run(argv, timeout) -> stdout` parameter of `query_forge_pr_facts`. `argv` holds JSON
/// values because `gh_argv` puts the caller's `queried_commit` in unchecked.
pub trait GhRunner {
    fn run(&self, argv: &[Value], timeout: Timeout) -> R<String>;

    /// [`GhRunner::run`] for a query about the repository at `repo_root`.
    fn run_for(&self, repo_root: &Path, argv: &[Value], timeout: Timeout) -> R<String> {
        let _ = repo_root;
        self.run(argv, timeout)
    }
}

// ------------------------------------------------------------------ the regular expressions

/// `$` of a Python pattern without MULTILINE: the end, or just before a final `\n`.
fn without_final_newline(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}

fn repo_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// `_REPOSITORY_RE.match(text)` (line 36): `^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$`.
pub fn repository_matches(text: &str) -> bool {
    let body = without_final_newline(text);
    match body.split_once('/') {
        Some((owner, name)) => {
            !owner.is_empty()
                && !name.is_empty()
                && owner.chars().all(repo_char)
                && name.chars().all(repo_char)
        }
        None => false,
    }
}

/// `_COMMIT_RE.match(text)` (line 37): `^[0-9a-f]{40}$`.
pub fn commit_matches(text: &str) -> bool {
    let body = without_final_newline(text);
    body.len() == 40 && body.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `_REMOTE_RE.match(url).group("repo")` (line 38):
/// `^(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)(?P<repo>[^/]+/[^/]+?)(?:\.git)?/?$`.
/// The three prefixes differ in their first character, so at most one applies; the owner is
/// everything up to the first `/`, and the lazy name is the shortest one after which only
/// `(\.git)?/?` and the end (or a final `\n`) are left.
pub fn remote_repo(url: &str) -> Option<String> {
    let rest = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|p| url.strip_prefix(p))?;
    let (owner, after) = rest.split_once('/')?;
    if owner.is_empty() {
        return None;
    }
    // `(?:\.git)?/?$`: an optional `.git`, an optional `/`, then the end or a final `\n`.
    let tail_ok = |r: &str| {
        [r.strip_prefix(".git"), Some(r)]
            .into_iter()
            .flatten()
            .any(|g| {
                [g.strip_prefix('/'), Some(g)]
                    .into_iter()
                    .flatten()
                    .any(|t| t.is_empty() || t == "\n")
            })
    };
    let mut ends = after.char_indices().map(|(i, c)| i + c.len_utf8());
    loop {
        let end = ends.next()?;
        let name = &after[..end];
        if name.ends_with('/') {
            return None;
        }
        if tail_ok(&after[end..]) {
            return Some(format!("{owner}/{name}"));
        }
    }
}

// ------------------------------------------------------------------ git

/// `gh_argv(repository, queried_commit, gh_path="gh")` (line 84): the one fixed query.
pub fn gh_argv(repository: &Value, queried_commit: &Value, gh_path: &Value) -> Vec<Value> {
    let s = |t: &str| Value::String(t.to_owned());
    vec![
        gh_path.clone(),
        s("pr"),
        s("list"),
        s("--repo"),
        repository.clone(),
        s("--state"),
        s("all"),
        s("--search"),
        queried_commit.clone(),
        s("--limit"),
        s(&FORGE_PR_LIST_LIMIT.to_string()),
        s("--json"),
        s(JSON_FIELDS),
    ]
}

/// `owner_argv(repository, gh_path="gh")` (line 90): the fixed query for the repository
/// owner's type.
pub fn owner_argv(repository: &Value, gh_path: &Value) -> Vec<Value> {
    let s = |t: &str| Value::String(t.to_owned());
    vec![
        gh_path.clone(),
        s("repo"),
        s("view"),
        repository.clone(),
        s("--json"),
        s("isInOrganization"),
    ]
}

/// `parse_owner_raw(raw)` (line 95): `User` or `Organization` from a JSON object with exactly
/// the one key `isInOrganization` holding a bool; anything else (a non-`str`, text that is not
/// JSON, any other document) is `None`.
pub fn parse_owner_raw(raw: &Value) -> Option<&'static str> {
    let Value::String(text) = raw else {
        return None;
    };
    let Ok(Value::Object(document)) = loads(text) else {
        return None;
    };
    if document.len() != 1 {
        return None;
    }
    match document.get("isInOrganization") {
        Some(Value::Bool(true)) => Some("Organization"),
        Some(Value::Bool(false)) => Some("User"),
        _ => None,
    }
}

/// `_git(repo_root, *args)` (line 113): `subprocess.run(["git", *args], cwd=repo_root,
/// capture_output=True, text=True)`. An `OSError` is `ForgeUnavailableError("git could not
/// run: ...")`, a nonzero status `ForgeUnavailableError("git <args> failed: <stderr>")`; a
/// `UnicodeDecodeError` or a `ValueError` (a NUL) propagates as it is.
pub fn git_text(f: &Forge, repo_root: &Path, args: &[&str]) -> R<String> {
    let mut argv = vec!["git".to_owned()];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    let call = SubprocessCall {
        argv,
        cwd: Some((repo_root.to_path_buf(), CwdRepr::Path)),
        env: GitEnv::Inherit,
        input: None,
        text: true,
        check: false,
        timeout: None,
    };
    let done = match git::subprocess_run(f.git, &call) {
        Ok(d) => d,
        Err(GitError::Spawn(e)) => return Err(unavailable(format!("git could not run: {e}"))),
        Err(e) => return Err(Error::Git(e)),
    };
    let text = |c: git::Captured| match c {
        git::Captured::Text(s) => s,
        git::Captured::Bytes(_) => unreachable!("text mode"),
    };
    if done.returncode != 0 {
        return Err(unavailable(format!(
            "git {} failed: {}",
            args.join(" "),
            py_strip(&text(done.stderr))
        )));
    }
    Ok(text(done.stdout))
}

/// `origin_repository(repo_root)` (line 123): `<owner>/<name>` of `origin`, a `github.com`
/// repository.
pub fn origin_repository(f: &Forge, repo_root: &Path) -> R<String> {
    let out = git_text(f, repo_root, &["remote", "get-url", "origin"])?;
    let url = py_strip(&out);
    match remote_repo(url) {
        Some(repo) if repository_matches(&repo) => Ok(repo),
        _ => Err(unavailable(format!(
            "origin {} is not a github.com repository",
            py_repr_str(url)
        ))),
    }
}

// ------------------------------------------------------------------ resolve_gh

/// `_under(path, parent)` (line 132): `path.relative_to(parent)` succeeds, i.e. `parent == path`
/// or `parent in path.parents`, compared lexically by component. Both are real paths here.
pub fn under(path: &Path, parent: &Path) -> bool {
    let (a, ap) = pure_parts(path);
    let (b, bp) = pure_parts(parent);
    a == b && ap.len() >= bp.len() && ap[..bp.len()] == bp[..]
}

/// `PurePosixPath(p)`: its anchor (`""`, `/` or `//`) and its parts (`.` and empty ones
/// dropped).
fn pure_parts(path: &Path) -> (&'static str, Vec<&[u8]>) {
    let raw = path.as_os_str().as_bytes();
    let slashes = raw.iter().take_while(|b| **b == b'/').count();
    let anchor = match slashes {
        0 => "",
        2 => "//",
        _ => "/",
    };
    let parts = raw
        .split(|b| *b == b'/')
        .filter(|p| !p.is_empty() && *p != b".")
        .collect();
    (anchor, parts)
}

/// `_world_writable(path)` (line 140): the `o+w` bit of `path.stat()` (symlinks followed); an
/// `OSError` counts as world-writable.
pub fn world_writable(path: &Path) -> R<bool> {
    use std::os::unix::fs::PermissionsExt;
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(Error::builtin(
            "ValueError",
            "stat: embedded null character in path",
        ));
    }
    Ok(
        match std::fs::metadata(crate::pyfmt::os::py_normalize(path)) {
            Ok(m) => m.permissions().mode() & 0o002 != 0,
            Err(_) => true,
        },
    )
}

fn realpath_of(text: &std::ffi::OsStr) -> R<PathBuf> {
    Ok(py_realpath(Path::new(text))?)
}

/// `_temp_roots()` (line 147): the real paths of `tempfile.gettempdir()`, `$TMPDIR` (or
/// `/tmp`), `/tmp`, `/var/tmp` and `/dev/shm`. Python builds a set (iteration order does not
/// matter: the caller only asks whether any root holds the path); this keeps the first
/// occurrence of each in the order above.
pub fn temp_roots(f: &Forge) -> R<Vec<PathBuf>> {
    let gettempdir = f.temp.root();
    let gettempdir = gettempdir.map_err(|e| crate::pyfmt::os::oserror(&e, None, None))?;
    let tmpdir = f
        .environ
        .get("TMPDIR")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| OsString::from("/tmp"));
    let mut texts: Vec<OsString> = Vec::new();
    for root in [
        gettempdir.into_os_string(),
        tmpdir,
        OsString::from("/tmp"),
        OsString::from("/var/tmp"),
        OsString::from("/dev/shm"),
    ] {
        if !texts.contains(&root) {
            texts.push(root);
        }
    }
    texts.iter().map(|t| realpath_of(t)).collect()
}

/// `_worktree_roots(repo_root)`: the real path of `repo_root`, then the checkouts that
/// [`repository_folders`] reads there, then every `worktree <path>` line of
/// `git worktree list --porcelain` (split with `str.splitlines()`); a `ForgeError` from git
/// leaves out only the last part.
pub fn worktree_roots(f: &Forge, repo_root: &Path) -> R<Vec<PathBuf>> {
    let mut roots = vec![realpath_of(repo_root.as_os_str())?];
    for folder in repository_folders(&roots[0]) {
        if !roots.contains(&folder) {
            roots.push(folder);
        }
    }
    let listing = match git_text(f, repo_root, &["worktree", "list", "--porcelain"]) {
        Ok(l) => l,
        Err(e) if is_forge_error(&e) => return Ok(roots),
        Err(e) => return Err(e),
    };
    for line in splitlines(&listing, false) {
        if let Some(path) = line.strip_prefix("worktree ") {
            roots.push(realpath_of(std::ffi::OsStr::new(path))?);
        }
    }
    Ok(roots)
}

/// `shutil.which(cmd)` with `PATH` read through the [`Environ`] seam
/// ([`crate::pyfmt::shutil::which`]).
pub fn which(environ: &dyn Environ, cmd: &str) -> R<Option<OsString>> {
    Ok(crate::pyfmt::shutil::which(environ.get("PATH"), cmd)?)
}

/// `shutil.which("gh")` in the absolute folders of `PATH`. One inside the repository is found too:
/// [`resolve_gh`] refuses it with its path.
pub fn which_gh(environ: &dyn Environ) -> R<Option<OsString>> {
    let path = trusted_path(environ.get("PATH").as_deref(), &[]);
    Ok(crate::pyfmt::shutil::which(path, "gh")?)
}

/// `resolve_gh(repo_root)` (line 164): `{path, sha256}` of the first `gh` in an absolute folder of
/// `PATH`, symlinks resolved. Not found is `forge_unavailable`; a resolved executable inside the repository or
/// a worktree, then inside a temporary directory, then a world-writable executable or
/// directory, is `forge_undecidable`. A repository around `repo_root` counts too. The
/// executable is never run here.
pub fn resolve_gh(f: &Forge, repo_root: &Path) -> R<GhLocation> {
    let Some(found) = which_gh(f.environ)? else {
        return Err(unavailable("gh is not installed (not found on PATH)"));
    };
    let resolved = realpath_of(&found)?;
    let directory = resolved.parent().unwrap_or(Path::new("/")).to_path_buf();
    // Both lists are built before either is checked, as the tuple display does.
    let worktrees = worktree_roots(f, repo_root)?;
    let temps = temp_roots(f)?;
    for (label, roots) in [
        ("the repository or a worktree", &worktrees),
        ("the temporary directory", &temps),
    ] {
        if roots.iter().any(|root| under(&resolved, root)) {
            return Err(undecidable(format!(
                "the resolved gh {} is inside {label}",
                py_repr_str(&path_text(&resolved))
            )));
        }
    }
    if world_writable(&directory)? || world_writable(&resolved)? {
        return Err(undecidable(format!(
            "the resolved gh {} is world-writable or in a world-writable directory",
            py_repr_str(&path_text(&resolved))
        )));
    }
    // `Path.read_bytes()`: the `OSError` names the path as a `str`.
    let bytes = std::fs::read(&resolved)
        .map_err(|e| Error::Workflow(crate::pyfmt::os::oserror(&e, Some(&resolved), None)))?;
    Ok(GhLocation {
        path: path_text(&resolved),
        sha256: crate::pyfmt::digest::sha256_hex(&bytes),
    })
}

// ------------------------------------------------------------------ _default_run

/// `_default_run(argv, timeout)` (line 187): `subprocess.run(argv, capture_output=True,
/// text=True, timeout=timeout, shell=False)`. A timeout is `gh timed out after {timeout}s`, an
/// `OSError` `gh could not run: <exc>`, a nonzero status `gh exited N: <stderr stripped, first
/// 300 characters>`; a `TypeError`/`ValueError` from the argument conversion and a
/// `UnicodeDecodeError` from the text decoding propagate as they are.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultRun;

/// What the process run produced before `_default_run` judges it.
enum Ran {
    Done {
        status: i32,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut,
}

/// The argv as `subprocess` converts it: every element must be a `str` (`os.fsencode`); a
/// non-`str` is `TypeError`, a NUL is `ValueError`.
fn argv_bytes(argv: &[Value]) -> R<Vec<Vec<u8>>> {
    argv.iter()
        .map(|v| match v {
            Value::String(s) => Ok(s.as_bytes().to_vec()),
            other => Err(Error::builtin(
                "TypeError",
                format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    py_type_name(other)
                ),
            )),
        })
        .collect()
}

fn os_error_text(errno: i32, filename: &[u8]) -> (&'static str, String) {
    (
        oserror_class(errno),
        format!(
            "[Errno {errno}] {}: {}",
            strerror(errno),
            py_repr_str(&String::from_utf8_lossy(filename))
        ),
    )
}

/// What the child does not get from this process as it is.
#[derive(Default)]
struct Changes {
    path: Option<OsString>,
    dropped: Vec<OsString>,
}

/// One spawn of `program` with argv[0] `arg0`; the error is the exec errno.
fn spawn(
    program: &[u8],
    arg0: &[u8],
    args: &[Vec<u8>],
    changes: &Changes,
) -> std::io::Result<std::process::Child> {
    let mut c = Command::new(std::ffi::OsStr::from_bytes(program));
    c.arg0(std::ffi::OsStr::from_bytes(arg0));
    c.args(args.iter().map(|a| std::ffi::OsStr::from_bytes(a)));
    for name in &changes.dropped {
        c.env_remove(name);
    }
    c.envs(changes.path.as_ref().map(|path| ("PATH", path)));
    c.stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c.spawn()
}

impl DefaultRun {
    /// `Popen._execute_child` then `communicate(timeout)`: (class, text) of an `OSError`, or
    /// what ran.
    fn execute(
        &self,
        environ: &dyn Environ,
        argv: &[Value],
        timeout: Timeout,
        changes: &Changes,
    ) -> R<Result<Ran, (&'static str, String)>> {
        self.execute_with(environ, argv, timeout, changes, &start_thread)
    }

    /// [`DefaultRun::execute`] with the threads for the pipes made by `start`.
    fn execute_with(
        &self,
        environ: &dyn Environ,
        argv: &[Value],
        timeout: Timeout,
        changes: &Changes,
        start: &dyn Fn(Job) -> std::io::Result<JoinHandle<()>>,
    ) -> R<Result<Ran, (&'static str, String)>> {
        let Some(first) = argv.first() else {
            return Err(Error::builtin("IndexError", "list index out of range"));
        };
        let Value::String(executable) = first else {
            // `os.path.dirname(executable)` is the first use of a non-`str` argv[0].
            return Err(Error::builtin(
                "TypeError",
                format!(
                    "expected str, bytes or os.PathLike object, not {}",
                    py_type_name(first)
                ),
            ));
        };
        let exe = executable.as_bytes();
        let nul = || Error::builtin("ValueError", "embedded null byte");
        let mut args: Vec<Vec<u8>> = Vec::new();
        // `os.path.dirname(executable)` is truthy exactly when it holds a `/`.
        let candidates: Vec<Vec<u8>> = if executable.contains('/') {
            // `os.posix_spawn(executable, args, env)`: the path converter refuses a NUL
            // first, then each argument in turn (a non-`str`, then a NUL).
            if exe.contains(&0) {
                return Err(Error::builtin(
                    "ValueError",
                    "posix_spawn: embedded null character in path",
                ));
            }
            for a in argv {
                let one = argv_bytes(std::slice::from_ref(a))?.remove(0);
                if one.contains(&0) {
                    return Err(nul());
                }
                args.push(one);
            }
            vec![exe.to_vec()]
        } else {
            // `_fork_exec(args, executable_list, ...)` over `os.get_exec_path()`: every
            // argument is converted (`TypeError`), then the executables and the arguments
            // are copied (`embedded null byte`). The first exec error that is not ENOENT or
            // ENOTDIR is reported, else the last one.
            args = argv_bytes(argv)?;
            let searched = changes
                .path
                .clone()
                .or_else(|| environ.get("PATH"))
                .unwrap_or_else(|| OsString::from(CS_PATH));
            let list: Vec<Vec<u8>> = searched
                .as_bytes()
                .split(|b| *b == b':')
                .map(|dir| {
                    let mut out = dir.to_vec();
                    if !out.is_empty() && !out.ends_with(b"/") {
                        out.push(b'/');
                    }
                    out.extend_from_slice(exe);
                    out
                })
                .collect();
            if list.iter().chain(args.iter()).any(|c| c.contains(&0)) {
                return Err(nul());
            }
            list
        };
        let readers = match Readers::new(start) {
            Ok(readers) => readers,
            Err(e) => return Ok(Err(os_error_text(e.raw_os_error().unwrap_or(11), exe))),
        };
        let mut saved: Option<i32> = None;
        let mut last = 2;
        let mut child = None;
        for candidate in &candidates {
            // A candidate without a slash comes from an empty `PATH` entry: Python's `execv`
            // runs it relative to the working directory under that very name (a script sees
            // it as `$0`). The standard library's `PATH` lookup (glibc's `posix_spawnp`) does
            // the same at that entry; the entries before it fail again exactly as they did
            // here, and those after it are the remaining candidates of this loop, so the
            // outcome is the same. It relies on `environ` being the process environment,
            // which it is for `DefaultRun`.
            match spawn(candidate, exe, &args[1..], changes) {
                Ok(c) => {
                    child = Some(c);
                    break;
                }
                Err(e) => {
                    let errno = e.raw_os_error().unwrap_or(2);
                    last = errno;
                    if errno != 2 && errno != 20 && saved.is_none() {
                        saved = Some(errno);
                    }
                }
            }
        }
        let Some(mut child) = child else {
            return Ok(Err(os_error_text(saved.unwrap_or(last), exe)));
        };
        Ok(Ok(communicate(&mut child, readers, timeout)))
    }

    /// `_default_run`; the child gets the environment with the `changes`.
    fn run_on(
        &self,
        environ: &dyn Environ,
        argv: &[Value],
        timeout: Timeout,
        changes: &Changes,
    ) -> R<String> {
        match self.execute(environ, argv, timeout, changes)? {
            Err((class, text)) => Err(unavailable(format!(
                "gh could not run: {}",
                WorkflowError::builtin(class, text).message()
            ))),
            Ok(Ran::TimedOut) => Err(unavailable(format!(
                "gh timed out after {}s",
                timeout.py_str()
            ))),
            Ok(Ran::Done {
                status,
                stdout,
                stderr,
            }) => {
                let out = decode_text_mode(&stdout)?;
                let err = decode_text_mode(&stderr)?;
                if status != 0 {
                    let shown: String = py_strip(&err).chars().take(300).collect();
                    return Err(unavailable(format!("gh exited {status}: {shown}")));
                }
                Ok(out)
            }
        }
    }
}

impl GhRunner for DefaultRun {
    fn run(&self, argv: &[Value], timeout: Timeout) -> R<String> {
        self.run_for(Path::new("."), argv, timeout)
    }

    /// `gh` starts `git`, so it gets the environment for the repository.
    fn run_for(&self, repo_root: &Path, argv: &[Value], timeout: Timeout) -> R<String> {
        let programs =
            HostPrograms::of(repo_root).map_err(|error| match GitError::from(error) {
                GitError::Value(text) => Error::builtin("ValueError", text),
                error => unavailable(format!("gh could not run: {error}")),
            })?;
        let changes = Changes {
            path: programs.path(SystemEnviron.get("PATH").as_deref()),
            dropped: git_environment::dropped(repo_root),
        };
        self.run_on(&SystemEnviron, argv, timeout, &changes)
    }
}

/// The threads that read a child's pipes, made before it starts.
struct Readers {
    stdout: PipeThread<ChildStdout, Vec<u8>>,
    stderr: PipeThread<ChildStderr, Vec<u8>>,
}

impl Readers {
    fn new(start: &dyn Fn(Job) -> std::io::Result<JoinHandle<()>>) -> std::io::Result<Self> {
        Ok(Readers {
            stdout: PipeThread::new(start, read_all)?,
            stderr: PipeThread::new(start, read_all)?,
        })
    }
}

/// `communicate(timeout=...)` then the return code: both pipes read to their end and the
/// process reaped, all within the timeout; on a timeout the process is killed and reaped
/// (not the pipes, which a grandchild may still hold: their readers finish on their own).
fn communicate(child: &mut std::process::Child, readers: Readers, timeout: Timeout) -> Ran {
    let Readers {
        stdout: out_t,
        stderr: err_t,
    } = readers;
    out_t.send(child.stdout.take().expect("piped stdout"));
    err_t.send(child.stderr.take().expect("piped stderr"));
    let deadline = Instant::now() + timeout_duration(timeout);
    let mut status = None;
    loop {
        if status.is_none() {
            if let Ok(Some(s)) = child.try_wait() {
                status = Some(s);
            }
        }
        if status.is_some() && out_t.is_finished() && err_t.is_finished() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ran::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    use std::os::unix::process::ExitStatusExt;
    let s = status.expect("reaped");
    let code = match (s.code(), s.signal()) {
        (Some(c), _) => c,
        (None, Some(sig)) => -sig,
        (None, None) => -1,
    };
    Ran::Done {
        status: code,
        stdout: out_t.join().unwrap_or_default(),
        stderr: err_t.join().unwrap_or_default(),
    }
}

fn timeout_duration(t: Timeout) -> Duration {
    match t {
        Timeout::Int(n) => Duration::from_secs(n),
        Timeout::Float(f) => Duration::from_secs_f64(f.max(0.0)),
    }
}

// ------------------------------------------------------------------ the parser

fn get<'a>(m: &'a Map<String, Value>, key: &str) -> &'a Value {
    m.get(key).unwrap_or(&Value::Null)
}

/// `str(a or b or c)` for JSON values: the first truthy one, else `c`.
fn str_or(values: &[&Value], last: &str) -> String {
    values
        .iter()
        .find(|v| py_truthy(v))
        .map(|v| py_str_value(v))
        .unwrap_or_else(|| last.to_owned())
}

/// `_check_state(entry)` (line 199): `failure`, `pending` or `success` for one rollup entry.
pub fn check_state(entry: &Map<String, Value>) -> &'static str {
    let conclusion = py_upper(&str_or(
        &[get(entry, "conclusion"), get(entry, "state")],
        "",
    ));
    let status = py_upper(&str_or(&[get(entry, "status")], ""));
    let c = conclusion.as_str();
    if FAILED_CONCLUSIONS.contains(&c) || c == "FAILURE" || c == "ERROR" {
        return "failure";
    }
    if PENDING_STATUSES.contains(&status.as_str())
        || PENDING_STATUSES.contains(&c)
        || c == "EXPECTED"
    {
        return "pending";
    }
    if c.is_empty() || !(status.is_empty() || status == "COMPLETED") {
        return "pending";
    }
    "success"
}

fn state_rank(state: &str) -> u8 {
    match state {
        "success" => 0,
        "pending" => 1,
        _ => 2,
    }
}

/// `_check_time(value)` (line 217): the UTC instant of a timezone-aware ISO time strictly
/// after year 1's first instant and not after 9999-12-31T23:59:59.999999Z, else `None`
/// (missing, not text, unparseable, naive or out of range). A final `Z` becomes `+00:00`.
pub fn check_time(value: &Value) -> Option<i128> {
    let Value::String(text) = value else {
        return None;
    };
    let text = match text.strip_suffix('Z') {
        Some(head) => format!("{head}+00:00"),
        None => text.clone(),
    };
    match fromisoformat(&text) {
        Parsed::Aware(m) if FIRST_INSTANT < m && m <= LAST_INSTANT => Some(m),
        _ => None,
    }
}

/// The identity of a check (`_check_identity`, line 232): `("check", workflowName, name)` or
/// `("context", context)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    Check(String, String),
    Context(String),
}

impl Identity {
    /// `identity[-1]`.
    pub fn last(&self) -> &str {
        match self {
            Identity::Check(_, name) => name,
            Identity::Context(c) => c,
        }
    }
}

/// `_check_identity(entry)` (line 232).
pub fn check_identity(entry: &Map<String, Value>) -> Identity {
    if py_truthy(get(entry, "name")) || !py_truthy(get(entry, "context")) {
        return Identity::Check(
            str_or(&[get(entry, "workflowName")], ""),
            str_or(&[get(entry, "name")], "unnamed"),
        );
    }
    Identity::Context(py_str_value(get(entry, "context")))
}

/// `max(items, key=...)`: the first of the largest.
fn first_max<T: Copy, K: PartialOrd>(items: &[T], key: impl Fn(T) -> K) -> T {
    let mut best = items[0];
    for &item in &items[1..] {
        if key(item) > key(best) {
            best = item;
        }
    }
    best
}

/// `_standing_state(group)` (line 238): the state of the latest run when every other run had
/// completed before it started (a re-run), otherwise the worst state of the group.
pub fn standing_state(group: &[&Map<String, Value>]) -> &'static str {
    let states: Vec<&'static str> = group.iter().map(|e| check_state(e)).collect();
    if group.len() == 1 {
        return states[0];
    }
    let starts: Vec<Option<i128>> = group
        .iter()
        .map(|e| check_time(get(e, "startedAt")))
        .collect();
    let worst = first_max(&states, state_rank);
    if starts.iter().any(Option::is_none) {
        return worst;
    }
    let starts: Vec<i128> = starts.into_iter().flatten().collect();
    let latest = first_max(&starts, |s| s);
    if starts.iter().filter(|s| **s == latest).count() != 1 {
        return worst;
    }
    let index = starts.iter().position(|s| *s == latest).expect("present");
    for (position, entry) in group.iter().enumerate() {
        if position == index {
            continue;
        }
        match check_time(get(entry, "completedAt")) {
            Some(done) if done <= latest => {}
            _ => return worst,
        }
    }
    states[index]
}

/// `_checks(rollup)` (line 261): `{state, failing}` over the standing state of each check.
pub fn checks(rollup: &Value) -> R<Value> {
    let entries: &[Value] = match rollup {
        Value::Array(a) => a,
        _ => &[],
    };
    let mut groups: Vec<(Identity, Vec<&Map<String, Value>>)> = Vec::new();
    for entry in entries {
        let Value::Object(entry) = entry else {
            return Err(unparseable("a statusCheckRollup entry is not an object"));
        };
        let id = check_identity(entry);
        match groups.iter_mut().find(|(k, _)| *k == id) {
            Some((_, g)) => g.push(entry),
            None => groups.push((id, vec![entry])),
        }
    }
    let mut failing: Vec<String> = Vec::new();
    let mut pending = false;
    for (identity, group) in &groups {
        match standing_state(group) {
            "failure" => failing.push(identity.last().to_owned()),
            "pending" => pending = true,
            _ => {}
        }
    }
    let state = if !failing.is_empty() {
        "failure"
    } else if pending || entries.is_empty() {
        "pending"
    } else {
        "success"
    };
    failing.sort();
    failing.dedup();
    Ok(json!({"state": state, "failing": failing}))
}

fn is_int_not_bool(v: &Value) -> bool {
    matches!(v, Value::Number(_))
}

/// `_counted_reviews(reviews, owner_type)` (line 288): the reviews whose author has write
/// access, the same reviewers GitHub's review decision counts. The owner always; on a
/// user-owned repository (`owner_type` the string `User`) its collaborators too. A review that
/// is not an object, or whose `author.login` is not a non-empty string, or whose
/// `authorAssociation` is not a counted string, does not count; a full review page has none.
pub fn counted_reviews<'v>(
    reviews: &'v [Value],
    owner_type: &Value,
) -> Vec<&'v Map<String, Value>> {
    if reviews.len() >= FORGE_REVIEW_PAGE_LIMIT {
        return Vec::new();
    }
    let allowed = if owner_type.as_str() == Some("User") {
        USER_REPO_ASSOCIATIONS
    } else {
        OWNER_ONLY
    };
    reviews
        .iter()
        .filter_map(Value::as_object)
        .filter(|review| {
            let login = match get(review, "author") {
                Value::Object(author) => get(author, "login").as_str(),
                _ => None,
            };
            let association = get(review, "authorAssociation").as_str();
            matches!(login, Some(l) if !l.is_empty())
                && matches!(association, Some(a) if allowed.contains(&a))
        })
        .collect()
}

/// `_derive(record, owner_type=None)` (line 311): the fact of one pull request record.
pub fn derive(record: &Map<String, Value>, owner_type: &Value) -> R<Value> {
    let state = match py_str_value(get(record, "state")).as_str() {
        "OPEN" => Some("open"),
        "CLOSED" => Some("closed"),
        "MERGED" => Some("merged"),
        _ => None,
    };
    let head = get(record, "headRefOid");
    let head_ok = matches!(head, Value::String(h) if commit_matches(h));
    let Some(state) = state.filter(|_| head_ok) else {
        return Err(unparseable(
            "a pull request record has no usable state or headRefOid",
        ));
    };
    let (number, url) = (get(record, "number"), get(record, "url"));
    if !is_int_not_bool(number) || !url.is_string() {
        return Err(unparseable("a pull request record has no number or url"));
    }
    let empty = Vec::new();
    let reviews_value = get(record, "reviews");
    let reviews: &Vec<Value> = if !py_truthy(reviews_value) {
        &empty
    } else {
        match reviews_value {
            Value::Array(a) => a,
            _ => return Err(unparseable("reviews is not a list")),
        }
    };
    let counted = counted_reviews(reviews, owner_type);
    let state_is = |r: &Map<String, Value>, want: &Value| -> bool {
        crate::pyfmt::py_eq(get(r, "state"), want)
    };
    let changes = Value::String("CHANGES_REQUESTED".into());
    let findings = counted
        .iter()
        .rfind(|r| state_is(r, &changes))
        .map(|r| get(r, "body").clone())
        .unwrap_or(Value::Null);
    let decision_value = get(record, "reviewDecision");
    let decision = if py_truthy(decision_value) {
        decision_value.clone()
    } else {
        Value::Null
    };
    if !decision.is_null() {
        // `decision not in _DECISIONS` hashes the value first.
        let set = PySet::of(&DECISIONS.iter().map(|d| json!(d)).collect::<Vec<_>>())?;
        if !set.contains(&decision)? {
            return Err(unparseable(format!(
                "unknown reviewDecision {}",
                py_repr_value(&decision)
            )));
        }
    }
    // Only the latest counted review whose state is the decision sets
    // review_id and reviewed_head; with no such review (no decision,
    // REVIEW_REQUIRED, or a decision no counted review carries) both stay
    // null. A review that does not count never sets review_id, reviewed_head
    // or findings.
    let latest = if decision.is_null() {
        None
    } else {
        counted.iter().rfind(|r| state_is(r, &decision)).copied()
    };
    let (mut reviewed_head, mut review_id) = (Value::Null, Value::Null);
    if let Some(latest) = latest {
        let commit = get(latest, "commit");
        if py_truthy(commit) {
            if let Value::Object(c) = commit {
                reviewed_head = get(c, "oid").clone();
            }
        }
        review_id = get(latest, "id").clone();
    }
    let checks = checks(get(record, "statusCheckRollup"))?;
    let changes_requested = decision.as_str() == Some("CHANGES_REQUESTED");
    let mut out = Map::new();
    out.insert("pr".into(), json!({"number": number, "url": url}));
    out.insert("state".into(), json!(state));
    out.insert("head".into(), head.clone());
    out.insert("review_decision".into(), decision);
    out.insert("reviewed_head".into(), reviewed_head);
    out.insert("checks".into(), checks);
    out.insert("review_id".into(), review_id);
    out.insert(
        "findings".into(),
        if changes_requested {
            findings
        } else {
            Value::Null
        },
    );
    Ok(Value::Object(out))
}

/// `NO_PULL_REQUEST` (line 352): the fact when no pull request carries the commit.
pub fn no_pull_request() -> Value {
    json!({"pr": null, "state": "none", "head": null, "review_decision": null, "reviewed_head": null,
           "checks": {"state": "pending", "failing": []}, "review_id": null, "findings": null})
}

/// `re.match(pattern, value or "")`: the text, or the `TypeError` of a truthy non-`str`.
fn match_text(value: &Value) -> R<String> {
    if !py_truthy(value) {
        return Ok(String::new());
    }
    match value {
        Value::String(s) => Ok(s.clone()),
        other => Err(Error::builtin(
            "TypeError",
            format!(
                "expected string or bytes-like object, got '{}'",
                py_type_name(other)
            ),
        )),
    }
}

/// The reader's refusal of a document Python reads (a float, a lone surrogate escape, deep
/// nesting): outside the parity domain (D-007), raised as it is, never as Python's answer.
fn out_of_domain(e: &LoadsError) -> Error {
    Error::Workflow(crate::errors::WorkflowError::from_loads_error(e))
}

/// `json.loads(raw)` as `parse_forge_raw` calls it: the `TypeError` of a non-`str`, or the
/// `JSONDecodeError`/`ValueError` text, both caught into `ForgeUnparseableError`.
fn load_records(raw: &Value) -> R<Value> {
    let Value::String(text) = raw else {
        return Err(unparseable(format!(
            "the query output is not JSON: the JSON object must be str, bytes or bytearray, not {}",
            py_type_name(raw)
        )));
    };
    match loads(text) {
        Ok(v) => Ok(v),
        Err(e @ (LoadsError::Decode(_) | LoadsError::Value(_))) => Err(unparseable(format!(
            "the query output is not JSON: {}",
            e.message()
        ))),
        Err(e) => Err(out_of_domain(&e)),
    }
}

/// `parse_forge_raw(raw, repository, queried_commit, owner_type=None)` (line 356): the fact
/// derived from the verbatim stdout of the fixed query; `owner_type` decides whose reviews
/// count (`counted_reviews`).
pub fn parse_forge_raw(
    raw: &Value,
    repository: &Value,
    queried_commit: &Value,
    owner_type: &Value,
) -> R<Value> {
    if !repository_matches(&match_text(repository)?) {
        return Err(forge(
            "ForgeRepositoryMismatchError",
            format!(
                "repository {} is not <owner>/<name>",
                py_repr_value(repository)
            ),
        ));
    }
    if !commit_matches(&match_text(queried_commit)?) {
        return Err(unparseable(format!(
            "queried_commit {} is not 40 hex",
            py_repr_value(queried_commit)
        )));
    }
    let records = load_records(raw)?;
    let records: Vec<&Map<String, Value>> = match &records {
        Value::Array(a) if a.iter().all(Value::is_object) => {
            a.iter().map(|r| r.as_object().expect("checked")).collect()
        }
        _ => return Err(unparseable("the query output is not a list of objects")),
    };
    if records.len() >= FORGE_PR_LIST_LIMIT {
        return Err(undecidable(format!(
            "the answer is a full page ({} >= {FORGE_PR_LIST_LIMIT}); more pull requests may match",
            records.len()
        )));
    }
    let opened: Vec<&Map<String, Value>> = records
        .iter()
        .copied()
        .filter(|r| get(r, "state").as_str() == Some("OPEN"))
        .collect();
    if opened.len() > 1 {
        let numbers: Vec<Value> = opened.iter().map(|r| get(r, "number").clone()).collect();
        let sorted = py_sorted(&numbers)?;
        return Err(undecidable(format!(
            "{} open pull requests carry {}: {}",
            opened.len(),
            py_str_value(queried_commit),
            py_repr_value(&Value::Array(sorted))
        )));
    }
    if let Some(record) = opened.first() {
        return derive(record, owner_type);
    }
    if records.is_empty() {
        return Ok(no_pull_request());
    }
    let numbered: Vec<&Map<String, Value>> = records
        .iter()
        .copied()
        .filter(|r| matches!(get(r, "number"), Value::Number(_) | Value::Bool(_)))
        .collect();
    if numbered.len() != records.len() {
        return Err(unparseable("a pull request record has no number"));
    }
    let mut best = numbered[0];
    for r in &numbered[1..] {
        if py_gt(get(r, "number"), get(best, "number"))? {
            best = r;
        }
    }
    derive(best, owner_type)
}

/// `query_forge_pr_facts(repo_root, queried_commit, *, run=_default_run, resolve=None)`
/// (line 391): runs the fixed query, then the owner-type query, and returns `{facts, raw,
/// raw_sha256, repository, queried_commit, gh_path, gh_sha256, owner_argv, owner_type,
/// owner_raw_sha256}`. A `ForgeError` or a `ValueError` (stdout that is not UTF-8) of the
/// owner-type query never fails the query: the owner type is then unknown. Writes nothing.
pub fn query_forge_pr_facts(
    f: &Forge,
    repo_root: &Path,
    queried_commit: &Value,
    run: &dyn GhRunner,
    resolve: Option<Resolve>,
) -> R<Value> {
    let repository = origin_repository(f, repo_root)?;
    let gh = match resolve {
        Some(r) => r(repo_root)?,
        None => resolve_gh(f, repo_root)?,
    };
    let argv = gh_argv(
        &Value::String(repository.clone()),
        queried_commit,
        &Value::String(gh.path.clone()),
    );
    let raw = run.run_for(repo_root, &argv, Timeout::Int(FORGE_TIMEOUT_SECONDS))?;
    let owner_query = owner_argv(&json!(repository), &json!(gh.path));
    let owner_raw = match run.run_for(repo_root, &owner_query, Timeout::Int(FORGE_TIMEOUT_SECONDS))
    {
        Ok(text) => Some(text),
        Err(e)
            if is_forge_error(&e)
                || matches!(e.class_name(), "ValueError" | "UnicodeDecodeError") =>
        {
            None
        }
        Err(e) => return Err(e),
    };
    let owner_type = match &owner_raw {
        Some(text) => {
            parse_owner_raw(&Value::String(text.clone())).map_or(Value::Null, |t| json!(t))
        }
        None => Value::Null,
    };
    let owner_raw_sha256 = owner_raw.as_ref().map_or(Value::Null, |text| {
        json!(crate::pyfmt::digest::sha256_hex(text.as_bytes()))
    });
    let facts = parse_forge_raw(
        &Value::String(raw.clone()),
        &json!(repository),
        queried_commit,
        &owner_type,
    )?;
    let mut out = Map::new();
    out.insert("facts".into(), facts);
    out.insert(
        "raw_sha256".into(),
        json!(crate::pyfmt::digest::sha256_hex(raw.as_bytes())),
    );
    out.insert("raw".into(), Value::String(raw));
    out.insert("repository".into(), json!(repository));
    out.insert("queried_commit".into(), queried_commit.clone());
    out.insert("gh_path".into(), json!(gh.path));
    out.insert("gh_sha256".into(), json!(gh.sha256));
    out.insert("owner_argv".into(), Value::Array(owner_query));
    out.insert("owner_type".into(), owner_type);
    out.insert("owner_raw_sha256".into(), owner_raw_sha256);
    let mut ordered = Map::new();
    for key in [
        "facts",
        "raw",
        "raw_sha256",
        "repository",
        "queried_commit",
        "gh_path",
        "gh_sha256",
        "owner_argv",
        "owner_type",
        "owner_raw_sha256",
    ] {
        ordered.insert(key.into(), out.remove(key).expect("inserted"));
    }
    Ok(Value::Object(ordered))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const OLD: &str = "dddddddddddddddddddddddddddddddddddddddd";

    fn review(id: &str, state: &str, oid: &str, body: &str, association: &str) -> Value {
        json!({"id": id, "state": state, "body": body, "commit": {"oid": oid},
               "author": {"login": "o"}, "authorAssociation": association})
    }

    #[test]
    fn nothing_starts_when_a_thread_for_its_pipes_is_refused() {
        let dir = crate::testdir::TestDir::new("forge-threads");
        let ran = dir.join("ran");
        let argv = ["/bin/sh", "-c", "echo done > \"$0\"", ran.to_str().unwrap()].map(Value::from);
        for allowed in 0..3 {
            let started = std::cell::Cell::new(0);
            let done = DefaultRun.execute_with(
                &SystemEnviron,
                &argv,
                Timeout::Int(10),
                &Changes::default(),
                &|job| {
                    if started.replace(started.get() + 1) == allowed {
                        return Err(std::io::Error::from_raw_os_error(11));
                    }
                    start_thread(job)
                },
            );
            // The third thread is never asked for.
            assert_eq!(ran.exists(), allowed == 2, "{allowed}");
            match done.unwrap() {
                Ok(Ran::Done { status, .. }) => assert_eq!((allowed, status), (2, 0)),
                Ok(Ran::TimedOut) => panic!("{allowed}: timed out"),
                Err((class, text)) => {
                    assert_eq!(class, "BlockingIOError");
                    assert!(text.starts_with("[Errno 11] "), "{text}");
                }
            }
        }
    }

    /// No file is named where the system could not make a process at all.
    #[test]
    fn a_git_that_cannot_be_started_is_told_as_python_tells_it() {
        for (errno, filename, text) in [
            (11, "", "Resource temporarily unavailable"),
            (2, "'git'", "No such file or directory: 'git'"),
        ] {
            let git = crate::git::FakeGit::new();
            git.push(Err(crate::git::RunFailure::Spawn(crate::git::SpawnError {
                errno,
                filename_repr: filename.into(),
            })));
            let forge = Forge {
                git: &git,
                temp: &crate::temp::SystemTempRoot,
                environ: &SystemEnviron,
            };
            let e = git_text(&forge, Path::new("/"), &["status"]).unwrap_err();
            let expected = format!("git could not run: [Errno {errno}] {text}");
            assert_eq!(e.to_string(), expected);
        }
    }

    #[test]
    fn the_first_refusal_in_the_path_is_told() {
        let dir = crate::testdir::TestDir::new("forge-path");
        std::fs::create_dir_all(dir.join("folder/tool")).unwrap();
        std::fs::create_dir_all(dir.join("loop")).unwrap();
        std::os::unix::fs::symlink("tool", dir.join("loop/tool")).unwrap();
        for (names, errno) in [(["folder", "loop"], 13), (["loop", "folder"], 40)] {
            let path = std::env::join_paths(names.map(|name| dir.join(name))).unwrap();
            let environ = MapEnviron(vec![("PATH".into(), path)]);
            let done = DefaultRun.execute(
                &environ,
                &["tool".into()],
                Timeout::Int(10),
                &Changes::default(),
            );
            let Err((_, text)) = done.unwrap() else {
                panic!("it ran");
            };
            assert!(text.starts_with(&format!("[Errno {errno}] ")), "{text}");
        }
    }

    /// As in `subprocess.run`: the program itself is ended, and what it left is not waited for.
    #[test]
    fn a_time_limit_ends_the_program_and_the_wait_for_its_output() {
        let dir = crate::testdir::TestDir::new("forge-timeout");
        for (at, (script, ended)) in [
            ("echo $$ > \"$0\"; exec sleep 20", true),
            ("sleep 20 & echo $! > \"$0\"", false),
        ]
        .into_iter()
        .enumerate()
        {
            let file = dir.join(format!("pid{at}"));
            let argv = ["/bin/sh", "-c", script, file.to_str().unwrap()].map(Value::from);
            // Longer each time, should the program not have come to its first step.
            let pid = (1..8).find_map(|n| {
                let limit = Timeout::Float(0.1 * f64::from(1 << n));
                let done = DefaultRun
                    .execute(&SystemEnviron, &argv, limit, &Changes::default())
                    .unwrap();
                assert!(matches!(done, Ok(Ran::TimedOut)), "{script}");
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                text.strip_suffix('\n').map(str::to_owned)
            });
            let pid = pid.unwrap();
            let runs = std::path::Path::new("/proc").join(&pid).exists();
            if !ended {
                std::process::Command::new("kill")
                    .arg(&pid)
                    .status()
                    .unwrap();
            }
            assert_eq!(runs, !ended, "{script}");
        }
    }

    /// `(review_decision, reviewed_head, review_id, findings)` of the fact `derive` answers.
    fn fields(
        decision: &str,
        reviews: Vec<Value>,
        owner_type: &Value,
    ) -> (Value, Value, Value, Value) {
        let record = json!({"number": 7, "url": "https://github.com/o/r/pull/7", "state": "OPEN",
                            "headRefOid": HEAD, "reviewDecision": decision, "reviews": reviews,
                            "statusCheckRollup": []});
        let fact = derive(record.as_object().unwrap(), owner_type).unwrap();
        (
            fact["review_decision"].clone(),
            fact["reviewed_head"].clone(),
            fact["review_id"].clone(),
            fact["findings"].clone(),
        )
    }

    /// Workflow 2.29.20: an owner's comment at the head does not carry a decision that comes from
    /// a review that does not count.
    #[test]
    fn an_owner_comment_at_the_head_does_not_carry_an_uncounted_approval() {
        let org = json!("Organization");
        for decision in ["APPROVED", "CHANGES_REQUESTED"] {
            for owner_type in [Value::Null, org.clone()] {
                let reviews = vec![
                    review("R1", "APPROVED", OLD, "", "MEMBER"),
                    review("R2", "COMMENTED", HEAD, "", "OWNER"),
                ];
                assert_eq!(
                    fields(decision, reviews, &owner_type),
                    (json!(decision), Value::Null, Value::Null, Value::Null)
                );
            }
        }
        let reviews = vec![
            review("R1", "APPROVED", OLD, "", "OWNER"),
            review("R2", "COMMENTED", HEAD, "", "OWNER"),
        ];
        assert_eq!(
            fields("APPROVED", reviews, &org),
            (json!("APPROVED"), json!(OLD), json!("R1"), Value::Null)
        );
    }

    #[test]
    fn the_latest_counted_review_in_the_decision_state_sets_the_review_fields() {
        let org = json!("Organization");
        let reviews = vec![
            review("R1", "APPROVED", OLD, "", "OWNER"),
            review("R2", "COMMENTED", HEAD, "", "OWNER"),
            review("R3", "APPROVED", HEAD, "", "OWNER"),
            review("R4", "COMMENTED", HEAD, "", "OWNER"),
        ];
        assert_eq!(
            fields("APPROVED", reviews, &org),
            (json!("APPROVED"), json!(HEAD), json!("R3"), Value::Null)
        );
        let reviews = vec![
            review("R1", "CHANGES_REQUESTED", OLD, "old", "OWNER"),
            review("R2", "APPROVED", HEAD, "", "OWNER"),
            review("R3", "CHANGES_REQUESTED", HEAD, "fix z", "OWNER"),
            review("R4", "COMMENTED", HEAD, "", "OWNER"),
        ];
        assert_eq!(
            fields("CHANGES_REQUESTED", reviews, &org),
            (
                json!("CHANGES_REQUESTED"),
                json!(HEAD),
                json!("R3"),
                json!("fix z")
            )
        );
    }

    #[test]
    fn no_counted_review_in_the_decision_state_leaves_the_review_fields_null() {
        let org = json!("Organization");
        let counted = || {
            vec![
                review("R1", "COMMENTED", HEAD, "", "OWNER"),
                review("R2", "DISMISSED", HEAD, "", "OWNER"),
                review("R3", "APPROVED", HEAD, "", "OWNER"),
            ]
        };
        for (decision, shown) in [
            ("CHANGES_REQUESTED", json!("CHANGES_REQUESTED")),
            ("REVIEW_REQUIRED", json!("REVIEW_REQUIRED")),
            ("", Value::Null),
        ] {
            assert_eq!(
                fields(decision, counted(), &org),
                (shown, Value::Null, Value::Null, Value::Null)
            );
        }
        let mut two = counted();
        two.pop();
        assert_eq!(
            fields("APPROVED", two, &org),
            (json!("APPROVED"), Value::Null, Value::Null, Value::Null)
        );
        assert_eq!(fields("APPROVED", vec![], &org).1, Value::Null);
    }
}
