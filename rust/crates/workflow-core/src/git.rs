//! The git seam: how the Workflow runs `git`, reproduced from the frozen
//! Python (see `docs/GIT_INVOCATION.md` for the inventory with file:line).
//!
//! The seam builds exactly:
//!
//! * argv = `git` + the pattern's prefix + the caller's arguments;
//! * environment = the inherited environment without the variables that
//!   [`git_environment::dropped`] names, minus `env_remove`, plus `env_set`;
//! * stdin inherited when the caller gives no input, a pipe otherwise.
//!
//! Text-mode calls assume the UTF-8 locale Python runs in here (PEP 538/540
//! make the locale encoding UTF-8 for the C/POSIX locale; other locales are
//! outside the parity domain).
//!
//! Scope: the seam only (D-002 step 4a). Trailer parsing, commit checks and
//! the Workflow-level exceptions built on top (`AmbiguousBaseError`,
//! `LifecycleStateUnreadableError`, ...) are step 4b.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::git_environment;
use crate::programs::{HostPrograms, Unresolved};
use crate::pyfmt::{
    decode_text_mode, decode_utf8_strict, py_repr_bytes, py_repr_list, py_repr_str, py_strip,
    Utf8DecodeError,
};

/// `workflow_fingerprint.CONFLICTING_PATHSPEC_ENV` (workflow_fingerprint.py:720).
pub const CONFLICTING_PATHSPEC_ENV: [&str; 3] = [
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// How Python spelled the working directory: `str` (`_git_probe` passes
/// `str(cwd)`) or `Path` (everything else). It only matters for the text of
/// a `FileNotFoundError`-family error on a bad directory (`PosixPath('...')`
/// vs `'...'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CwdRepr {
    Str,
    Path,
}

/// The `timeout=` argument, kept as the Python value so `TimeoutExpired`
/// prints it the way Python does (`30` vs `30.0`). Floats are printed with
/// Rust's shortest round-trip form, which equals Python's `repr` for
/// magnitudes in `[1e-4, 1e16)`; call sites use small values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Timeout {
    Int(u64),
    Float(f64),
}

impl Timeout {
    fn duration(self) -> Duration {
        match self {
            Timeout::Int(n) => Duration::from_secs(n),
            Timeout::Float(f) => Duration::from_secs_f64(f.max(0.0)),
        }
    }

    /// `str(timeout)`.
    pub fn py_str(self) -> String {
        match self {
            Timeout::Int(n) => n.to_string(),
            Timeout::Float(f) => format!("{f:?}"),
        }
    }
}

/// One git invocation, fully resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct GitCommand {
    /// Arguments after the program name `git`, including any pattern prefix.
    pub args: Vec<String>,
    /// `cwd=`; `None` inherits the process working directory.
    pub cwd: Option<PathBuf>,
    pub cwd_repr: CwdRepr,
    /// Variables removed from the inherited environment.
    pub env_remove: Vec<String>,
    /// Variables set after the removals.
    pub env_set: Vec<(String, String)>,
    /// Bytes for stdin; `None` leaves stdin inherited (Python passes no `input`).
    pub stdin: Option<Vec<u8>>,
    /// `timeout=`.
    pub timeout: Option<Timeout>,
}

impl GitCommand {
    /// The full argv, `git` first.
    pub fn argv(&self) -> Vec<String> {
        std::iter::once("git".to_string())
            .chain(self.args.iter().cloned())
            .collect()
    }

    /// The environment the child sees, given the inherited one.
    pub fn resolve_env(&self, base: &BTreeMap<OsString, OsString>) -> BTreeMap<OsString, OsString> {
        let mut env = base.clone();
        for k in &self.env_remove {
            env.remove(&OsString::from(k));
        }
        for (k, v) in &self.env_set {
            env.insert(k.into(), v.into());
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
    pub const ENAMETOOLONG: i32 = 36;

    /// The Python class for the errno: `OSError(errno, ...)` picks the subclass CPython maps it to
    /// (`FileNotFoundError`, `PermissionError`, `NotADirectoryError`, `BlockingIOError`, ...), and
    /// plain `OSError` for any other errno (`ENAMETOOLONG`, `ELOOP`, `ENOEXEC`, `E2BIG`, ...).
    pub fn class_name(&self) -> &'static str {
        crate::pyfmt::os::oserror_class(self.errno)
    }
}

impl std::fmt::Display for SpawnError {
    /// Parent-side resource failures have no filename; child-side errors name a path.
    /// Errno alone cannot distinguish every child failure from a parent failure.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[Errno {}] {}",
            self.errno,
            crate::pyfmt::os::strerror(self.errno)
        )?;
        if !self.filename_repr.is_empty() {
            write!(f, ": {}", self.filename_repr)?;
        }
        Ok(())
    }
}

/// Why a run produced no output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunFailure {
    Spawn(SpawnError),
    /// `ValueError` before anything starts ([`GitError::Value`]).
    Value(&'static str),
    /// The timeout elapsed and the child was killed.
    TimedOut,
}

impl From<Unresolved> for RunFailure {
    fn from(error: Unresolved) -> Self {
        match error {
            Unresolved::NoWorkingDirectory(error) => RunFailure::Spawn(error),
            Unresolved::Nul(text) => RunFailure::Value(text),
        }
    }
}

/// Runs one git command. The only thing tests replace.
pub trait GitRunner {
    /// Refuses first what `subprocess.run` refuses before it starts anything.
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure>;

    /// [`GitRunner::run`] for the repository at `root`, when `cmd` runs in a folder elsewhere.
    fn run_for(&self, root: &Path, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        let _ = root;
        self.run(cmd)
    }
}

/// `git` for calls that belong to the repository at `root` and run in a folder elsewhere.
pub struct GitFor<'a> {
    pub git: &'a dyn GitRunner,
    pub root: &'a Path,
}

impl GitRunner for GitFor<'_> {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        self.git.run_for(self.root, cmd)
    }
}

/// Runs the real `git` found on `PATH` outside the repository that the command works on
/// ([`crate::programs`]), or another program, without the variables of the caller that
/// [`git_environment::dropped`] names. A bare name is looked up the way CPython's
/// `subprocess` does it (`spawn_with_path_walk`), not by `Command`.
#[derive(Debug, Default, Clone)]
pub struct SystemGit {
    program: Option<PathBuf>,
    path: SearchPath,
    /// The folder is one of a shell script ([`SystemGit::as_a_shell`]).
    is_shell: bool,
}

/// The `PATH` of a [`SystemGit`]. With [`SearchPath::AsGiven`] every variable of the caller stays.
#[derive(Debug, Default, Clone)]
enum SearchPath {
    /// The folders outside the repository that holds the working directory of the call.
    #[default]
    OutsideWorkingDirectory,
    /// The folders outside the repository that holds this path.
    Outside(PathBuf),
    /// The same, for a call in a temporary folder that was made for the repository. It has an index of its
    /// own, so it does not get the caller's.
    OutsideFrom(PathBuf),
    /// As the call gives it.
    AsGiven,
}

impl SystemGit {
    /// `program` with the environment that the call gives it.
    pub fn with_program(program: impl Into<PathBuf>) -> Self {
        SystemGit {
            program: Some(program.into()),
            path: SearchPath::AsGiven,
            is_shell: false,
        }
    }

    /// `git` as a shell script starts it: also in a folder that cannot be resolved, where Git itself
    /// says what is wrong.
    pub fn as_a_shell() -> Self {
        SystemGit {
            is_shell: true,
            ..SystemGit::default()
        }
    }

    /// `program` as a program of the host, for the repository that holds `place`.
    pub fn host_program(program: impl Into<PathBuf>, place: &Path) -> Self {
        SystemGit {
            program: Some(program.into()),
            path: SearchPath::Outside(place.to_owned()),
            is_shell: false,
        }
    }

    /// The `PATH` to set for the child, and the one to look `program` up on.
    fn paths(
        &self,
        program: &Path,
        cmd: &GitCommand,
    ) -> Result<(Option<OsString>, Option<OsString>), Unresolved> {
        let own = own_path(cmd);
        let place = match &self.path {
            SearchPath::AsGiven => return Ok((None, own)),
            SearchPath::Outside(place) | SearchPath::OutsideFrom(place) => place,
            SearchPath::OutsideWorkingDirectory => cmd.cwd.as_deref().unwrap_or(Path::new(".")),
        };
        let programs = if self.is_shell {
            HostPrograms::of_shell(place)
        } else {
            HostPrograms::of(place)?
        };
        let search = programs.path_for(program.as_os_str(), own.as_deref());
        let child = programs.path(own.as_deref());
        Ok((child.filter(|child| Some(child) != own.as_ref()), search))
    }
}

impl GitRunner for SystemGit {
    fn run_for(&self, root: &Path, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        let mut git = self.clone();
        if let SearchPath::OutsideWorkingDirectory = git.path {
            git.path = SearchPath::OutsideFrom(root.to_owned());
        }
        git.run(cmd)
    }

    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        self.run_with(cmd, &start_thread)
    }
}

impl SystemGit {
    /// [`GitRunner::run`] with the threads for the pipes made by `start`.
    pub(crate) fn run_with(
        &self,
        cmd: &GitCommand,
        start: &dyn Fn(Job) -> std::io::Result<JoinHandle<()>>,
    ) -> Result<GitOutput, RunFailure> {
        let program = self.program.as_deref().unwrap_or(Path::new("git"));
        let (child_path, search_path) = self.paths(program, cmd)?;
        precheck(cmd)?;
        let place = cmd.cwd.as_deref().unwrap_or(Path::new("."));
        let dropped = match self.path {
            SearchPath::AsGiven => Vec::new(),
            SearchPath::OutsideFrom(_) => git_environment::dropped_everywhere(),
            _ => git_environment::dropped(place),
        };
        let build = |candidate: &Path| {
            let mut c = Command::new(candidate);
            // argv[0] stays the name the caller gave, as `subprocess` keeps it.
            c.arg0(program);
            c.args(&cmd.args);
            if let Some(cwd) = &cmd.cwd {
                c.current_dir(cwd);
            }
            for k in &dropped {
                c.env_remove(k);
            }
            for k in &cmd.env_remove {
                c.env_remove(k);
            }
            for (k, v) in &cmd.env_set {
                c.env(k, v);
            }
            if let Some(path) = &child_path {
                c.env("PATH", path);
            }
            c.stdout(Stdio::piped()).stderr(Stdio::piped());
            c.stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::inherit()
            });
            c
        };
        let refused = |e: std::io::Error| spawn_error(program, cmd, &e);
        let writer = cmd.stdin.clone().map(|data| {
            PipeThread::new(start, move |mut stdin: ChildStdin| {
                // A child that exits early closes the pipe; Python ignores EPIPE too.
                let _ = stdin.write_all(&data);
            })
        });
        let writer = writer.transpose().map_err(refused)?;
        let out_t = PipeThread::new(start, read_all::<ChildStdout>).map_err(refused)?;
        let err_t = PipeThread::new(start, read_all::<ChildStderr>).map_err(refused)?;
        let mut child = spawn_with_path_walk(program, search_path, cmd, build)?;
        if let Some(w) = &writer {
            w.send(child.stdin.take().expect("piped stdin"));
        }
        out_t.send(child.stdout.take().expect("piped stdout"));
        err_t.send(child.stderr.take().expect("piped stderr"));
        let deadline = cmd.timeout.map(|t| Instant::now() + t.duration());
        let status = loop {
            match child.try_wait() {
                Ok(Some(s))
                    if deadline.is_none()
                        || (out_t.is_finished()
                            && err_t.is_finished()
                            && writer.as_ref().is_none_or(PipeThread::is_finished)) =>
                {
                    break s;
                }
                Ok(Some(_)) => {}
                Ok(None) => {}
                Err(e) => {
                    let _ = child.wait();
                    return Err(spawn_error(program, cmd, &e));
                }
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                // Python kills and waits for the process, not for the pipes;
                // the reader threads are left to finish on their own.
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunFailure::TimedOut);
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        if let Some(w) = writer {
            let _ = w.join();
        }
        use std::os::unix::process::ExitStatusExt;
        let code = match (status.code(), status.signal()) {
            (Some(code), _) => code,
            (None, Some(sig)) => -sig,
            (None, None) => -1,
        };
        if code == 128 && matches!(self.path, SearchPath::OutsideWorkingDirectory) {
            git_environment::failed_in(place, &dropped);
        }
        Ok(GitOutput {
            status: code,
            stdout: out_t.join().unwrap_or_default(),
            stderr: err_t.join().unwrap_or_default(),
        })
    }
}

pub(crate) type Job = Box<dyn FnOnce() + Send>;

/// Starts a thread, or says why there is none.
pub(crate) fn start_thread(job: Job) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new().spawn(job)
}

/// A thread for one pipe of a child, made before the child starts, so that a child never runs
/// without it: when the system refuses the thread, nothing was started. It waits for its pipe, and
/// ends when none comes because the child could not start.
pub(crate) struct PipeThread<P, T> {
    pipe: Sender<P>,
    result: Receiver<T>,
    thread: JoinHandle<()>,
}

impl<P: Send + 'static, T: Send + 'static> PipeThread<P, T> {
    pub(crate) fn new(
        start: &dyn Fn(Job) -> std::io::Result<JoinHandle<()>>,
        work: impl FnOnce(P) -> T + Send + 'static,
    ) -> std::io::Result<Self> {
        let (pipe, taken) = channel();
        let (done, result) = channel();
        let thread = start(Box::new(move || {
            if let Ok(pipe) = taken.recv() {
                let _ = done.send(work(pipe));
            }
        }))?;
        Ok(PipeThread {
            pipe,
            result,
            thread,
        })
    }

    /// Hand the pipe over.
    pub(crate) fn send(&self, pipe: P) {
        let _ = self.pipe.send(pipe);
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Wait for the end of the work; `None` when the thread got no pipe or panicked.
    pub(crate) fn join(self) -> Option<T> {
        self.result.recv().ok()
    }
}

pub(crate) fn read_all<P: Read>(mut pipe: P) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = pipe.read_to_end(&mut buf);
    buf
}

/// The `PATH` in the child's environment: the one the caller sets, else the inherited one.
fn own_path(cmd: &GitCommand) -> Option<OsString> {
    if let Some((_, v)) = cmd.env_set.iter().rev().find(|(k, _)| k == "PATH") {
        Some(OsString::from(v.clone()))
    } else if cmd.env_remove.iter().any(|k| k == "PATH") {
        None
    } else {
        std::env::var_os("PATH")
    }
}

/// The directories CPython's `os.get_exec_path(env)` returns for a `PATH`, or `os.defpath`
/// without one; an empty entry stays empty (the current directory).
fn exec_path(path: Option<OsString>) -> Vec<Vec<u8>> {
    let raw = path.map_or_else(|| b"/bin:/usr/bin".to_vec(), OsStringExt::into_vec);
    raw.split(|b| *b == b':').map(<[u8]>::to_vec).collect()
}

/// Starts the child the way `subprocess.Popen` does. A name with a `/` is run
/// as given. A bare name is tried against each `PATH` entry in order; as in
/// `_posixsubprocess.fork_exec`, ENOENT and ENOTDIR move on to the next entry,
/// any other errno is remembered (the first one) and the walk goes on, and
/// when every entry fails the first remembered errno is reported (else the
/// last entry's ENOENT or ENOTDIR). The error text names `program`.
fn spawn_with_path_walk(
    program: &Path,
    path: Option<OsString>,
    cmd: &GitCommand,
    build: impl Fn(&Path) -> Command,
) -> Result<std::process::Child, RunFailure> {
    let fail = |errno: i32| spawn_error(program, cmd, &std::io::Error::from_raw_os_error(errno));
    if program.as_os_str().as_bytes().contains(&b'/') {
        return build(program)
            .spawn()
            .map_err(|e| spawn_error(program, cmd, &e));
    }
    let mut first_other: Option<i32> = None;
    let mut last = SpawnError::ENOENT;
    for dir in exec_path(path) {
        let mut joined = dir;
        if joined.is_empty() {
            joined.extend_from_slice(b".");
        }
        joined.push(b'/');
        joined.extend_from_slice(program.as_os_str().as_bytes());
        let candidate = PathBuf::from(OsString::from_vec(joined));
        match build(&candidate).spawn() {
            Ok(child) => return Ok(child),
            Err(e) => {
                let errno = e.raw_os_error().unwrap_or(SpawnError::ENOENT);
                // Parent-side resource errors end the attempt (git.rs, spawn_error).
                if matches!(errno, 11 | 12 | 23 | 24) {
                    return Err(spawn_error(program, cmd, &e));
                }
                if let Some(cwd) = &cmd.cwd {
                    // A failing chdir is the same for every entry and is reported as such.
                    if std::fs::metadata(cwd.join(".")).is_err() {
                        return Err(spawn_error(program, cmd, &e));
                    }
                }
                last = errno;
                if errno != SpawnError::ENOENT && errno != SpawnError::ENOTDIR {
                    first_other.get_or_insert(errno);
                }
            }
        }
    }
    Err(fail(first_other.unwrap_or(last)))
}

/// Mirrors `subprocess`: a failing `chdir` (missing, not a directory, no
/// search permission; `stat("<cwd>/.")` fails exactly when `chdir` would)
/// reports the directory, a failing `exec` reports the program.
pub(crate) fn spawn_error(program: &Path, cmd: &GitCommand, e: &std::io::Error) -> RunFailure {
    let errno = e.raw_os_error().unwrap_or(SpawnError::ENOENT);
    // These resource errors commonly arise in pipe/fork, before the child exists.
    // The same errno can also arise in exec, which remains a registered divergence.
    if matches!(errno, 11 | 12 | 23 | 24) {
        return RunFailure::Spawn(SpawnError {
            errno,
            filename_repr: String::new(),
        });
    }
    if let Some(cwd) = &cmd.cwd {
        if let Err(dir_err) = std::fs::metadata(cwd.join(".")) {
            let lossy = py_repr_str(&cwd.to_string_lossy());
            let repr = match cmd.cwd_repr {
                CwdRepr::Str => lossy,
                CwdRepr::Path => format!("PosixPath({lossy})"),
            };
            return RunFailure::Spawn(SpawnError {
                errno: dir_err.raw_os_error().unwrap_or(SpawnError::ENOENT),
                filename_repr: repr,
            });
        }
    }
    RunFailure::Spawn(SpawnError {
        errno: e.raw_os_error().unwrap_or(SpawnError::ENOENT),
        filename_repr: py_repr_str(&program.to_string_lossy()),
    })
}

/// Records every call and answers from a script, for unit tests.
#[derive(Debug, Default)]
pub struct FakeGit {
    calls: Mutex<Vec<GitCommand>>,
    script: Mutex<std::collections::VecDeque<Result<GitOutput, RunFailure>>>,
}

impl FakeGit {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the next answer.
    pub fn push(&self, answer: Result<GitOutput, RunFailure>) -> &Self {
        self.script.lock().unwrap().push_back(answer);
        self
    }

    /// Every command run so far, in order.
    pub fn calls(&self) -> Vec<GitCommand> {
        self.calls.lock().unwrap().clone()
    }
}

impl GitRunner for FakeGit {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        precheck(cmd)?;
        self.calls.lock().unwrap().push(cmd.clone());
        self.script
            .lock()
            .unwrap()
            .pop_front()
            .expect("FakeGit: no scripted answer left for this call")
    }
}

/// Captured output in the representation Python's exception holds: `str`
/// (decoded, newlines translated) for `text=True`, `bytes` otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    Text(String),
    Bytes(Vec<u8>),
}

impl Captured {
    /// `repr`-free rendering of `(value or "").strip()` as an f-string prints
    /// it: text is stripped; bytes print as their `repr` (`b'...'`) unless
    /// empty (falsy, so `""`). This is what `_refusal_detail`
    /// (workflow_protocol.py:433) shows.
    pub fn strip_for_fstring(&self) -> String {
        match self {
            Captured::Text(s) => py_strip(s).to_owned(),
            Captured::Bytes(b) if b.is_empty() => String::new(),
            Captured::Bytes(b) => {
                let ws = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
                let start = b.iter().position(|c| !ws(c)).unwrap_or(b.len());
                let end = b.iter().rposition(|c| !ws(c)).map_or(start, |i| i + 1);
                py_repr_bytes(&b[start..end])
            }
        }
    }
}

/// An error the Python paths raise, with the exception's class and text.
#[derive(Debug, Clone, PartialEq)]
pub enum GitError {
    /// `subprocess.CalledProcessError` (a `check=True` call, or the hardened
    /// helpers, saw a nonzero status). `cmd` is the list Python stored.
    CalledProcess {
        returncode: i32,
        cmd: Vec<String>,
        stdout: Captured,
        stderr: Captured,
        /// True when Python raised it with the output and the error output as positional
        /// arguments (`_hardened_run*`: `CalledProcessError(rc, args, stdout, stderr)`), so they
        /// are in `args` and in `repr(exc)`; false for `check=True`, which passes them by keyword.
        positional_output: bool,
    },
    /// `subprocess.TimeoutExpired`.
    Timeout { cmd: Vec<String>, timeout: Timeout },
    /// `FileNotFoundError` / `NotADirectoryError` / `PermissionError` / `OSError`.
    Spawn(SpawnError),
    /// `UnicodeDecodeError` from a `text=True` call, with the undecoded bytes (the exception's
    /// `object`, which its `repr` shows).
    Decode(Utf8DecodeError, Vec<u8>),
    /// `RuntimeError` with the message text `_pinned_git_diff` builds.
    Runtime(String),
    /// `ValueError` before anything starts: `lstat: embedded null character in path` where the
    /// working directory is resolved first ([`crate::programs::resolved`]), `embedded null byte`
    /// (a NUL in an argument, an environment name or value, or a working directory that is not
    /// resolved) and `illegal environment variable name` (a name with `=`).
    Value(&'static str),
    /// `KeyboardInterrupt`: a Ctrl-C ended the wait for the child, which was then killed.
    Interrupted,
}

impl GitError {
    /// The error `_hardened_run*` raises: its output and error output are positional arguments.
    pub fn raised_positionally(self) -> Self {
        match self {
            GitError::CalledProcess {
                returncode,
                cmd,
                stdout,
                stderr,
                ..
            } => GitError::CalledProcess {
                returncode,
                cmd,
                stdout,
                stderr,
                positional_output: true,
            },
            other => other,
        }
    }

    /// The Python class name (`type(exc).__name__`).
    pub fn class_name(&self) -> &'static str {
        match self {
            GitError::CalledProcess { .. } => "CalledProcessError",
            GitError::Timeout { .. } => "TimeoutExpired",
            GitError::Spawn(e) => e.class_name(),
            GitError::Decode(..) => "UnicodeDecodeError",
            GitError::Runtime(_) => "RuntimeError",
            GitError::Value(_) => "ValueError",
            GitError::Interrupted => "KeyboardInterrupt",
        }
    }
}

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
                    match crate::pytables::SIGNALS.iter().find(|(n, _)| *n == sig) {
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
            GitError::Timeout { cmd, timeout } => write!(
                f,
                "Command '{}' timed out after {} seconds",
                py_repr_list(cmd),
                timeout.py_str()
            ),
            GitError::Spawn(e) => e.fmt(f),
            GitError::Decode(e, _) => e.fmt(f),
            GitError::Runtime(m) => f.write_str(m),
            GitError::Value(m) => f.write_str(m),
            GitError::Interrupted => Ok(()),
        }
    }
}

impl std::error::Error for GitError {}

impl From<Unresolved> for GitError {
    fn from(error: Unresolved) -> Self {
        match error {
            Unresolved::NoWorkingDirectory(error) => GitError::Spawn(error),
            Unresolved::Nul(text) => GitError::Value(text),
        }
    }
}

/// A `subprocess.run(["git", ...], ...)` call, for the call sites outside
/// the two core modules (`workflow_gate_policy`, `workflow_protocol`,
/// `workflow_retention`, `workflow_forge`, `workflow_backlog`; see
/// `docs/GIT_INVOCATION.md`). The seam supports them; the modules are
/// ported later.
#[derive(Debug, Clone)]
pub struct SubprocessCall {
    /// The whole argv, `git` first.
    pub argv: Vec<String>,
    pub cwd: Option<(PathBuf, CwdRepr)>,
    pub env: GitEnv,
    pub input: Option<Vec<u8>>,
    /// `text=True`.
    pub text: bool,
    /// `check=True`.
    pub check: bool,
    pub timeout: Option<Timeout>,
}

/// A finished call: Python's `CompletedProcess`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    pub returncode: i32,
    pub stdout: Captured,
    pub stderr: Captured,
}

/// `subprocess.run` over the seam. Order of effects as CPython: spawn,
/// timeout, then (text mode) decode stdout, decode stderr, then (`check`)
/// the return-code test. The `OSError` is returned as [`GitError::Spawn`];
/// callers that convert it (retention, forge) map it themselves.
pub fn subprocess_run(git: &dyn GitRunner, call: &SubprocessCall) -> Result<Completed, GitError> {
    assert_eq!(
        call.argv.first().map(String::as_str),
        Some("git"),
        "argv must start with git"
    );
    let mut cmd = GitCommand {
        args: call.argv[1..].to_vec(),
        cwd: call.cwd.as_ref().map(|(p, _)| p.clone()),
        cwd_repr: call.cwd.as_ref().map_or(CwdRepr::Path, |(_, r)| *r),
        env_remove: Vec::new(),
        env_set: Vec::new(),
        stdin: call.input.clone(),
        timeout: call.timeout,
    };
    call.env.apply(&mut cmd);
    execute(git, &cmd, call.text, call.check, call.argv.clone())
}

fn execute(
    git: &dyn GitRunner,
    cmd: &GitCommand,
    text: bool,
    check: bool,
    error_cmd: Vec<String>,
) -> Result<Completed, GitError> {
    let out = match git.run(cmd) {
        Ok(o) => o,
        Err(RunFailure::Spawn(e)) => return Err(GitError::Spawn(e)),
        Err(RunFailure::Value(text)) => return Err(GitError::Value(text)),
        Err(RunFailure::TimedOut) => {
            return Err(GitError::Timeout {
                cmd: error_cmd,
                timeout: cmd.timeout.expect("timed out without a timeout"),
            })
        }
    };
    // `communicate()` decodes stdout, then stderr, before `check_returncode`.
    let (stdout, stderr) = if text {
        let o =
            decode_text_mode(&out.stdout).map_err(|e| GitError::Decode(e, out.stdout.clone()))?;
        let e =
            decode_text_mode(&out.stderr).map_err(|e| GitError::Decode(e, out.stderr.clone()))?;
        (Captured::Text(o), Captured::Text(e))
    } else {
        (Captured::Bytes(out.stdout), Captured::Bytes(out.stderr))
    };
    if check && out.status != 0 {
        return Err(GitError::CalledProcess {
            returncode: out.status,
            cmd: error_cmd,
            stdout,
            stderr,
            positional_output: false,
        });
    }
    Ok(Completed {
        returncode: out.status,
        stdout,
        stderr,
    })
}

/// What `subprocess.run` refuses before it runs anything (`_execute_child`, CPython 3.14): an
/// environment name with `=` (`illegal environment variable name`, checked first), then a NUL in
/// the environment, in any argument or in the working directory (`embedded null byte`). The
/// environment the seam builds is the inherited one (no NUL possible) plus `env_set`.
fn precheck(cmd: &GitCommand) -> Result<(), RunFailure> {
    if cmd.env_set.iter().any(|(k, _)| k.contains('=')) {
        return Err(RunFailure::Value("illegal environment variable name"));
    }
    let nul = |s: &str| s.contains('\0');
    let bad = cmd.env_set.iter().any(|(k, v)| nul(k) || nul(v))
        || cmd.args.iter().any(|a| nul(a))
        || cmd
            .cwd
            .as_ref()
            .is_some_and(|c| c.as_os_str().as_encoded_bytes().contains(&0));
    if bad {
        return Err(RunFailure::Value("embedded null byte"));
    }
    Ok(())
}

fn command(
    args: Vec<String>,
    cwd: &Path,
    cwd_repr: CwdRepr,
    env: GitEnv,
    stdin: Option<&[u8]>,
) -> GitCommand {
    let mut cmd = GitCommand {
        args,
        cwd: Some(cwd.to_path_buf()),
        cwd_repr,
        env_remove: Vec::new(),
        env_set: Vec::new(),
        stdin: stdin.map(<[u8]>::to_vec),
        timeout: None,
    };
    env.apply(&mut cmd);
    cmd
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

fn into_text(c: Completed) -> String {
    match c.stdout {
        Captured::Text(s) => s,
        Captured::Bytes(_) => unreachable!("text mode"),
    }
}

fn into_bytes(c: Completed) -> Vec<u8> {
    match c.stdout {
        Captured::Bytes(b) => b,
        Captured::Text(_) => unreachable!("bytes mode"),
    }
}

/// `_git_probe(cwd, args)` (workflow_state.py:7979): `git <args>`, cwd passed
/// as `str(cwd)`, no `check`, no text decoding, environment inherited.
pub fn probe(git: &dyn GitRunner, cwd: &Path, args: &[&str]) -> Result<GitOutput, GitError> {
    let cmd = command(owned(args), cwd, CwdRepr::Str, GitEnv::Inherit, None);
    run_unchecked_cmd(git, &cmd)
}

/// `subprocess.run(["git", ...], cwd=..., capture_output=True)` with an
/// optional environment and no `check`, bytes out: the raw call of
/// fingerprint.py:796, 832, 845, 978 and state.py:2321, 6382, 6471 and the
/// like. Text-mode callers use [`subprocess_run`] with `text: true`.
pub fn run_unchecked(
    git: &dyn GitRunner,
    args: &[&str],
    cwd: &Path,
    env: GitEnv,
) -> Result<GitOutput, GitError> {
    let cmd = command(owned(args), cwd, CwdRepr::Path, env, None);
    run_unchecked_cmd(git, &cmd)
}

/// `_hardened_run(args, cwd)` (workflow_state.py:11649): `git
/// --no-replace-objects <args>` with `GIT_NO_REPLACE_OBJECTS=1`, text mode,
/// `CalledProcessError(rc, args, ...)` where `args` excludes `git` and the
/// hardening flag.
pub fn hardened_run(git: &dyn GitRunner, args: &[&str], cwd: &Path) -> Result<String, GitError> {
    let mut full = vec!["--no-replace-objects".to_string()];
    full.extend(owned(args));
    let cmd = command(full, cwd, CwdRepr::Path, GitEnv::NoReplaceObjects, None);
    execute(git, &cmd, true, true, owned(args))
        .map(into_text)
        .map_err(GitError::raised_positionally)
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
    execute(git, &cmd, false, true, owned(args))
        .map(into_bytes)
        .map_err(GitError::raised_positionally)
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
    let cmd = command(split_git(argv), cwd, CwdRepr::Path, env, None);
    execute(git, &cmd, true, true, owned(argv)).map(into_text)
}

/// `_run(argv, cwd, input_bytes=...)` (workflow_fingerprint.py:730-733): with
/// input, no text mode; the result is a strict `.decode()` of stdout.
/// `CalledProcessError` carries `argv` and bytes output.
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
    let bytes = execute(git, &cmd, false, true, owned(argv)).map(into_bytes)?;
    decode_utf8_strict(&bytes).map_err(|e| GitError::Decode(e, bytes.clone()))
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
    execute(git, &cmd, false, true, owned(argv)).map(into_bytes)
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
    let out = run_unchecked_cmd(git, &cmd)?;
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

fn run_unchecked_cmd(git: &dyn GitRunner, cmd: &GitCommand) -> Result<GitOutput, GitError> {
    let done = execute(git, cmd, false, false, Vec::new())?;
    let (Captured::Bytes(stdout), Captured::Bytes(stderr)) = (done.stdout, done.stderr) else {
        unreachable!("bytes mode")
    };
    Ok(GitOutput {
        status: done.returncode,
        stdout,
        stderr,
    })
}

/// The inherited environment, losslessly (names and values are bytes on Linux).
pub fn current_env() -> BTreeMap<OsString, OsString> {
    std::env::vars_os().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cwd() -> PathBuf {
        PathBuf::from("/repo")
    }

    #[test]
    fn nothing_starts_when_a_thread_for_its_pipes_is_refused() {
        let dir = crate::testdir::TestDir::new("git-threads");
        let mut cmd = command(
            vec!["-c".into(), "cat > ran; echo done".into()],
            &dir,
            CwdRepr::Path,
            GitEnv::Inherit,
            Some(b"text"),
        );
        let git = SystemGit::with_program("/bin/sh");
        for allowed in 0..3 {
            let started = std::cell::Cell::new(0);
            let done = git.run_with(&cmd, &|job| {
                if started.replace(started.get() + 1) == allowed {
                    return Err(std::io::Error::from_raw_os_error(11));
                }
                start_thread(job)
            });
            let Err(RunFailure::Spawn(error)) = done else {
                panic!("{allowed}: {done:?}");
            };
            assert_eq!(
                error.to_string(),
                "[Errno 11] Resource temporarily unavailable"
            );
            assert!(!dir.join("ran").exists(), "{allowed}");
        }
        cmd.timeout = Some(Timeout::Int(10));
        assert_eq!(git.run(&cmd).unwrap().stdout, b"done\n");
        assert_eq!(std::fs::read(dir.join("ran")).unwrap(), b"text");
    }

    #[test]
    fn a_nul_or_an_equals_is_refused_before_anything_runs() {
        // CPython 3.14.10: ValueError texts of subprocess.run, raised before the fork
        let g = FakeGit::new();
        let e = probe(&g, &cwd(), &["show", "a\0b"]).unwrap_err();
        assert_eq!(e.class_name(), "ValueError");
        assert_eq!(e.to_string(), "embedded null byte");
        let e = probe(&g, Path::new("/re\0po"), &["show"]).unwrap_err();
        assert_eq!(e.to_string(), "embedded null byte");
        let mut cmd = command(
            vec!["x".into()],
            &cwd(),
            CwdRepr::Path,
            GitEnv::Inherit,
            None,
        );
        cmd.env_set.push(("A=B".into(), "1".into()));
        cmd.args.push("\0".into());
        assert_eq!(
            execute(&g, &cmd, true, true, vec![])
                .unwrap_err()
                .to_string(),
            "illegal environment variable name"
        );
        cmd.env_set = vec![("A".into(), "1\0".into())];
        assert_eq!(
            execute(&g, &cmd, true, true, vec![])
                .unwrap_err()
                .to_string(),
            "embedded null byte"
        );
        assert!(g.calls().is_empty());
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
        assert!(
            c.env_remove.is_empty()
                && c.env_set.is_empty()
                && c.stdin.is_none()
                && c.timeout.is_none()
        );
    }

    #[test]
    fn hardened_adds_flag_and_env_and_reports_short_cmd() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput::failed(128, b"fatal\n")));
        let e = hardened_run(&g, &["cat-file", "blob", "abc"], &cwd()).unwrap_err();
        assert_eq!(e.class_name(), "CalledProcessError");
        assert!(matches!(
            e,
            GitError::CalledProcess {
                positional_output: true,
                ..
            }
        ));
        g.push(Ok(GitOutput::failed(128, b"fatal\n")));
        let b = hardened_run_bytes(&g, &["cat-file", "blob", "abc"], &cwd()).unwrap_err();
        assert!(matches!(
            b,
            GitError::CalledProcess {
                positional_output: true,
                ..
            }
        ));
        g.push(Ok(GitOutput::failed(128, b"fatal\n")));
        let r = run_text(&g, &["git", "show", "x"], &cwd(), GitEnv::Inherit).unwrap_err();
        assert!(matches!(
            r,
            GitError::CalledProcess {
                positional_output: false,
                ..
            }
        ));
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
        g.push(Ok(GitOutput::ok(b"a\r\nb\n\r\n")));
        let text = hardened_run(&g, &["show", "x"], &cwd()).unwrap();
        assert_eq!(text, "a\nb\n\n");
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
            base.insert(OsString::from(k), OsString::from("1"));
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
        g.push(Ok(GitOutput::ok(b"dead\xff\n")));
        let e = run_with_input(&g, &["git", "hash-object"], &cwd(), b"").unwrap_err();
        assert_eq!(e.class_name(), "UnicodeDecodeError");
    }

    /// `returncode not in (0, 1) or (returncode == 1 and not stdout)` is a failure.
    #[test]
    fn a_pinned_diff_exits_with_0_or_with_1_and_a_difference() {
        for (status, stdout, fails) in [
            (0, "", false),
            (0, "diff", false),
            (1, "diff", false),
            (1, "", true),
            (2, "diff", true),
            (128, "diff", true),
            (-9, "diff", true),
        ] {
            let g = FakeGit::new();
            g.push(Ok(GitOutput {
                status,
                stdout: stdout.into(),
                stderr: b" wh\xff \n".to_vec(),
            }));
            match pinned_git_diff(&g, &["c"], &cwd(), ("a/", "b/")) {
                Ok(diff) => assert_eq!((diff, fails), (stdout.into(), false), "{status}"),
                Err(e) => {
                    let text = format!("git diff failed ({status}): wh\u{fffd}");
                    assert_eq!((e.to_string(), fails), (text, true));
                }
            }
        }
    }

    /// More than a pipe holds, on both pipes at once.
    #[test]
    fn a_long_output_is_read_to_its_end() {
        let script = "head -c 3000000 /dev/zero; head -c 3000001 /dev/zero >&2";
        let mut cmd = command(
            vec!["-c".into(), script.into()],
            Path::new("/"),
            CwdRepr::Path,
            GitEnv::Inherit,
            None,
        );
        for timeout in [None, Some(Timeout::Int(60))] {
            cmd.timeout = timeout;
            let out = SystemGit::with_program("/bin/sh").run(&cmd).unwrap();
            let lengths = (out.status, out.stdout.len(), out.stderr.len());
            assert_eq!(lengths, (0, 3_000_000, 3_000_001));
        }
    }

    #[test]
    fn signal_death_text() {
        let e = GitError::CalledProcess {
            returncode: -9,
            cmd: vec!["x".into()],
            stdout: Captured::Bytes(vec![]),
            stderr: Captured::Bytes(vec![]),
            positional_output: false,
        };
        assert_eq!(
            e.to_string(),
            "Command '['x']' died with <Signals.SIGKILL: 9>."
        );
        let e = GitError::CalledProcess {
            returncode: -60,
            cmd: vec![],
            stdout: Captured::Bytes(vec![]),
            stderr: Captured::Bytes(vec![]),
            positional_output: false,
        };
        assert_eq!(e.to_string(), "Command '[]' died with unknown signal 60.");
        let e = GitError::CalledProcess {
            returncode: -34,
            cmd: vec![],
            stdout: Captured::Bytes(vec![]),
            stderr: Captured::Bytes(vec![]),
            positional_output: false,
        };
        assert_eq!(
            e.to_string(),
            "Command '[]' died with <Signals.SIGRTMIN: 34>."
        );
    }

    #[test]
    fn parent_resource_failure_has_no_filename() {
        let cmd = GitCommand {
            args: vec![],
            cwd: None,
            cwd_repr: CwdRepr::Str,
            env_remove: vec![],
            env_set: vec![],
            stdin: None,
            timeout: None,
        };
        for (errno, class, message) in [
            (11, "BlockingIOError", "Resource temporarily unavailable"),
            (12, "OSError", "Cannot allocate memory"),
            (23, "OSError", "Too many open files in system"),
            (24, "OSError", "Too many open files"),
        ] {
            let RunFailure::Spawn(error) = spawn_error(
                Path::new("git"),
                &cmd,
                &std::io::Error::from_raw_os_error(errno),
            ) else {
                panic!("expected spawn error")
            };
            assert_eq!(error.class_name(), class);
            assert_eq!(error.to_string(), format!("[Errno {errno}] {message}"));
        }
    }

    #[test]
    fn spawn_errors_name_cwd_or_git() {
        let missing = Path::new("/definitely/not/here");
        let e = probe(&SystemGit::default(), missing, &["status"]).unwrap_err();
        assert_eq!(
            e.to_string(),
            "[Errno 2] No such file or directory: '/definitely/not/here'"
        );
        let e = hardened_run(&SystemGit::default(), &["status"], missing).unwrap_err();
        assert_eq!(
            e.to_string(),
            "[Errno 2] No such file or directory: PosixPath('/definitely/not/here')"
        );
        assert_eq!(e.class_name(), "FileNotFoundError");
    }

    /// Every errno of a failing child `exec` gets CPython's class and `os.strerror` text
    /// when a filename is supplied. Parent-side resource errors omit the filename.
    #[test]
    fn spawn_errors_have_cpython_class_and_strerror() {
        let cases: &[(i32, &str, &str)] = &[
            (1, "PermissionError", "Operation not permitted"),
            (2, "FileNotFoundError", "No such file or directory"),
            (5, "OSError", "Input/output error"),
            (7, "OSError", "Argument list too long"),
            (8, "OSError", "Exec format error"),
            (11, "BlockingIOError", "Resource temporarily unavailable"),
            (12, "OSError", "Cannot allocate memory"),
            (13, "PermissionError", "Permission denied"),
            (20, "NotADirectoryError", "Not a directory"),
            (21, "IsADirectoryError", "Is a directory"),
            (22, "OSError", "Invalid argument"),
            (23, "OSError", "Too many open files in system"),
            (24, "OSError", "Too many open files"),
            (26, "OSError", "Text file busy"),
            (36, "OSError", "File name too long"),
            (40, "OSError", "Too many levels of symbolic links"),
            (80, "OSError", "Accessing a corrupted shared library"),
        ];
        for (errno, class, text) in cases {
            let e = SpawnError {
                errno: *errno,
                filename_repr: "'git'".into(),
            };
            assert_eq!(e.class_name(), *class, "errno {errno}");
            assert_eq!(e.to_string(), format!("[Errno {errno}] {text}: 'git'"));
        }
    }

    /// `subprocess.run([...], cwd=<name over 255 bytes>)` raises
    /// `OSError: [Errno 36] File name too long: '<cwd>'`; a symlink loop is errno 40.
    #[test]
    fn spawn_errors_for_a_long_or_looping_cwd() {
        let long = format!("/{}", "a".repeat(300));
        let e = probe(&SystemGit::default(), Path::new(&long), &["status"]).unwrap_err();
        assert_eq!(e.class_name(), "OSError");
        assert_eq!(
            e.to_string(),
            format!("[Errno 36] File name too long: '{long}'")
        );
        let dir = crate::testdir::TestDir::new("git-spawn-loop");
        let a = dir.join("loopA");
        let b = dir.join("loopB");
        std::os::unix::fs::symlink(&b, &a).unwrap();
        std::os::unix::fs::symlink(&a, &b).unwrap();
        let e = probe(&SystemGit::default(), &a, &["status"]).unwrap_err();
        assert_eq!(e.class_name(), "OSError");
        assert_eq!(
            e.to_string(),
            format!(
                "[Errno 40] Too many levels of symbolic links: '{}'",
                a.display()
            )
        );
    }

    #[test]
    #[should_panic(expected = "no scripted answer")]
    fn fake_panics_when_script_is_empty() {
        let _ = probe(&FakeGit::new(), &cwd(), &["status"]);
    }

    #[test]
    fn stderr_accessor_renders_text_and_bytes_the_python_way() {
        assert_eq!(
            Captured::Text("  boom\n".into()).strip_for_fstring(),
            "boom"
        );
        assert_eq!(
            Captured::Bytes(b" boom\n".to_vec()).strip_for_fstring(),
            "b'boom'"
        );
        assert_eq!(Captured::Bytes(vec![]).strip_for_fstring(), "");
        assert_eq!(Captured::Text(String::new()).strip_for_fstring(), "");
    }

    #[test]
    fn called_process_keeps_output_per_mode() {
        let g = FakeGit::new();
        g.push(Ok(GitOutput {
            status: 2,
            stdout: b"a\r\n".to_vec(),
            stderr: b"e\r\n".to_vec(),
        }));
        let e = hardened_run(&g, &["x"], &cwd()).unwrap_err();
        let GitError::CalledProcess { stdout, stderr, .. } = e else {
            panic!()
        };
        assert_eq!(stdout, Captured::Text("a\n".into()));
        assert_eq!(stderr, Captured::Text("e\n".into()));
        g.push(Ok(GitOutput {
            status: 2,
            stdout: b"a\r\n".to_vec(),
            stderr: b"e".to_vec(),
        }));
        let e = hardened_run_bytes(&g, &["x"], &cwd()).unwrap_err();
        let GitError::CalledProcess { stdout, .. } = e else {
            panic!()
        };
        assert_eq!(stdout, Captured::Bytes(b"a\r\n".to_vec()));
    }

    #[test]
    fn capture_keeps_timeout_while_a_descendant_holds_the_pipes() {
        let cmd = GitCommand {
            args: vec!["-c".into(), "sleep 1 &".into()],
            cwd: None,
            cwd_repr: CwdRepr::Str,
            env_remove: vec![],
            env_set: vec![],
            stdin: None,
            timeout: Some(Timeout::Float(0.1)),
        };
        assert_eq!(
            SystemGit::with_program("/bin/sh").run(&cmd),
            Err(RunFailure::TimedOut),
        );
    }

    /// As in Python's `subprocess.run`, whose `stdin` is that of the caller unless it is given.
    #[test]
    fn a_program_without_input_shares_ours() {
        const NAME: &str = "git::tests::a_program_without_input_shares_ours";
        const INNER: &str = "WF_TEST_SHARED_INPUT";
        if std::env::var_os(INNER).is_none() {
            let mut own = Command::new(std::env::current_exe().unwrap());
            own.args(["--exact", NAME]).env(INNER, "1");
            let mut own = own.stdin(Stdio::piped()).spawn().unwrap();
            let mut input = own.stdin.take().unwrap();
            input.write_all(b"ours").unwrap();
            drop(input);
            assert!(own.wait().unwrap().success());
            return;
        }
        let mut cmd = GitCommand {
            args: vec!["-c".into(), "cat".into()],
            cwd: None,
            cwd_repr: CwdRepr::Str,
            env_remove: vec![],
            env_set: vec![],
            stdin: Some(vec![]),
            timeout: None,
        };
        // An empty input is an input.
        let out = SystemGit::with_program("/bin/sh").run(&cmd).unwrap();
        assert_eq!(out.stdout, b"");
        cmd.stdin = None;
        let out = SystemGit::with_program("/bin/sh").run(&cmd).unwrap();
        assert_eq!(out.stdout, b"ours");
    }

    #[test]
    fn a_program_that_ran_too_long_is_ended() {
        let name = format!("wf-git-timeout-{}", std::process::id());
        let file = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&file);
        let script = format!("sleep 1; echo late > '{}'", file.display());
        let cmd = GitCommand {
            args: vec!["-c".into(), script],
            cwd: None,
            cwd_repr: CwdRepr::Str,
            env_remove: vec![],
            env_set: vec![],
            stdin: None,
            timeout: Some(Timeout::Float(0.1)),
        };
        let ran = SystemGit::with_program("/bin/sh").run(&cmd);
        assert_eq!(ran, Err(RunFailure::TimedOut));
        std::thread::sleep(Duration::from_secs(2));
        assert!(!file.exists());
    }

    #[test]
    fn the_environment_of_a_call_decides_what_runs() {
        let dir = crate::testdir::TestDir::new("git-environment");
        for name in ["folder/tool", "loop", "shell"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        // Permission denied, too many links, and one that runs.
        std::os::unix::fs::symlink("tool", dir.join("loop/tool")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", dir.join("shell/tool")).unwrap();
        let path = |names: &[&str]| {
            let dirs = names.iter().map(|name| dir.join(name));
            let path = std::env::join_paths(dirs).unwrap();
            ("PATH".to_string(), path.into_string().unwrap())
        };
        let mut cmd = GitCommand {
            args: vec!["-c".into(), "echo $WF_TEST_A".into()],
            cwd: None,
            cwd_repr: CwdRepr::Str,
            env_remove: vec!["WF_TEST_A".into()],
            // The last of two counts, and what is set counts although it is removed.
            env_set: vec![
                path(&["folder"]),
                path(&["folder", "loop", "shell"]),
                ("WF_TEST_A".into(), "set".into()),
            ],
            stdin: None,
            timeout: None,
        };
        let git = SystemGit::with_program("tool");
        assert_eq!(git.run(&cmd).unwrap().stdout, b"set\n");
        // An empty entry is the folder in which the program is started.
        cmd.cwd = Some(dir.join("shell"));
        cmd.env_set = vec![("PATH".into(), String::new())];
        assert_eq!(git.run(&cmd).unwrap().stdout, b"\n");
        for (names, errno) in [
            (["folder", "loop"], 13),
            (["loop", "folder"], 40),
            // An entry that is a file counts only when it is the last one.
            (["shell/tool", "missing"], 2),
            (["missing", "shell/tool"], 20),
        ] {
            cmd.env_set = vec![path(&names)];
            match git.run(&cmd) {
                Err(RunFailure::Spawn(e)) => assert_eq!(e.errno, errno),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn subprocess_run_supports_optional_cwd_and_timeout_text() {
        let g = FakeGit::new();
        g.push(Err(RunFailure::TimedOut));
        let call = SubprocessCall {
            argv: vec!["git".into(), "rev-parse".into(), "--show-toplevel".into()],
            cwd: None,
            env: GitEnv::Inherit,
            input: None,
            text: true,
            check: false,
            timeout: Some(Timeout::Int(30)),
        };
        let e = subprocess_run(&g, &call).unwrap_err();
        assert_eq!(e.class_name(), "TimeoutExpired");
        assert_eq!(
            e.to_string(),
            "Command '['git', 'rev-parse', '--show-toplevel']' timed out after 30 seconds"
        );
        assert!(g.calls()[0].cwd.is_none());
        assert_eq!(Timeout::Float(0.5).py_str(), "0.5");
        assert_eq!(Timeout::Float(30.0).py_str(), "30.0");
    }
}
