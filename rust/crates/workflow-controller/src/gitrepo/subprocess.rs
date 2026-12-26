//! `subprocess.run(argv, capture_output=True, ...)` as `gitrepo.py` calls it: the whole
//! environment given, bytes output, a timeout. `repo_policy.rs` uses it too.
//!
//! `workflow_core::git::SystemGit` is close but not the same: it inherits the environment and,
//! without input, standard input. Its result and error types, with Python's texts, are used here.
//!
//! Two things differ from Python and cannot be matched without `unsafe`: file descriptors that
//! this process inherited without close-on-exec reach the child (Python passes `close_fds=True`),
//! and after a timeout the pipes stay open until the child's own children close them.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use workflow_core::git::{
    GitCommand, GitError, GitOutput, GitRunner, RunFailure, SpawnError, SystemGit, Timeout,
};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::coerced_ctype;

use super::environment::{added, is_kept, Work};
use super::target::{path_for, program_for, trusted};

/// The environment of a child process.
pub type Environment = BTreeMap<OsString, OsString>;

/// `=a=b` is the name `=a` for `std` and an empty name for `os.environ`.
fn as_in_python((name, value): (OsString, OsString)) -> (OsString, OsString) {
    match name.as_bytes().strip_prefix(b"=") {
        Some(rest) => {
            let value = [rest, b"=", value.as_bytes()].concat();
            (OsString::new(), OsString::from_vec(value))
        }
        None => (name, value),
    }
}

/// `dict(os.environ)`: of a name set twice, the first value, and the `LC_CTYPE` that Python sets for
/// itself in the C locale. For what works for the user: the worker, and the commands of a policy.
pub fn inherited_environ() -> Environment {
    let mut found = Environment::new();
    for (name, value) in std::env::vars_os().map(as_in_python) {
        found.entry(name).or_insert(value);
    }
    if let Some(value) = coerced_ctype(|name| found.get(OsStr::new(name))) {
        found.insert(CTYPE.into(), value.into());
    }
    found
}

/// [`inherited_environ`] with the `PATH` of [`search_path`]: for `gh` and the other programs of the
/// host that the Controller itself needs. Git gets [`super::git_environ`].
pub fn environ() -> Environment {
    let mut found = inherited_environ();
    if let Some(path) = trusted(found.get(OsStr::new(PATH)).map(OsString::as_os_str)) {
        found.insert(PATH.into(), path);
    }
    found
}

const PATH: &str = "PATH";
const CTYPE: &str = "LC_CTYPE";

/// [`SystemGit`] with the environment of [`super::git_environ`], for commands that only read.
#[derive(Default)]
pub(crate) struct HostGit(());

impl GitRunner for HostGit {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        let mut cmd = cmd.clone();
        let own = environ();
        // The shared type holds text only; Git has no variable whose name is not UTF-8.
        let names = own.keys().filter(|name| !is_kept(name.as_bytes()));
        let names = names.filter_map(|name| name.to_str().map(str::to_owned));
        cmd.env_remove.extend(names);
        cmd.env_set.splice(0..0, added(Work::Read));
        // What the caller sets comes last and wins.
        for name in [CTYPE, PATH] {
            let value = own.get(OsStr::new(name));
            // The shared type holds text only, so an entry of `PATH` that is not UTF-8 finds nothing.
            if let Some(value) = value.map(|value| value.to_string_lossy()) {
                cmd.env_set.insert(0, (name.to_owned(), value.into_owned()));
            }
        }
        let path = own.get(OsStr::new(PATH));
        let git = SystemGit::with_program(program_for(OsStr::new("git"), path));
        git.run(&cmd).map_err(|failure| match failure {
            RunFailure::Spawn(error) if error.filename_repr.ends_with("/git'") => {
                RunFailure::Spawn(SpawnError {
                    filename_repr: "'git'".to_owned(),
                    ..error
                })
            }
            failure => failure,
        })
    }
}

/// The standard input of a call.
#[derive(Clone, Copy)]
pub(crate) enum Input<'a> {
    /// `stdin=subprocess.DEVNULL`
    Null,
    /// No `stdin` argument: this process's own.
    Inherit,
    /// `input=`
    Data(&'a [u8]),
}

/// One call.
pub(crate) struct Call<'a> {
    pub argv: &'a [OsString],
    pub env: &'a Environment,
    pub cwd: Option<&'a Path>,
    pub input: Input<'a>,
    pub timeout: Timeout,
    /// The program is found as it is for a command of the user: on the whole `PATH` of the child.
    pub is_the_users: bool,
}

/// The text of an argument. A byte that is not UTF-8 shows as U+FFFD (Python: a lone surrogate).
pub(crate) fn shown(arg: &OsStr) -> String {
    arg.to_string_lossy().into_owned()
}

/// Runs the call. The errors are Python's: `OSError` when it cannot start, `TimeoutExpired` after
/// the child was killed and reaped, and `ValueError` before anything starts.
pub(crate) fn run(call: &Call) -> Result<GitOutput, GitError> {
    check(call)?;
    let mut child = spawn(call)?;
    match communicate(&mut child, call) {
        Ok(output) => Ok(output),
        Err(error) => {
            // `process.kill()`, then the `wait()` of `Popen.__exit__`.
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

/// What `_execute_child` refuses: `=` in a variable's name, then a NUL anywhere.
fn check(call: &Call) -> Result<(), GitError> {
    if call.env.keys().any(|name| name.as_bytes().contains(&b'=')) {
        return Err(GitError::Value("illegal environment variable name"));
    }
    let variables = call.env.iter().flat_map(|(name, value)| [name, value]);
    if variables
        .chain(call.argv)
        .any(|text| text.as_bytes().contains(&0))
    {
        return Err(GitError::Value("embedded null byte"));
    }
    Ok(())
}

fn os_error(error: &io::Error, filename: &str) -> GitError {
    GitError::Spawn(SpawnError {
        errno: error.raw_os_error().unwrap_or(SpawnError::ENOENT),
        filename_repr: filename.to_owned(),
    })
}

/// The paths `Popen` tries: the name as given when it holds a `/`, else one for each entry of the
/// child's own `PATH` (`os.get_exec_path(env)`), where an empty entry is the current directory.
fn candidates(call: &Call) -> Vec<PathBuf> {
    let name = &call.argv[0];
    if name.as_bytes().contains(&b'/') {
        return vec![PathBuf::from(name)];
    }
    let mut path = call.env.get(OsStr::new(PATH)).cloned();
    if !call.is_the_users {
        path = path_for(name, path);
    }
    path.as_ref()
        .map_or(&b"/bin:/usr/bin"[..], |value| value.as_bytes())
        .split(|byte| *byte == b':')
        .map(|entry| {
            let mut full = if entry.is_empty() {
                b".".to_vec()
            } else {
                entry.to_vec()
            };
            full.push(b'/');
            full.extend_from_slice(name.as_bytes());
            PathBuf::from(OsString::from_vec(full))
        })
        .collect()
}

/// Starts the child as `_posixsubprocess.fork_exec` does: a missing file moves on to the next
/// candidate, and so does any other failure, but the first of those is the one reported.
fn spawn(call: &Call) -> Result<Child, GitError> {
    let filename = py_repr_str(&shown(&call.argv[0]));
    let mut reported: Option<io::Error> = None;
    let mut last = io::Error::from_raw_os_error(SpawnError::ENOENT);
    for candidate in candidates(call) {
        let mut command = Command::new(candidate);
        command
            .arg0(&call.argv[0])
            .args(&call.argv[1..])
            .env_clear()
            .envs(call.env)
            .stdin(match call.input {
                Input::Null => Stdio::null(),
                Input::Inherit => Stdio::inherit(),
                Input::Data(_) => Stdio::piped(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = call.cwd {
            command.current_dir(cwd);
        }
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error) => match error.raw_os_error() {
                // EAGAIN, ENOMEM, ENFILE, EMFILE: the pipes or the fork, so no file is named.
                Some(11 | 12 | 23 | 24) => return Err(os_error(&error, "")),
                Some(SpawnError::ENOENT | SpawnError::ENOTDIR) => last = error,
                _ => {
                    reported.get_or_insert(error);
                }
            },
        }
    }
    Err(os_error(&reported.unwrap_or(last), &filename))
}

/// What a pipe's thread reports when it is done.
enum Done {
    Input,
    Output(Vec<u8>),
    Error(Vec<u8>),
}

fn read_all(
    mut pipe: impl Read + Send + 'static,
    done: Sender<io::Result<Done>>,
    wrap: fn(Vec<u8>) -> Done,
) {
    std::thread::spawn(move || {
        let mut data = Vec::new();
        let result = pipe.read_to_end(&mut data).map(|_| wrap(data));
        let _ = done.send(result);
    });
}

/// `Popen.communicate(input, timeout)`: the pipes first, then the exit, under one deadline.
fn communicate(child: &mut Child, call: &Call) -> Result<GitOutput, GitError> {
    let deadline = deadline(call.timeout);
    let (sender, receiver) = channel();
    let mut open = 0;
    if let (Some(mut pipe), Input::Data(input)) = (child.stdin.take(), call.input) {
        let (input, sender) = (input.to_vec(), sender.clone());
        open += 1;
        std::thread::spawn(move || {
            // A child that does not read all of it closes the pipe; Python ignores EPIPE too.
            let _ = pipe.write_all(&input);
            drop(pipe);
            let _ = sender.send(Ok(Done::Input));
        });
    }
    if let Some(pipe) = child.stdout.take() {
        open += 1;
        read_all(pipe, sender.clone(), Done::Output);
    }
    if let Some(pipe) = child.stderr.take() {
        open += 1;
        read_all(pipe, sender.clone(), Done::Error);
    }
    drop(sender);

    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for _ in 0..open {
        let done = receiver
            .recv_timeout(remaining(deadline))
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => expired(call),
                // Only a panic in a pipe's thread: never report the output as complete.
                RecvTimeoutError::Disconnected => GitError::Spawn(SpawnError {
                    errno: 5,
                    filename_repr: String::new(),
                }),
            })?;
        match done.map_err(|error| os_error(&error, ""))? {
            Done::Input => {}
            Done::Output(data) => stdout = data,
            Done::Error(data) => stderr = data,
        }
    }
    Ok(GitOutput {
        status: returncode(wait(child, deadline, call)?),
        stdout,
        stderr,
    })
}

/// `Popen.wait(timeout)`, with its polling interval.
fn wait(child: &mut Child, deadline: Instant, call: &Call) -> Result<ExitStatus, GitError> {
    let mut delay = Duration::from_micros(500);
    loop {
        if let Some(status) = child.try_wait().map_err(|error| os_error(&error, ""))? {
            return Ok(status);
        }
        let left = remaining(deadline);
        if left.is_zero() {
            return Err(expired(call));
        }
        std::thread::sleep(delay.min(left));
        delay = (delay * 2).min(Duration::from_millis(50));
    }
}

/// The exit status, or `-N` when signal N ended the child.
fn returncode(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(1))
}

/// When the timeout ends. One too long for the clock ends after a century.
fn deadline(timeout: Timeout) -> Instant {
    const CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 3600);
    let length = match timeout {
        Timeout::Int(seconds) => Duration::from_secs(seconds),
        Timeout::Float(seconds) if seconds <= 0.0 => Duration::ZERO,
        Timeout::Float(seconds) => Duration::try_from_secs_f64(seconds).unwrap_or(CENTURY),
    };
    Instant::now() + length.min(CENTURY)
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn expired(call: &Call) -> GitError {
    GitError::Timeout {
        cmd: call.argv.iter().map(|arg| shown(arg)).collect(),
        timeout: call.timeout,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_begins_with_an_equals_sign_is_empty() {
        let made = |name: &str, value: &str| {
            let (name, value) = as_in_python((name.into(), value.into()));
            [name, value].map(|text| text.into_string().unwrap())
        };
        assert_eq!(made("=a", "b"), ["", "a=b"]);
        assert_eq!(made("a", "=b"), ["a", "=b"]);
    }
}
