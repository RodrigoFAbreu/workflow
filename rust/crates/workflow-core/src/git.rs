//! The git seam: how the Workflow runs `git`, reproduced from the frozen
//! Python (see `docs/GIT_INVOCATION.md` for the inventory with file:line).
//!
//! The Python has no isolation layer beyond two things: the hardened reads
//! add `--no-replace-objects` and `GIT_NO_REPLACE_OBJECTS=1`, and some calls
//! drop pathspec or diff variables from an otherwise inherited environment.
//! There is no `GIT_CONFIG_NOSYSTEM`, `LC_ALL`, `core.fsmonitor` or hook
//! isolation in this layer (callers that want `core.hooksPath` pass it in
//! the argument list themselves). The seam therefore builds exactly:
//!
//! * argv = `git` + the pattern's prefix + the caller's arguments;
//! * environment = the inherited environment, minus `env_remove`, plus
//!   `env_set` (Python builds `dict(os.environ)` and edits it; the same
//!   result);
//! * stdin inherited when the caller gives no input, a pipe otherwise.
//!
//! Scope: the seam only (D-002 step 4a). Trailer parsing, commit checks and
//! the Workflow-level exceptions built on top (`AmbiguousBaseError`,
//! `LifecycleStateUnreadableError`, ...) are step 4b.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::pyfmt::{
    decode_text_mode, decode_utf8_strict, py_repr_list, py_repr_str, Utf8DecodeError,
};

/// `workflow_fingerprint.CONFLICTING_PATHSPEC_ENV` (workflow_fingerprint.py:720).
pub const CONFLICTING_PATHSPEC_ENV: [&str; 3] = [
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// How Python spelled the working directory: `str` (`_git_probe` passes
/// `str(cwd)`) or `Path` (everything else). It only matters for the text of
/// a `FileNotFoundError` on a missing directory (`PosixPath('...')` vs `'...'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CwdRepr {
    Str,
    Path,
}

/// One git invocation, fully resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommand {
    /// Arguments after the program name `git`, including any pattern prefix.
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub cwd_repr: CwdRepr,
    /// Variables removed from the inherited environment.
    pub env_remove: Vec<String>,
    /// Variables set after the removals.
    pub env_set: Vec<(String, String)>,
    /// Bytes for stdin; `None` leaves stdin inherited (Python passes no `input`).
    pub stdin: Option<Vec<u8>>,
}

impl GitCommand {
    /// The full argv, `git` first.
    pub fn argv(&self) -> Vec<String> {
        std::iter::once("git".to_string())
            .chain(self.args.iter().cloned())
            .collect()
    }

    /// The environment the child sees, given the inherited one.
    pub fn resolve_env(&self, base: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut env = base.clone();
        for k in &self.env_remove {
            env.remove(k);
        }
        for (k, v) in &self.env_set {
            env.insert(k.clone(), v.clone());
        }
        env
    }
}

/// The environment a call asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitEnv {
    /// `env=None`: inherit everything.
    Inherit,
    /// `_hardened_run*`: `GIT_NO_REPLACE_OBJECTS=1` (workflow_state.py:11657, 11668, 13150).
    NoReplaceObjects,
    /// `fingerprint.literal_pathspec_env()`: drop the three conflicting pathspec variables.
    LiteralPathspec,
    /// `_pinned_git_diff`: drop `GIT_DIFF_OPTS` (workflow_fingerprint.py:3233).
    NoDiffOpts,
}

impl GitEnv {
    fn apply(self, cmd: &mut GitCommand) {
        match self {
            GitEnv::Inherit => {}
            GitEnv::NoReplaceObjects => cmd
                .env_set
                .push(("GIT_NO_REPLACE_OBJECTS".into(), "1".into())),
            GitEnv::LiteralPathspec => cmd
                .env_remove
                .extend(CONFLICTING_PATHSPEC_ENV.iter().map(|s| s.to_string())),
            GitEnv::NoDiffOpts => cmd.env_remove.push("GIT_DIFF_OPTS".into()),
        }
    }
}

/// What a finished git process produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitOutput {
    /// Python's `returncode`: the exit status, or `-N` when killed by signal N.
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl GitOutput {
    pub fn ok(stdout: &[u8]) -> Self {
        GitOutput {
            status: 0,
            stdout: stdout.to_vec(),
            stderr: Vec::new(),
        }
    }

    pub fn failed(status: i32, stderr: &[u8]) -> Self {
        GitOutput {
            status,
            stdout: Vec::new(),
            stderr: stderr.to_vec(),
        }
    }
}

/// The process could not be started: Python's `OSError` family from `Popen`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnError {
    pub errno: i32,
    /// The text after `[Errno N] <strerror>: `, already `repr`-formatted.
    pub filename_repr: String,
}

impl SpawnError {
    pub const ENOENT: i32 = 2;
    pub const EACCES: i32 = 13;
    pub const ENOTDIR: i32 = 20;

    /// The Python class for the errno (`OSError` maps these to subclasses).
    pub fn class_name(&self) -> &'static str {
        match self.errno {
            Self::ENOENT => "FileNotFoundError",
            Self::EACCES => "PermissionError",
            Self::ENOTDIR => "NotADirectoryError",
            _ => "OSError",
        }
    }
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self.errno {
            Self::ENOENT => "No such file or directory",
            Self::EACCES => "Permission denied",
            Self::ENOTDIR => "Not a directory",
            _ => "Unknown error",
        };
        write!(f, "[Errno {}] {}: {}", self.errno, text, self.filename_repr)
    }
}

/// Runs one git command. The only thing tests replace.
pub trait GitRunner {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, SpawnError>;
}

/// Runs the real `git` found on `PATH`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemGit;

impl GitRunner for SystemGit {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, SpawnError> {
        let mut c = Command::new("git");
        c.args(&cmd.args).current_dir(&cmd.cwd);
        for k in &cmd.env_remove {
            c.env_remove(k);
        }
        for (k, v) in &cmd.env_set {
            c.env(k, v);
        }
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.stdin(if cmd.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::inherit()
        });
        let mut child = c.spawn().map_err(|e| spawn_error(cmd, &e))?;
        let writer = cmd.stdin.clone().map(|data| {
            let mut stdin = child.stdin.take().expect("piped stdin");
            std::thread::spawn(move || {
                // A child that exits early closes the pipe; Python ignores EPIPE too.
                let _ = stdin.write_all(&data);
            })
        });
        let out = child.wait_with_output().map_err(|e| spawn_error(cmd, &e))?;
        if let Some(w) = writer {
            let _ = w.join();
        }
        use std::os::unix::process::ExitStatusExt;
        let status = match (out.status.code(), out.status.signal()) {
            (Some(code), _) => code,
            (None, Some(sig)) => -sig,
            (None, None) => -1,
        };
        Ok(GitOutput {
            status,
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }
}

/// Mirrors `subprocess`: a failing `chdir` reports the directory, a failing
/// `exec` reports `'git'`.
fn spawn_error(cmd: &GitCommand, e: &std::io::Error) -> SpawnError {
    if let Err(dir_err) = std::fs::metadata(&cmd.cwd) {
        let repr = match cmd.cwd_repr {
            CwdRepr::Str => py_repr_str(&cmd.cwd.to_string_lossy()),
            CwdRepr::Path => format!("PosixPath({})", py_repr_str(&cmd.cwd.to_string_lossy())),
        };
        return SpawnError {
            errno: dir_err.raw_os_error().unwrap_or(SpawnError::ENOENT),
            filename_repr: repr,
        };
    }
    SpawnError {
        errno: e.raw_os_error().unwrap_or(SpawnError::ENOENT),
        filename_repr: py_repr_str("git"),
    }
}

/// Records every call and answers from a script, for unit tests.
#[derive(Debug, Default)]
pub struct FakeGit {
    calls: Mutex<Vec<GitCommand>>,
    script: Mutex<std::collections::VecDeque<Result<GitOutput, SpawnError>>>,
}

impl FakeGit {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the next answer.
    pub fn push(&self, answer: Result<GitOutput, SpawnError>) -> &Self {
        self.script.lock().unwrap().push_back(answer);
        self
    }

    /// Every command run so far, in order.
    pub fn calls(&self) -> Vec<GitCommand> {
        self.calls.lock().unwrap().clone()
    }
}

impl GitRunner for FakeGit {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, SpawnError> {
        self.calls.lock().unwrap().push(cmd.clone());
        self.script
            .lock()
            .unwrap()
            .pop_front()
            .expect("FakeGit: no scripted answer left for this call")
    }
}

/// An error the Python paths raise, with the exception's class and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// `subprocess.CalledProcessError` (a `check=True` call, or the hardened
    /// helpers, saw a nonzero status). `cmd` is the list Python stored.
    CalledProcess {
        returncode: i32,
        cmd: Vec<String>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    /// `FileNotFoundError` / `NotADirectoryError` / `PermissionError` / `OSError`.
    Spawn(SpawnError),
    /// `UnicodeDecodeError` from a `text=True` call.
    Decode(Utf8DecodeError),
    /// `RuntimeError` with the message text `_pinned_git_diff` builds.
    Runtime(String),
}

impl GitError {
    /// The Python class name (`type(exc).__name__`).
    pub fn class_name(&self) -> &'static str {
        match self {
            GitError::CalledProcess { .. } => "CalledProcessError",
            GitError::Spawn(e) => e.class_name(),
            GitError::Decode(_) => "UnicodeDecodeError",
            GitError::Runtime(_) => "RuntimeError",
        }
    }
}

const SIGNALS: [(i32, &str); 15] = [
    (1, "SIGHUP"),
    (2, "SIGINT"),
    (3, "SIGQUIT"),
    (4, "SIGILL"),
    (5, "SIGTRAP"),
    (6, "SIGABRT"),
    (7, "SIGBUS"),
    (8, "SIGFPE"),
    (9, "SIGKILL"),
    (10, "SIGUSR1"),
    (11, "SIGSEGV"),
    (12, "SIGUSR2"),
    (13, "SIGPIPE"),
    (14, "SIGALRM"),
    (15, "SIGTERM"),
];

impl std::fmt::Display for GitError {
    /// `str(exc)`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::CalledProcess {
                returncode, cmd, ..
            } => {
                let cmd = py_repr_list(cmd);
                if *returncode < 0 {
                    let sig = -*returncode;
                    match SIGNALS.iter().find(|(n, _)| *n == sig) {
                        Some((n, name)) => {
                            write!(f, "Command '{cmd}' died with <Signals.{name}: {n}>.")
                        }
                        None => write!(f, "Command '{cmd}' died with unknown signal {sig}."),
                    }
                } else {
                    write!(
                        f,
                        "Command '{cmd}' returned non-zero exit status {returncode}."
                    )
                }
            }
            GitError::Spawn(e) => e.fmt(f),
            GitError::Decode(e) => e.fmt(f),
            GitError::Runtime(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for GitError {}

fn command(
    args: Vec<String>,
    cwd: &Path,
    cwd_repr: CwdRepr,
    env: GitEnv,
    stdin: Option<&[u8]>,
) -> GitCommand {
    let mut cmd = GitCommand {
        args,
        cwd: cwd.to_path_buf(),
        cwd_repr,
        env_remove: Vec::new(),
        env_set: Vec::new(),
        stdin: stdin.map(<[u8]>::to_vec),
    };
    env.apply(&mut cmd);
    cmd
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

/// `_git_probe(cwd, args)` (workflow_state.py:7979): `git <args>`, cwd passed
/// as `str(cwd)`, no `check`, no text decoding, environment inherited.
pub fn probe(git: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<GitOutput, GitError> {
    let cmd = command(owned(args), cwd, CwdRepr::Str, GitEnv::Inherit, None);
    git.run(&cmd).map_err(GitError::Spawn)
}

/// `subprocess.run(["git", ...], cwd=..., capture_output=True)` with an
/// optional environment and no `check`: the raw call of fingerprint.py:796,
/// 832, 845, 978 and state.py:2321, 6382, 6471 and the like. Text-mode
/// callers decode with [`decode_text_mode`].
pub fn run_unchecked(
    git: &dyn GitRunner,
    args: &[&str],
    cwd: &Path,
    env: GitEnv,
) -> Result<GitOutput, GitError> {
    let cmd = command(owned(args), cwd, CwdRepr::Path, env, None);
    git.run(&cmd).map_err(GitError::Spawn)
}

fn check(out: GitOutput, cmd: Vec<String>) -> Result<GitOutput, GitError> {
    if out.status != 0 {
        return Err(GitError::CalledProcess {
            returncode: out.status,
            cmd,
            stdout: out.stdout,
            stderr: out.stderr,
        });
    }
    Ok(out)
}

fn text_mode_check(out: GitOutput, cmd: Vec<String>) -> Result<String, GitError> {
    // `communicate()` decodes stdout, then stderr, before `check_returncode`.
    let stdout = decode_text_mode(&out.stdout).map_err(GitError::Decode)?;
    decode_text_mode(&out.stderr).map_err(GitError::Decode)?;
    check(out, cmd)?;
    Ok(stdout)
}

/// `_hardened_run(args, cwd)` (workflow_state.py:11649): `git
/// --no-replace-objects <args>` with `GIT_NO_REPLACE_OBJECTS=1`, text mode,
/// `CalledProcessError(rc, args, ...)` where `args` excludes `git` and the
/// hardening flag.
pub fn hardened_run(git: &dyn GitRunner, args: &[&str], cwd: &Path) -> Result<String, GitError> {
    let mut full = vec!["--no-replace-objects".to_string()];
    full.extend(owned(args));
    let cmd = command(full, cwd, CwdRepr::Path, GitEnv::NoReplaceObjects, None);
    let out = git.run(&cmd).map_err(GitError::Spawn)?;
    text_mode_check(out, owned(args))
}

/// `_hardened_run_bytes(args, cwd)` (workflow_state.py:11667): as
/// [`hardened_run`] without text decoding.
pub fn hardened_run_bytes(
    git: &dyn GitRunner,
    args: &[&str],
    cwd: &Path,
) -> Result<Vec<u8>, GitError> {
    let mut full = vec!["--no-replace-objects".to_string()];
    full.extend(owned(args));
    let cmd = command(full, cwd, CwdRepr::Path, GitEnv::NoReplaceObjects, None);
    let out = git.run(&cmd).map_err(GitError::Spawn)?;
    Ok(check(out, owned(args))?.stdout)
}

/// The `_run` helpers (workflow_state.py:1702, workflow_fingerprint.py:730
/// without input): `argv` is the whole list including `git`, text mode,
/// `check=True`, `CalledProcessError(rc, argv, ...)`.
pub fn run_text(
    git: &dyn GitRunner,
    argv: &[&str],
    cwd: &Path,
    env: GitEnv,
) -> Result<String, GitError> {
    let args = split_git(argv);
    let cmd = command(args, cwd, CwdRepr::Path, env, None);
    let out = git.run(&cmd).map_err(GitError::Spawn)?;
    text_mode_check(out, owned(argv))
}

/// `_run(argv, cwd, input_bytes=...)` (workflow_fingerprint.py:730-733): with
/// input, no text mode; the result is a strict `.decode()` of stdout.
/// `CalledProcessError` carries `argv`.
pub fn run_with_input(
    git: &dyn GitRunner,
    argv: &[&str],
    cwd: &Path,
    input: &[u8],
) -> Result<String, GitError> {
    let cmd = command(
        split_git(argv),
        cwd,
        CwdRepr::Path,
        GitEnv::Inherit,
        Some(input),
    );
    let out = git.run(&cmd).map_err(GitError::Spawn)?;
    let out = check(out, owned(argv))?;
    decode_utf8_strict(&out.stdout).map_err(GitError::Decode)
}

/// `_run_bytes` / `subprocess.run(..., check=True, capture_output=True)`
/// (workflow_state.py:1711, 2611, 2719; fingerprint 733): raw bytes, no text mode.
pub fn run_bytes(
    git: &dyn GitRunner,
    argv: &[&str],
    cwd: &Path,
    env: GitEnv,
    input: Option<&[u8]>,
) -> Result<Vec<u8>, GitError> {
    let cmd = command(split_git(argv), cwd, CwdRepr::Path, env, input);
    let out = git.run(&cmd).map_err(GitError::Spawn)?;
    Ok(check(out, owned(argv))?.stdout)
}

fn split_git(argv: &[&str]) -> Vec<String> {
    assert_eq!(argv.first(), Some(&"git"), "argv must start with git");
    owned(&argv[1..])
}

/// `_PINNED_DIFF_OPTIONS` (workflow_fingerprint.py:3205-3207).
pub const PINNED_DIFF_OPTIONS: [&str; 6] = [
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    "--binary",
    "-U3",
];

/// `_pinned_git_diff(args, cwd, prefixes=...)` (workflow_fingerprint.py:3217):
/// `git --literal-pathspecs diff <pinned options> --src-prefix=.. --dst-prefix=.. <args>`
/// with `GIT_DIFF_OPTS` removed, bytes out. Status 1 with output means "the
/// sides differ" and is not a failure; anything else nonzero is a
/// `RuntimeError("git diff failed (<rc>): <stderr, replaced, stripped>")`.
pub fn pinned_git_diff(
    git: &dyn GitRunner,
    args: &[&str],
    cwd: &Path,
    prefixes: (&str, &str),
) -> Result<Vec<u8>, GitError> {
    let mut full = owned(&["--literal-pathspecs", "diff"]);
    full.extend(owned(&PINNED_DIFF_OPTIONS));
    full.push(format!("--src-prefix={}", prefixes.0));
    full.push(format!("--dst-prefix={}", prefixes.1));
    full.extend(owned(args));
    let cmd = command(full, cwd, CwdRepr::Path, GitEnv::NoDiffOpts, None);
    let out = git.run(&cmd).map_err(GitError::Spawn)?;
    if (out.status != 0 && out.status != 1) || (out.status == 1 && out.stdout.is_empty()) {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(GitError::Runtime(format!(
            "git diff failed ({}): {}",
            out.status,
            py_strip(&err)
        )));
    }
    Ok(out.stdout)
}

/// `str.strip()` (Unicode whitespace).
fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Same as [`std::env::vars`] collected, lossily for non-UTF-8 entries.
pub fn current_env() -> BTreeMap<String, String> {
    std::env::vars_os()
        .map(|(k, v): (OsString, OsString)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cwd() -> PathBuf {
        PathBuf::from("/repo")
    }

    #[test]
    fn probe_builds_plain_git_argv_with_str_cwd() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput::failed(1, b"")));
        let out = probe(
            &g,
            &cwd(),
            &["rev-parse", "--verify", "-q", "HEAD^{commit}"],
        )
        .unwrap();
        assert_eq!(out.status, 1);
        let c = &g.calls()[0];
        assert_eq!(
            c.argv(),
            ["git", "rev-parse", "--verify", "-q", "HEAD^{commit}"]
        );
        assert_eq!(c.cwd_repr, CwdRepr::Str);
        assert!(c.env_remove.is_empty() && c.env_set.is_empty() && c.stdin.is_none());
    }

    #[test]
    fn hardened_adds_flag_and_env_and_reports_short_cmd() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput::failed(128, b"fatal\n")));
        let e = hardened_run(&g, &["cat-file", "blob", "abc"], &cwd()).unwrap_err();
        assert_eq!(e.class_name(), "CalledProcessError");
        assert_eq!(
            e.to_string(),
            "Command '['cat-file', 'blob', 'abc']' returned non-zero exit status 128."
        );
        let c = &g.calls()[0];
        assert_eq!(
            c.argv(),
            ["git", "--no-replace-objects", "cat-file", "blob", "abc"]
        );
        assert_eq!(
            c.env_set,
            [("GIT_NO_REPLACE_OBJECTS".to_string(), "1".to_string())]
        );
        assert!(c.env_remove.is_empty());
    }

    #[test]
    fn hardened_text_mode_decodes_and_translates() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput::ok(b"a\r\nb")));
        assert_eq!(hardened_run(&g, &["show", "x"], &cwd()).unwrap(), "a\nb");
        g.push(Ok(GitOutput::ok(b"\xff")));
        let e = hardened_run(&g, &["show", "x"], &cwd()).unwrap_err();
        assert_eq!(e.class_name(), "UnicodeDecodeError");
        g.push(Ok(GitOutput::ok(b"\xff")));
        assert_eq!(
            hardened_run_bytes(&g, &["show", "x"], &cwd()).unwrap(),
            b"\xff"
        );
    }

    #[test]
    fn literal_pathspec_env_removes_three_variables() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput::ok(b"")));
        run_text(
            &g,
            &["git", "--literal-pathspecs", "ls-tree", "c", "--", "p"],
            &cwd(),
            GitEnv::LiteralPathspec,
        )
        .unwrap();
        let c = &g.calls()[0];
        assert_eq!(c.env_remove, CONFLICTING_PATHSPEC_ENV);
        let mut base = BTreeMap::new();
        for k in CONFLICTING_PATHSPEC_ENV
            .iter()
            .chain(&["GIT_DIFF_OPTS", "PATH"])
        {
            base.insert(k.to_string(), "1".to_string());
        }
        let resolved = c.resolve_env(&base);
        assert_eq!(
            resolved.keys().collect::<Vec<_>>(),
            ["GIT_DIFF_OPTS", "PATH"]
        );
    }

    #[test]
    fn input_is_passed_and_stdout_decoded_strictly() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput::ok(b"deadbeef\n")));
        let s = run_with_input(
            &g,
            &["git", "hash-object", "--stdin", "-t", "blob"],
            &cwd(),
            b"data",
        )
        .unwrap();
        assert_eq!(s, "deadbeef\n");
        assert_eq!(g.calls()[0].stdin.as_deref(), Some(&b"data"[..]));
    }

    #[test]
    fn signal_death_text() {
        let e = GitError::CalledProcess {
            returncode: -9,
            cmd: vec!["x".into()],
            stdout: vec![],
            stderr: vec![],
        };
        assert_eq!(
            e.to_string(),
            "Command '['x']' died with <Signals.SIGKILL: 9>."
        );
        let e = GitError::CalledProcess {
            returncode: -60,
            cmd: vec![],
            stdout: vec![],
            stderr: vec![],
        };
        assert_eq!(e.to_string(), "Command '[]' died with unknown signal 60.");
    }

    #[test]
    fn spawn_errors_name_cwd_or_git() {
        let missing = Path::new("/definitely/not/here");
        let e = probe(&SystemGit, missing, &["status"]).unwrap_err();
        assert_eq!(
            e.to_string(),
            "[Errno 2] No such file or directory: '/definitely/not/here'"
        );
        let e = hardened_run(&SystemGit, &["status"], missing).unwrap_err();
        assert_eq!(
            e.to_string(),
            "[Errno 2] No such file or directory: PosixPath('/definitely/not/here')"
        );
        assert_eq!(e.class_name(), "FileNotFoundError");
    }

    #[test]
    #[should_panic(expected = "no scripted answer")]
    fn fake_panics_when_script_is_empty() {
        let _ = probe(&FakeGit::new(), &cwd(), &["status"]);
    }
}
