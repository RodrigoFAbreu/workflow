//! `subprocess.run(argv, capture_output=True, ...)` as `gitrepo.py` calls it: the whole
//! environment given, bytes output, a timeout. `repo_policy.rs` uses it too.
//!
//! `workflow_core::git::SystemGit` is close but not the same: it inherits the environment and,
//! without input, standard input. Its result and error types, with Python's texts, are used here.
//!
//! One thing differs from Python and cannot be matched without `unsafe`: after a timeout the pipes
//! stay open until the child's own children close them.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use workflow_core::git::{
    CwdRepr, GitCommand, GitError, GitOutput, GitRunner, RunFailure, SpawnError, SystemGit, Timeout,
};
use workflow_core::git_environment::{self, is_kept};
use workflow_core::programs::{repository_folders, resolved};
use workflow_core::pyfmt::py_repr_str;
use workflow_core::sys_access::interrupt_flag;
use workflow_platform::process::coerced_ctype;

use super::environment::{added, Work, PARAMETERS};
use super::target::{path_for, program_for, trusted, which, which_outside};

/// How long a child may take to end by the Ctrl-C that it got too, before it is killed.
const INTERRUPT_GRACE: Duration = Duration::from_millis(250);
/// The longest wait before the next look for a Ctrl-C and for the end of the child.
const LOOK: Duration = Duration::from_millis(50);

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
/// itself in the C locale. For the worker, which works for the user.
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

/// [`inherited_environ`] with the `PATH` of [`trusted`](super::target::trusted): for the programs of the host that the
/// Controller itself needs. Git gets [`super::git_environ`], and `gh` and the Manager
/// `super::environment::program_environ`.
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
        let parameters = own.get(OsStr::new(PARAMETERS)).map(OsString::as_os_str);
        let added = added(Work::Read, parameters).into_iter();
        let added =
            added.map(|(name, value)| (name.to_owned(), value.to_string_lossy().into_owned()));
        cmd.env_set.splice(0..0, added);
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

/// The line that follows a refusal when no repository is at `place` and the caller has a variable
/// that names one, as `workflow_core` words it for every program of the Workflow.
pub(crate) fn unused_repository(place: &Path) -> Option<String> {
    // Without one there is nothing to say, and Git is not asked.
    ["GIT_DIR", "GIT_WORK_TREE"]
        .iter()
        .find_map(std::env::var_os)?;
    // `workflow_core` leaves out the repository of `place` only. Where that would take another Git
    // than the Controller does, the target holds it, and nothing is asked.
    if which_outside("git", &repository_folders(place)).ok()? != which("git").ok()? {
        return None;
    }
    // An earlier failure of this process is another command's place.
    drop(git_environment::unused_repository());
    // A failure of this runner is what `unused_repository` tells about.
    let asked = GitCommand {
        args: vec!["rev-parse".to_owned(), "--absolute-git-dir".to_owned()],
        cwd: Some(place.to_owned()),
        cwd_repr: CwdRepr::Str,
        env_remove: Vec::new(),
        env_set: Vec::new(),
        stdin: Some(Vec::new()),
        timeout: None,
    };
    SystemGit::default().run(&asked).ok()?;
    git_environment::unused_repository()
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

thread_local! {
    static STARTS_ANYWAY: Cell<bool> = const { Cell::new(false) };
}

/// Runs `work`, whose commands also start when a Ctrl-C is pending, and which does not end them. For
/// what must not be left out after an action: to look what it did, to tell it, and to clean up. The
/// Ctrl-C stays pending for the next check. One that comes while a command runs ends that command.
pub(crate) fn also_when_interrupted<T>(work: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            STARTS_ANYWAY.set(self.0);
        }
    }
    let _restore = Restore(STARTS_ANYWAY.replace(true));
    work()
}

/// Whether a Ctrl-C waits to be taken. It is only looked at, so that the caller's next check of its
/// `Interrupts` takes it. Only the main thread ever does that.
fn is_interrupted() -> bool {
    interrupt_flag().load(Ordering::SeqCst) && std::thread::current().name() == Some("main")
}

/// Runs the call. The errors are Python's: `OSError` when it cannot start, `TimeoutExpired` after
/// the child was killed and reaped, and `ValueError` before anything starts. A Ctrl-C ends the wait
/// for the child as a `KeyboardInterrupt`; a child that succeeded first counts. One that failed does
/// not: it may have died of the same Ctrl-C.
pub(crate) fn run(call: &Call) -> Result<GitOutput, GitError> {
    run_with(call, &start_thread)
}

fn run_with(call: &Call, start: &dyn Fn(Job) -> io::Result<()>) -> Result<GitOutput, GitError> {
    check(call)?;
    let was_interrupted = is_interrupted();
    if was_interrupted && !STARTS_ANYWAY.get() {
        return Err(GitError::Interrupted);
    }
    let pipes = Pipes::new(call, start)?;
    let mut child = spawn(call)?;
    let is_interrupted = || !was_interrupted && is_interrupted();
    match communicate(&mut child, call, pipes, &is_interrupted) {
        Ok(output) if output.status != 0 && is_interrupted() => Err(GitError::Interrupted),
        Ok(output) => Ok(output),
        Err(error) => {
            // `process.kill()`, then the `wait()` of `Popen.__exit__`.
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

/// What is refused before a start: a folder of `git -C` that cannot be resolved, which Python does to look
/// the program up; then, as `_execute_child`, `=` in a variable's name and a NUL anywhere.
fn check(call: &Call) -> Result<(), GitError> {
    if let [_, option, folder, ..] = call.argv {
        if option == "-C" {
            resolved(Path::new(folder))?;
        }
    }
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

type Job = Box<dyn FnOnce() + Send>;

/// Starts a thread, or says why there is none.
fn start_thread(job: Job) -> io::Result<()> {
    std::thread::Builder::new().spawn(job).map(drop)
}

/// The threads for the pipes of a child, each of which waits for its pipe. They stand ready before the
/// child starts, so that a child never runs without them.
struct Pipes {
    input: Option<Sender<ChildStdin>>,
    output: Sender<ChildStdout>,
    error: Sender<ChildStderr>,
    done: Receiver<io::Result<Done>>,
}

impl Pipes {
    fn new(call: &Call, start: &dyn Fn(Job) -> io::Result<()>) -> Result<Self, GitError> {
        let (sender, done) = channel();
        let input = match call.input {
            Input::Data(input) => {
                let (input, sender) = (input.to_vec(), sender.clone());
                Some(with_pipe(start, move |mut pipe: ChildStdin| {
                    // A child that does not read all of it closes the pipe; Python ignores EPIPE too.
                    let _ = pipe.write_all(&input);
                    drop(pipe);
                    let _ = sender.send(Ok(Done::Input));
                })?)
            }
            Input::Null | Input::Inherit => None,
        };
        Ok(Self {
            input,
            output: read_all(start, sender.clone(), Done::Output)?,
            error: read_all(start, sender, Done::Error)?,
            done,
        })
    }
}

/// A thread that does `work` with the pipe that it is sent, or ends when none comes.
fn with_pipe<P: Send + 'static>(
    start: &dyn Fn(Job) -> io::Result<()>,
    work: impl FnOnce(P) + Send + 'static,
) -> Result<Sender<P>, GitError> {
    let (sender, pipe) = channel();
    let job = move || {
        if let Ok(pipe) = pipe.recv() {
            work(pipe);
        }
    };
    start(Box::new(job)).map_err(|error| os_error(&error, ""))?;
    Ok(sender)
}

fn read_all<P: Read + Send + 'static>(
    start: &dyn Fn(Job) -> io::Result<()>,
    done: Sender<io::Result<Done>>,
    wrap: fn(Vec<u8>) -> Done,
) -> Result<Sender<P>, GitError> {
    with_pipe(start, move |mut pipe: P| {
        let mut data = Vec::new();
        let result = pipe.read_to_end(&mut data).map(|_| wrap(data));
        let _ = done.send(result);
    })
}

/// `Popen.communicate(input, timeout)`: the pipes first, then the exit, under one deadline.
fn communicate(
    child: &mut Child,
    call: &Call,
    pipes: Pipes,
    is_interrupted: &dyn Fn() -> bool,
) -> Result<GitOutput, GitError> {
    let deadline = deadline(call.timeout);
    let mut open = 0;
    if let (Some(pipe), Some(thread)) = (child.stdin.take(), pipes.input) {
        open += usize::from(thread.send(pipe).is_ok());
    }
    if let Some(pipe) = child.stdout.take() {
        open += usize::from(pipes.output.send(pipe).is_ok());
    }
    if let Some(pipe) = child.stderr.take() {
        open += usize::from(pipes.error.send(pipe).is_ok());
    }
    let receiver = pipes.done;

    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    while open > 0 {
        let left = remaining(deadline);
        let done = match receiver.recv_timeout(left.min(LOOK)) {
            Ok(done) => done,
            Err(RecvTimeoutError::Timeout) if is_interrupted() => {
                return Err(interrupted(child));
            }
            Err(RecvTimeoutError::Timeout) if left > LOOK => continue,
            Err(RecvTimeoutError::Timeout) => return Err(expired(call)),
            // Only a panic in a pipe's thread: never report the output as complete.
            Err(RecvTimeoutError::Disconnected) => {
                return Err(GitError::Spawn(SpawnError {
                    errno: 5,
                    filename_repr: String::new(),
                }))
            }
        };
        open -= 1;
        match done.map_err(|error| os_error(&error, ""))? {
            Done::Input => {}
            Done::Output(data) => stdout = data,
            Done::Error(data) => stderr = data,
        }
    }
    Ok(GitOutput {
        status: returncode(wait(child, deadline, call, is_interrupted)?),
        stdout,
        stderr,
    })
}

/// Gives the child its time to end by itself. The caller then kills it.
fn interrupted(child: &mut Child) -> GitError {
    let end = Instant::now() + INTERRUPT_GRACE;
    while matches!(child.try_wait(), Ok(None)) && !remaining(end).is_zero() {
        std::thread::sleep(Duration::from_millis(5));
    }
    GitError::Interrupted
}

/// `Popen.wait(timeout)`, with its polling interval.
fn wait(
    child: &mut Child,
    deadline: Instant,
    call: &Call,
    is_interrupted: &dyn Fn() -> bool,
) -> Result<ExitStatus, GitError> {
    let mut delay = Duration::from_micros(500);
    loop {
        if let Some(status) = child.try_wait().map_err(|error| os_error(&error, ""))? {
            return Ok(status);
        }
        if is_interrupted() {
            return Err(interrupted(child));
        }
        let left = remaining(deadline);
        if left.is_zero() {
            return Err(expired(call));
        }
        std::thread::sleep(delay.min(left));
        delay = (delay * 2).min(LOOK);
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
    use workflow_core::temp::{SystemTempRoot, TempRoot};

    #[test]
    fn nothing_starts_when_a_thread_for_its_pipes_is_refused() {
        let folder = super::super::Scratch(SystemTempRoot.make_dir("threads-").unwrap());
        let ran = folder.0.join("ran");
        let argv = ["/bin/sh", "-c", "cat > ran; echo done"].map(OsString::from);
        let env = BTreeMap::new();
        let call = Call {
            argv: &argv,
            cwd: Some(&folder.0),
            env: &env,
            input: Input::Data(b"text"),
            timeout: Timeout::Int(10),
            is_the_users: false,
        };
        for allowed in 0..3 {
            let started = Cell::new(0);
            let done = run_with(&call, &|job| {
                if started.replace(started.get() + 1) == allowed {
                    return Err(io::Error::from_raw_os_error(11));
                }
                start_thread(job)
            });
            assert!(
                matches!(&done, Err(GitError::Spawn(error)) if error.errno == 11),
                "{allowed}: {done:?}"
            );
            assert!(!ran.exists(), "{allowed}");
        }
        assert_eq!(run(&call).unwrap().stdout, b"done\n");
        assert_eq!(std::fs::read(&ran).unwrap(), b"text");
    }

    #[test]
    fn a_name_that_begins_with_an_equals_sign_is_empty() {
        let made = |name: &str, value: &str| {
            let (name, value) = as_in_python((name.into(), value.into()));
            [name, value].map(|text| text.into_string().unwrap())
        };
        assert_eq!(made("=a", "b"), ["", "a=b"]);
        assert_eq!(made("a", "=b"), ["a", "=b"]);
    }

    /// Only this test's thread has the name that makes a thread look at the flag.
    #[test]
    fn a_pending_interrupt_stops_a_command_unless_it_must_run() {
        let look = || {
            let call = |word: &str| {
                let argv = ["sh", "-c", word].map(OsString::from).to_vec();
                run(&Call {
                    argv: &argv,
                    env: &environ(),
                    cwd: None,
                    input: Input::Null,
                    timeout: Timeout::Int(20),
                    is_the_users: false,
                })
            };
            interrupt_flag().store(true, Ordering::SeqCst);
            assert!(matches!(call("exit 3"), Err(GitError::Interrupted)));
            let done = also_when_interrupted(|| call("sleep 0.2; exit 3"));
            assert_eq!(done.map(|output| output.status).ok(), Some(3));
            assert!(interrupt_flag().load(Ordering::SeqCst), "it stays pending");
            assert!(matches!(call("exit 3"), Err(GitError::Interrupted)));

            // One that comes while a command runs, which then fails by it at once.
            interrupt_flag().store(false, Ordering::SeqCst);
            let folder = super::super::Scratch(SystemTempRoot.make_dir("interrupt-").unwrap());
            let go = folder.0.join("go");
            let done = std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(100));
                    interrupt_flag().store(true, Ordering::SeqCst);
                    std::fs::write(&go, "").unwrap();
                });
                call(&format!(
                    "until [ -e '{}' ]; do :; done; exit 3",
                    go.display()
                ))
            });
            assert!(matches!(done, Err(GitError::Interrupted)));
            interrupt_flag().store(false, Ordering::SeqCst);
        };
        let thread = std::thread::Builder::new().name("main".to_owned());
        thread.spawn(look).unwrap().join().unwrap();
    }
}
